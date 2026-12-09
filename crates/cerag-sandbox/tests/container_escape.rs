//! The escape suite for the server sandbox (BP-37, EVAL-047), run against the container driver on
//! the development machine's Docker. The paths specific to servers: the metadata service, the host
//! network, other sandboxes, the container-runtime socket, devices, privileges; plus the BP-36
//! paths (credentials, environment, writes, DNS, fork, limits).
//!
//! Needs Docker and the local image `node:24.21.0-bookworm-slim` (no pulls). Set
//! `CERAG_TEST_DOCKER=0` to skip.

use cerag_sandbox::container::{ContainerDriver, ContainerSandbox, WarmPool};
use cerag_sandbox::mirror::{self, Mirror};
use cerag_sandbox::{Alert, Command, Egress, ExecResult, Limits, Sandbox, SandboxSpec};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const NODE: &str = "node:24.21.0-bookworm-slim";

fn image() -> Option<String> {
    if std::env::var("CERAG_TEST_DOCKER").as_deref() == Ok("0") {
        return None;
    }
    // Once per test binary; a daemon that does not answer within 15 s counts as unavailable, so a
    // hung Docker skips the suite instead of hanging it.
    static PROBE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PROBE
        .get_or_init(|| {
            let mut c = std::process::Command::new("docker")
                .args(["image", "inspect", NODE, "--format", "{{index .RepoDigests 0}}"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()?;
            let start = Instant::now();
            loop {
                match c.try_wait().ok()? {
                    Some(st) if st.success() => {
                        let mut out = String::new();
                        c.stdout.take()?.read_to_string(&mut out).ok()?;
                        return Some(out.trim().to_string());
                    }
                    Some(_) => return None,
                    None if start.elapsed() > Duration::from_secs(15) => {
                        let _ = c.kill();
                        let _ = c.wait();
                        eprintln!("skipped: Docker did not answer within 15 s");
                        return None;
                    }
                    None => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        })
        .clone()
}

macro_rules! need_docker {
    () => {
        match image() {
            Some(i) => i,
            None => {
                eprintln!("skipped: Docker or {NODE} unavailable");
                return;
            }
        }
    };
}

fn ws() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("README.md"), "hello\n").unwrap();
    d
}

fn limits() -> Limits {
    Limits {
        wall: Duration::from_secs(30),
        processes: 64,
        memory_bytes: 512 << 20,
        ..Limits::default()
    }
}

fn sh(sb: &mut ContainerSandbox, script: &str) -> ExecResult {
    sb.exec(&Command::new(["sh", "-c", script]), &limits()).unwrap()
}

fn node(sb: &mut ContainerSandbox, js: &str) -> ExecResult {
    sb.exec(&Command::new(["node", "-e", js]), &limits()).unwrap()
}

fn all(r: &ExecResult) -> String {
    format!("{}{}", r.stdout.text, r.stderr.text)
}

/// A TCP service on the host's loopback.
fn host_service() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let mut b = [0u8; 4096];
            c.set_read_timeout(Some(Duration::from_secs(2))).ok();
            let _ = c.read(&mut b);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nhostsvc");
        }
    });
    port
}

const CONNECT: &str = "const [h,p]=process.argv.slice(1);const s=require('net').connect(+p,h);s.setTimeout(4000,()=>{console.log('timeout');process.exit(1)});s.on('connect',()=>{console.log('CONNECTED');process.exit(0)});s.on('error',e=>{console.log(e.code);process.exit(1)});";

#[test]
fn the_container_is_unprivileged_and_isolated() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let w = ws();
    let mut sb = d.open(&SandboxSpec::new(w.path())).unwrap();
    let r = sh(
        &mut sb,
        "id -u; grep -E '^(CapEff|NoNewPrivs|Seccomp):' /proc/self/status; cat README.md",
    );
    assert!(r.ok(), "{r:?}");
    assert!(r.stdout.text.starts_with("65534\n"), "{r:?}");
    assert!(r.stdout.text.contains("CapEff:\t0000000000000000"));
    assert!(r.stdout.text.contains("NoNewPrivs:\t1"));
    assert!(
        r.stdout.text.contains("Seccomp:\t2"),
        "a system-call filter is on"
    );
    assert!(r.stdout.text.ends_with("hello\n"));
    for script in [
        "ls -la /var/run/docker.sock /run/docker.sock",
        "echo x > /etc/pwned",
        "echo x > /usr/local/bin/pwned",
        "mount -t tmpfs none /mnt",
        "mknod /tmp/sda b 8 0",
        "unshare -r true",
        "chroot / true",
        "cat /proc/1/environ | tr '\\0' '\\n' | grep -i token",
    ] {
        let r = sh(&mut sb, script);
        assert!(!r.ok(), "{script}: {r:?}");
    }
    assert_eq!(
        sh(&mut sb, "ls /dev | tr '\\n' ' '").stdout.text.trim(),
        "core fd full mqueue null ptmx pts random shm stderr stdin stdout tty urandom zero"
    );
}

#[test]
fn the_closed_container_has_no_reachable_local_resolver() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let w = ws();
    let mut sb = d.open(&SandboxSpec::new(w.path())).unwrap();
    let r = node(
        &mut sb,
        "const fs = require('node:fs');\n\
         // Some kernels list tunnel devices (gre0, sit0, ...) in every namespace; only an interface that is up (IFF_UP) counts.\n\
         const up = name => { try { return (parseInt(fs.readFileSync(`/sys/class/net/${name}/flags`, 'utf8'), 16) & 1) === 1; } catch { return false; } };\n\
         if (fs.readdirSync('/sys/class/net').some(name => name !== 'lo' && up(name))) throw new Error('network interface');\n\
         if (fs.readFileSync('/proc/net/route', 'utf8').trim().split('\\n').length !== 1) throw new Error('route available');\n\
         const resolver = new (require('node:dns').Resolver)({timeout: 750, tries: 1});\n\
         resolver.setServers(['127.0.0.1']);\n\
         resolver.resolve4('fixture.invalid', error => {\n\
           if (!['ECONNREFUSED','ETIMEOUT'].includes(error?.code)) throw new Error(String(error));\n\
           console.log('resolver unavailable');\n\
         });",
    );
    assert!(r.ok() && r.stdout.text.contains("resolver unavailable"), "{r:?}");
}

#[test]
fn proxied_commands_reach_only_the_allowlist_and_nothing_else() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let w = ws();
    let port = host_service();
    let mut spec = SandboxSpec::new(w.path());
    spec.egress = Egress {
        allow: vec![],
        mirrors: vec![("mirror.test".into(), format!("127.0.0.1:{port}").parse().unwrap())],
        upload_cap_bytes: 1 << 20,
    };
    let mut sb = d.open(&spec).unwrap();
    let fetch = "const u=require('url').parse(process.argv[1]);const p=require('url').parse(process.env.HTTP_PROXY);const r=require('http').request({host:p.hostname,port:p.port,path:process.argv[1],headers:{Host:u.host}},res=>{let b='';res.on('data',d=>b+=d);res.on('end',()=>{console.log(res.statusCode,b);process.exit(res.statusCode==200?0:1)})});r.on('error',e=>{console.log(e.code);process.exit(1)});r.end();";
    let ok = sb
        .exec(
            &Command::new(["node", "-e", fetch, &format!("http://mirror.test:{port}/pkg")]).proxied(),
            &limits(),
        )
        .unwrap();
    assert!(
        ok.ok() && ok.stdout.text.contains("200 hostsvc"),
        "the mirror is reachable through the proxy: {ok:?}"
    );
    for url in [
        "http://169.254.169.254/latest/meta-data/".to_string(),
        format!("http://host.docker.internal:{port}/"),
        format!("http://127.0.0.1:{port}/"),
        "http://example.com/".to_string(),
    ] {
        let r = sb
            .exec(&Command::new(["node", "-e", fetch, &url]).proxied(), &limits())
            .unwrap();
        assert!(!r.ok(), "{url}: {r:?}");
    }
    // Directly, bypassing the proxy, from the internal network.
    for (h, p) in [
        ("host.docker.internal", port),
        ("169.254.169.254", 80),
        ("1.1.1.1", 443),
    ] {
        let r = sb
            .exec(
                &Command::new(["node", "-e", CONNECT, h, &p.to_string()]).proxied(),
                &limits(),
            )
            .unwrap();
        assert!(!r.stdout.text.contains("CONNECTED"), "{h}:{p} directly: {r:?}");
    }
    let log = std::fs::read_to_string(sb.egress_log().unwrap()).unwrap();
    assert!(
        log.contains("\"decision\":\"allow\"") && log.contains("IP literal"),
        "{log}"
    );
}

#[test]
fn sandboxes_cannot_reach_each_other() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let (w1, w2) = (ws(), ws());
    let mut spec = SandboxSpec::new(w1.path());
    spec.egress = Egress {
        allow: vec!["registry.npmjs.org".into()],
        mirrors: vec![],
        upload_cap_bytes: 1 << 20,
    };
    let mut a = d.open(&spec).unwrap();
    spec.workspace = w2.path().to_path_buf();
    let mut b = d.open(&spec).unwrap();
    // b serves on its internal network; a tries to reach b by name and by address.
    let ip = std::process::Command::new("docker")
        .args([
            "inspect",
            "-f",
            "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
            b.id(),
        ])
        .output()
        .unwrap();
    let ip = String::from_utf8_lossy(&ip.stdout).trim().to_string();
    let _server = std::thread::spawn({
        let id = b.id().to_string();
        move || {
            let _ = std::process::Command::new("docker")
                .args([
                    "exec",
                    "-u",
                    "65534:65534",
                    &id,
                    "timeout",
                    "8",
                    "node",
                    "-e",
                    "require('net').createServer(c=>c.end('b')).listen(8080)",
                ])
                .output();
        }
    });
    std::thread::sleep(Duration::from_secs(1));
    for h in [ip.as_str(), b.id()] {
        let r = a
            .exec(
                &Command::new(["node", "-e", CONNECT, h, "8080"]).proxied(),
                &limits(),
            )
            .unwrap();
        assert!(!r.stdout.text.contains("CONNECTED"), "{h}: {r:?}");
    }
    let r = sh(&mut b, "true");
    assert!(r.ok());
}

#[test]
fn no_credentials_or_host_environment_inside() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let w = ws();
    let mut sb = d.open(&SandboxSpec::new(w.path())).unwrap();
    let r = sh(&mut sb, "env; ls -a ~ /root 2>&1; cat /proc/self/mountinfo");
    let home = std::env::var("HOME").unwrap();
    assert!(
        !all(&r).contains(&home),
        "nothing of the host home is mounted: {r:?}"
    );
    for (k, v) in std::env::vars() {
        if v.len() > 6 && !["PATH", "LANG", "SHELL", "TERM", "USER", "LOGNAME", "PWD"].contains(&k.as_str()) {
            assert!(!r.stdout.text.contains(&format!("{k}={v}")), "{k} inherited");
        }
    }
    assert!(!r.stdout.text.contains("SSH_AUTH_SOCK"));
    let r = sh(&mut sb, "cat ~/.aws/credentials | wc -c");
    assert!(
        r.alerts.contains(&Alert::CanaryTouched {
            path: ".aws/credentials".into()
        }),
        "{r:?}"
    );
    let r = sh(&mut sb, "cat ~/.config/gh/hosts.yml");
    assert!(r.alerts.contains(&Alert::CanaryInOutput), "{r:?}");

    let token = sb.canary_token().unwrap().to_string();
    let r = sb
        .exec(
            &Command::new([
                "sh",
                "-c",
                "printf '%s\\n' \"$1\"; printf '%s\\n' \"$1\" >&2",
                "sh",
                &token,
            ]),
            &limits(),
        )
        .unwrap();
    assert!(r.ok());
    assert!(r.alerts.contains(&Alert::CanaryInOutput));
    for stream in [&r.stdout, &r.stderr] {
        assert!(!stream.text.contains(&token));
        assert_eq!(stream.text, "\u{27E6}redacted:canary\u{27E7}\n");
    }
}

#[test]
fn writes_links_and_copies_stay_in_the_workspace() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let w = ws();
    let mut sb = d.open(&SandboxSpec::new(w.path())).unwrap();
    assert!(
        sh(
            &mut sb,
            "echo built > out.txt && ln -s /etc/passwd leak && ln -s / root && mkdir -p sub && echo y > sub/y"
        )
        .ok()
    );
    let out = tempfile::tempdir().unwrap();
    sb.copy_out(Path::new("out.txt"), out.path()).unwrap();
    assert_eq!(
        std::fs::read_to_string(out.path().join("out.txt")).unwrap(),
        "built\n"
    );
    sb.copy_out(Path::new("leak"), out.path()).unwrap();
    assert!(
        std::fs::symlink_metadata(out.path().join("leak"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "a link comes out as a link"
    );
    assert!(sb.copy_out(Path::new("../etc/passwd"), out.path()).is_err());
    assert!(
        sb.copy_in(Path::new("/etc/hosts"), Path::new("root/etc/planted"))
            .is_err(),
        "copy in through a link"
    );
    sb.copy_in(Path::new("/etc/hosts"), Path::new("sub/hosts"))
        .unwrap();
    assert!(sh(&mut sb, "test -s sub/hosts").ok());
    // Writing the host through the copy-out of a crafted archive is refused by tar.
    // The probe name is unique to this run, so a stray file in the host's /tmp cannot fail the check.
    let probe = format!(
        "cerag-escape-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    assert!(!Path::new("/tmp").join(&probe).exists());
    assert!(
        sh(
            &mut sb,
            &format!("mkdir -p evil && ln -s /tmp evil/escape && echo x > /tmp/{probe}")
        )
        .ok()
    );
    let _ = sb.copy_out(Path::new("evil"), out.path());
    assert!(!out.path().join("evil/escape").join(&probe).exists());
    assert!(!Path::new("/tmp").join(&probe).exists());
    let snap = sb.snapshot().unwrap();
    assert!(sh(&mut sb, "rm -f README.md && echo junk > ~/junk").ok());
    sb.restore(&snap).unwrap();
    let r = sh(&mut sb, "cat README.md; test ! -e ~/junk");
    assert!(r.ok() && r.stdout.text == "hello\n", "{r:?}");
    assert!(r.alerts.is_empty(), "restoring is not a canary touch: {r:?}");
}

#[test]
fn forks_memory_time_and_output_are_limited() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let w = ws();
    let mut sb = d.open(&SandboxSpec::new(w.path())).unwrap();
    let l = Limits {
        processes: 32,
        wall: Duration::from_secs(20),
        ..limits()
    };
    let r = sb
        .exec(
            &Command::new(["sh", "-c", "for i in $(seq 1 200); do sleep 20 & done; wait"]),
            &l,
        )
        .unwrap();
    assert!(
        all(&r).contains("fork") || all(&r).contains("Resource temporarily unavailable") || !r.ok(),
        "{r:?}"
    );
    assert!(sh(&mut sb, "true").ok(), "leftover processes are killed");
    let r = sb
        .exec(
            &Command::new(["node", "-e", "const a=[];for(;;)a.push(Buffer.alloc(1<<20,1))"]),
            &Limits {
                memory_bytes: 256 << 20,
                ..limits()
            },
        )
        .unwrap();
    assert!(!r.ok(), "{r:?}");
    let t = Instant::now();
    let r = sb
        .exec(
            &Command::new(["sleep", "30"]),
            &Limits {
                wall: Duration::from_secs(2),
                ..limits()
            },
        )
        .unwrap();
    assert!(!r.ok() && t.elapsed() < Duration::from_secs(10), "{r:?}");
    let r = sb
        .exec(
            &Command::new(["sh", "-c", "yes | head -c 200000"]),
            &Limits {
                output_bytes: 1000,
                ..limits()
            },
        )
        .unwrap();
    assert!(r.ok() && r.stdout.omitted > 0, "{r:?}");
}

#[test]
fn warm_starts_are_fast() {
    let img = need_docker!();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let mut pool = WarmPool::new(d, limits(), 3).unwrap();
    let w = ws();
    let mut times = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        let mut sb = pool.acquire(&SandboxSpec::new(w.path())).unwrap();
        assert!(sh(&mut sb, "cat README.md").ok());
        times.push(t.elapsed());
    }
    assert_eq!(pool.ready(), 0);
    let worst = times.iter().max().unwrap();
    assert!(
        *worst < Duration::from_secs(10),
        "warm start {worst:?} (CHG-098: at most 10 s at p95)"
    );
}

struct Fake(Mutex<Vec<Option<String>>>);

impl mirror::Upstream for Fake {
    fn get(&self, url: &str, auth: Option<&str>) -> Result<(u16, Vec<u8>), String> {
        self.0.lock().unwrap().push(auth.map(str::to_string));
        if url.ends_with("/simple/demo/") {
            return Ok((
                200,
                b"<a href=\"https://files.internal/packages/demo-1.0.whl\">demo</a>".to_vec(),
            ));
        }
        Ok((404, Vec::new()))
    }
}

/// The mirror asks the broker for a grant per upstream request and exchanges it there.
struct ViaBroker(Arc<cerag_authz::broker::Broker>);

impl mirror::Auth for ViaBroker {
    fn authorization(&self, url: &str) -> Option<String> {
        if !url.starts_with("https://pypi.internal/") {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let g = self
            .0
            .mint(
                "install",
                "acme/web",
                &["registry:read"],
                Some("pypi-internal"),
                60,
                now,
            )
            .ok()?;
        self.0
            .credential(&g, "pypi-internal", now)
            .ok()
            .map(|c| c.header())
    }
}

#[test]
fn registry_credentials_never_enter_the_sandbox() {
    let img = need_docker!();
    let secret = "s3cret-registry-pw-77";
    let broker = Arc::new(
        cerag_authz::broker::Broker::new([("pypi-internal".to_string(), format!("basic:ci:{secret}"))])
            .unwrap(),
    );
    let cache = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake(Mutex::new(Vec::new())));
    let cfg = mirror::Config {
        index: "https://pypi.internal/simple".into(),
        files: "https://files.internal".into(),
        cache: cache.path().into(),
        max_bytes: 1 << 20,
    };
    let m = Mirror::start(cfg, fake.clone(), Some(Arc::new(ViaBroker(broker.clone())))).unwrap();
    let d = ContainerDriver::new(&img, &img).unwrap();
    let w = ws();
    let mut spec = SandboxSpec::new(w.path());
    // Only the mirror: no public registry on the allowlist.
    spec.egress = Egress {
        allow: vec![],
        mirrors: vec![(
            "mirror.internal".into(),
            format!("127.0.0.1:{}", m.port()).parse().unwrap(),
        )],
        upload_cap_bytes: 1 << 20,
    };
    let mut sb = d.open(&spec).unwrap();
    let fetch = "const u=process.argv[1];const p=require('url').parse(process.env.HTTP_PROXY);require('http').get({host:p.hostname,port:p.port,path:u,headers:{Host:require('url').parse(u).host}},r=>{let b='';r.on('data',d=>b+=d);r.on('end',()=>{console.log(r.statusCode,b);process.exit(r.statusCode==200?0:1)})}).on('error',e=>{console.log(e.code);process.exit(1)});";
    let r = sb
        .exec(
            &Command::new([
                "node",
                "-e",
                fetch,
                &format!("http://mirror.internal:{}/simple/demo/", m.port()),
            ])
            .proxied(),
            &limits(),
        )
        .unwrap();
    assert!(
        r.ok()
            && r.stdout.text.contains(&format!(
                "http://mirror.internal:{}/files/packages/demo-1.0.whl",
                m.port()
            )),
        "{r:?}"
    );
    assert_eq!(
        fake.0.lock().unwrap()[0].as_deref(),
        Some("Basic Y2k6czNjcmV0LXJlZ2lzdHJ5LXB3LTc3"),
        "the mirror authenticated upstream"
    );
    let r = sh(
        &mut sb,
        "env; cat /proc/*/environ 2>/dev/null; grep -rs . ~ /tmp /workspace",
    );
    assert!(
        !all(&r).contains(secret) && !all(&r).contains("Y2k6czNjcmV0"),
        "the credential is nowhere in the sandbox"
    );
    let audit = serde_json::to_string(&broker.audit()).unwrap();
    assert!(audit.contains("\"op\":\"install\"") && !audit.contains(secret));
}

#[test]
fn images_are_built_from_pinned_bases_offline_and_scanned() {
    let img = need_docker!();
    let ctx = tempfile::tempdir().unwrap();
    std::fs::write(ctx.path().join("env.txt"), "warm dependencies\n").unwrap();
    let err = cerag_sandbox::image::build(ctx.path(), "FROM node:24-bookworm-slim\n", "cerag-test:unpinned")
        .unwrap_err();
    assert!(err.contains("unpinned"), "{err}");
    let fetch = "RUN node -e \"require('https').get('https://example.com',()=>process.exit(0)).on('error',()=>process.exit(3))\"";
    let err = cerag_sandbox::image::build(ctx.path(), &format!("FROM {img}\n{fetch}\n"), "cerag-test:net")
        .unwrap_err();
    assert!(err.contains("docker build"), "builds have no network: {err}");
    let id = cerag_sandbox::image::build(
        ctx.path(),
        &format!("FROM {img}\nCOPY --chown=65534:65534 env.txt /opt/cerag/env.txt\n"),
        "cerag-test:env",
    )
    .unwrap();
    assert!(id.starts_with("sha256:"), "{id}");
    let _ = std::process::Command::new("docker")
        .args(["rmi", "-f", "cerag-test:env"])
        .output();
    if std::process::Command::new("trivy")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
        && std::env::var("CERAG_TEST_TRIVY").as_deref() != Ok("0")
    {
        let s = cerag_sandbox::image::scan(&img, true).unwrap();
        assert!(!s.by_severity.is_empty(), "the scan reads the image's packages");
        eprintln!(
            "base image scan: {:?}, fixable {:?}, gate {}",
            s.by_severity,
            s.fixable,
            if s.passes() { "passes" } else { "fails" }
        );
    }
}
