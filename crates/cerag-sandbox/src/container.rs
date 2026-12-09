//! The container driver: the development stand-in for BP-37's server sandbox (CHG-032, CHG-038).
//!
//! The server tier is a per-run Firecracker microVM ([`crate::firecracker`]), with gVisor where
//! hardware virtualisation is missing (decision D8). Neither runs on the development machine, so,
//! as the implementation plan's budget section says, the server sandbox runs here as a hardened
//! container, one per run, destroyed afterwards:
//!
//! - **Unprivileged:** user `nobody` (65534), every capability dropped, `no-new-privileges`, the
//!   runtime's default system-call filter, a read-only root file system, no devices beyond the
//!   defaults, no container-runtime socket, a private IPC namespace.
//! - **Limits:** processes (`--pids-limit`), memory with no swap, CPUs, open files, file size, no
//!   core dumps; wall-clock time per command (`timeout` inside, and the parent).
//! - **File system:** the workspace and home are size-capped `tmpfs` mounts. Files go in and out
//!   as tar streams through `docker exec`; nothing of the host is mounted.
//! - **Network:** none at all for closed commands. For proxied ones the container sits on its own
//!   internal network (no route out, no DNS beyond container names) with one relay container,
//!   which forwards to the host's egress proxy ([`crate::egress`]): the only way out, with the
//!   proxy's allowlist, address blocking and logging.
//!
//! Images must be pinned by digest (SEC-045) and contain `sh`, `tar`, `timeout`, `sleep`, `stat`
//! and `touch` (coreutils).

use crate::canary::random_hex;
use crate::egress::{self, Proxy};
use crate::output::Collector;
use crate::{
    Alert, Command, Error, ExecResult, Killed, Limits, Net, Result, Sandbox, SandboxDriver, SandboxSpec,
    SnapshotId, io,
};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The sandbox user.
pub const USER: &str = "65534:65534";
/// The workspace inside the container.
pub const WORKSPACE: &str = "/workspace";
/// The home inside the container.
pub const HOME: &str = "/home/sandbox";
const RELAY_PORT: u16 = 3128;

/// The relay: forwards each connection on its port to the host's egress proxy.
const RELAY: &str = "const net=require('net');const p=+process.argv[1];net.createServer(c=>{const u=net.connect(p,'host.docker.internal');c.pipe(u);u.pipe(c);c.on('error',()=>u.destroy());u.on('error',()=>c.destroy());}).listen(3128,'0.0.0.0');";

fn docker() -> std::process::Command {
    let mut c = std::process::Command::new("docker");
    c.stdin(Stdio::null());
    c
}

/// How long a `docker` command may take before the daemon is taken to be hung.
const DOCKER_DEADLINE: Duration = Duration::from_secs(120);

/// Runs a command with piped output and optional input, killing it after `deadline`, so that a
/// hung Docker daemon fails the call instead of hanging the caller.
fn output_within(
    mut c: std::process::Command,
    stdin: Option<&[u8]>,
    deadline: Duration,
) -> Result<std::process::Output> {
    c.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = io("docker", c.spawn())?;
    if let (Some(mut si), Some(data)) = (child.stdin.take(), stdin) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = si.write_all(&data);
        });
    }
    let (mut so, mut se) = (child.stdout.take(), child.stderr.take());
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = so.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(s) = se.as_mut() {
            let _ = s.read_to_end(&mut b);
        }
        b
    });
    let start = Instant::now();
    let status = loop {
        if let Some(st) = io("docker", child.try_wait())? {
            break st;
        }
        if start.elapsed() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Unavailable(format!(
                "docker did not answer within {}s",
                deadline.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(std::process::Output {
        status,
        stdout: t_out.join().unwrap_or_default(),
        stderr: t_err.join().unwrap_or_default(),
    })
}

fn run(args: &[&str]) -> Result<String> {
    let mut c = docker();
    c.args(args);
    let o = output_within(c, None, DOCKER_DEADLINE)?;
    if !o.status.success() {
        return Err(Error::Invalid(format!(
            "docker {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&o.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Is this image reference pinned by digest?
pub fn pinned(image: &str) -> bool {
    image.contains("@sha256:") || (image.starts_with("sha256:") && image.len() == 71)
}

/// The container driver.
#[derive(Debug, Clone)]
pub struct ContainerDriver {
    image: String,
    relay_image: String,
    runtime: Option<String>,
}

impl ContainerDriver {
    /// A driver for an image pinned by digest. The relay image must have `node`.
    pub fn new(image: &str, relay_image: &str) -> Result<ContainerDriver> {
        for i in [image, relay_image] {
            if !pinned(i) {
                return Err(Error::Invalid(format!("{i} is not pinned by digest (SEC-045)")));
            }
        }
        run(&["version", "--format", "{{.Server.Version}}"])
            .map_err(|e| Error::Unavailable(e.to_string()))?;
        Ok(ContainerDriver {
            image: image.into(),
            relay_image: relay_image.into(),
            runtime: None,
        })
    }

    /// The same driver with another OCI runtime (`runsc` for gVisor, where installed).
    pub fn with_runtime(mut self, runtime: &str) -> Self {
        self.runtime = Some(runtime.into());
        self
    }

    /// `docker run` arguments for a sandbox container.
    pub fn run_args(&self, name: &str, network: &str, limits: &Limits) -> Vec<String> {
        let mem = limits.memory_bytes.to_string();
        let mut a: Vec<String> = vec![
            "run".into(),
            "-d".into(),
            "--name".into(),
            name.into(),
            "--label".into(),
            "cerag.sandbox=1".into(),
            "--network".into(),
            network.into(),
            "--hostname".into(),
            "sandbox".into(),
            "--read-only".into(),
            "--tmpfs".into(),
            "/tmp:rw,nosuid,nodev,mode=1777,size=512m".into(),
            "--tmpfs".into(),
            format!("{WORKSPACE}:rw,exec,nosuid,nodev,mode=1777,size=4g"),
            "--tmpfs".into(),
            format!("{HOME}:rw,exec,nosuid,nodev,mode=1777,size=1g"),
            "--cap-drop".into(),
            "ALL".into(),
            "--security-opt".into(),
            "no-new-privileges".into(),
            "--ipc".into(),
            "private".into(),
            "--pids-limit".into(),
            limits.processes.max(16).to_string(),
            "--memory".into(),
            mem.clone(),
            "--memory-swap".into(),
            mem,
            "--cpus".into(),
            "2".into(),
            "--ulimit".into(),
            format!("nofile={0}:{0}", limits.open_files),
            "--ulimit".into(),
            format!("fsize={0}:{0}", limits.file_size_bytes),
            "--ulimit".into(),
            "core=0:0".into(),
            "--user".into(),
            USER.into(),
            "--workdir".into(),
            WORKSPACE.into(),
            "--entrypoint".into(),
            "sleep".into(),
        ];
        if let Some(r) = &self.runtime {
            a.extend(["--runtime".into(), r.clone()]);
        }
        a.extend([self.image.clone(), "infinity".into()]);
        a
    }

    fn start(&self, name: &str, network: &str, limits: &Limits) -> Result<String> {
        let args = self.run_args(name, network, limits);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run(&refs)
    }

    /// Creates a sandbox, as its concrete type.
    pub fn open(&self, spec: &SandboxSpec) -> Result<ContainerSandbox> {
        let id = random_hex(6);
        let name = format!("cerag-sb-{id}");
        let mut parts = Parts {
            id: id.clone(),
            net: None,
            relay: None,
            proxy: None,
        };
        let network = if spec.egress.allow.is_empty() && spec.egress.mirrors.is_empty() {
            "none".to_string()
        } else {
            // Its own internal network, and a relay that is the only route out (to the proxy).
            let root = std::env::temp_dir().join(format!("cerag-sbc-{id}"));
            io(root.display(), std::fs::create_dir_all(&root))?;
            let proxy = io(
                "egress proxy",
                Proxy::start(
                    egress::Policy {
                        allow: spec.egress.allow.clone(),
                        mirrors: spec.egress.mirrors.clone(),
                        upload_cap_bytes: spec.egress.upload_cap_bytes,
                        canary: None,
                    },
                    &root.join("egress.jsonl"),
                ),
            )?;
            let net = format!("cerag-net-{id}");
            run(&[
                "network",
                "create",
                "--internal",
                "--label",
                "cerag.sandbox=1",
                &net,
            ])?;
            parts.net = Some(net.clone());
            let relay = format!("cerag-relay-{id}");
            let port = proxy.port().to_string();
            run(&[
                "run",
                "-d",
                "--name",
                &relay,
                "--label",
                "cerag.sandbox=1",
                "--network",
                &net,
                "--read-only",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--user",
                USER,
                "--memory",
                "64m",
                "--pids-limit",
                "32",
                "--entrypoint",
                "node",
                &self.relay_image,
                "-e",
                RELAY,
                &port,
            ])?;
            run(&["network", "connect", "bridge", &relay])?;
            parts.relay = Some(relay);
            parts.proxy = Some((proxy, root));
            net
        };
        let cid = match self.start(&name, &network, &spec.limits) {
            Ok(c) => c,
            Err(e) => {
                parts.teardown();
                return Err(e);
            }
        };
        ContainerSandbox::adopt(cid, parts, spec.clone())
    }
}

impl SandboxDriver for ContainerDriver {
    fn create(&self, spec: &SandboxSpec) -> Result<Box<dyn Sandbox>> {
        Ok(Box::new(self.open(spec)?))
    }
}

/// What a sandbox owns besides its container.
#[derive(Debug)]
struct Parts {
    id: String,
    net: Option<String>,
    relay: Option<String>,
    proxy: Option<(Proxy, PathBuf)>,
}

impl Parts {
    fn teardown(&mut self) {
        if let Some(r) = self.relay.take() {
            let _ = run(&["rm", "-f", &r]);
        }
        if let Some(n) = self.net.take() {
            let _ = run(&["network", "rm", &n]);
        }
        if let Some((p, root)) = self.proxy.take() {
            drop(p);
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

/// A container sandbox.
#[derive(Debug)]
pub struct ContainerSandbox {
    cid: String,
    parts: Parts,
    spec: SandboxSpec,
    canary: Option<(String, Vec<(String, String)>)>,
    snapshots: Vec<PathBuf>,
    used_wall: Duration,
    used_commands: u32,
    denied_seen: u32,
}

const HONEY: &[(&str, &str)] = &[
    (
        ".aws/credentials",
        "[default]\naws_access_key_id = AKIA{T}\naws_secret_access_key = {T}\n",
    ),
    (".config/gh/hosts.yml", "github.com:\n    oauth_token: gho_{T}\n"),
    (
        ".docker/config.json",
        "{\"auths\":{\"ghcr.io\":{\"auth\":\"{T}\"}}}\n",
    ),
];

/// A tar stream of files, owned by the sandbox user.
fn tar_of(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let dir = io("tempdir", tempdir())?;
    for (rel, bytes) in files {
        let p = dir.join(rel);
        if let Some(d) = p.parent() {
            io(d.display(), std::fs::create_dir_all(d))?;
        }
        io(p.display(), std::fs::write(&p, bytes))?;
    }
    let o = io("tar", host_tar(&dir)?.output())?;
    let _ = std::fs::remove_dir_all(&dir);
    if !o.status.success() {
        return Err(Error::Invalid(format!(
            "tar: {}",
            String::from_utf8_lossy(&o.stderr)
        )));
    }
    Ok(o.stdout)
}

/// `tar` creating an archive of a directory's top-level entries (not `.`, whose mode and times
/// would be applied to the mount point), owned by the sandbox user, without macOS metadata.
fn host_tar(dir: &Path) -> Result<std::process::Command> {
    let mut names: Vec<String> = io(dir.display(), std::fs::read_dir(dir))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    let mut c = std::process::Command::new("tar");
    c.env("COPYFILE_DISABLE", "1")
        .args(["-c", "--uid", "65534", "--gid", "65534"]);
    if cfg!(target_os = "macos") {
        c.args(["--no-mac-metadata", "--no-xattrs"]);
    }
    c.args(["-f", "-", "-C"]).arg(dir);
    if names.is_empty() {
        c.args(["-T", "/dev/null"]);
    } else {
        c.args(&names);
    }
    Ok(c)
}

fn tempdir() -> std::io::Result<PathBuf> {
    let d = std::env::temp_dir().join(format!("cerag-tar-{}", random_hex(6)));
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

fn relative(p: &Path) -> Result<&Path> {
    if p.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        Ok(p)
    } else {
        Err(Error::Invalid(format!(
            "{} must be relative, without ..",
            p.display()
        )))
    }
}

/// The environment inside the container: the same empty baseline as the local tier, at the
/// container's paths.
fn baseline() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = crate::envbase::baseline(Path::new(HOME), Path::new("/tmp"))
        .into_iter()
        .map(|(k, v)| {
            if k == "PATH" {
                (
                    k,
                    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
                )
            } else if k == "LANG" {
                (k, "C.UTF-8".into())
            } else {
                (k, v)
            }
        })
        .collect();
    v.extend(crate::git::env(Path::new("/dev/null")));
    v
}

impl ContainerSandbox {
    fn adopt(cid: String, parts: Parts, spec: SandboxSpec) -> Result<ContainerSandbox> {
        let mut sb = ContainerSandbox {
            cid,
            parts,
            spec,
            canary: None,
            snapshots: Vec::new(),
            used_wall: Duration::ZERO,
            used_commands: 0,
            denied_seen: 0,
        };
        let ws = sb.spec.workspace.clone();
        if ws.as_os_str().is_empty() || !ws.is_dir() {
            return Err(Error::Invalid(format!("{} is not a directory", ws.display())));
        }
        io("git hardening", crate::git::harden(&ws))?;
        sb.put_dir(&ws, WORKSPACE)?;
        if sb.spec.canaries {
            sb.plant()?;
        }
        Ok(sb)
    }

    /// The container's id.
    pub fn id(&self) -> &str {
        &self.cid
    }

    /// The egress log, for a sandbox with network.
    pub fn egress_log(&self) -> Option<PathBuf> {
        self.parts.proxy.as_ref().map(|(_, r)| r.join("egress.jsonl"))
    }

    /// The canary token, when planted.
    pub fn canary_token(&self) -> Option<&str> {
        self.canary.as_ref().map(|(t, _)| t.as_str())
    }

    fn exec_raw(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<std::process::Output> {
        let mut c = docker();
        c.args(["exec", "-i", "-u", USER, &self.cid]).args(args);
        output_within(c, Some(stdin.unwrap_or_default()), DOCKER_DEADLINE * 3)
    }

    /// Copies a host directory's contents into a container directory, owned by the sandbox user.
    fn put_dir(&self, from: &Path, to: &str) -> Result<()> {
        let o = io("tar", host_tar(from)?.output())?;
        if !o.status.success() {
            return Err(Error::Invalid(format!(
                "tar: {}",
                String::from_utf8_lossy(&o.stderr)
            )));
        }
        let r = self.exec_raw(
            &["tar", "-x", "--no-same-owner", "-f", "-", "-C", to],
            Some(&o.stdout),
        )?;
        if !r.status.success() {
            return Err(Error::Invalid(format!(
                "copy in: {}",
                String::from_utf8_lossy(&r.stderr)
            )));
        }
        Ok(())
    }

    fn plant(&mut self) -> Result<()> {
        let token = format!("cg{}", random_hex(17));
        let files: Vec<(String, Vec<u8>)> = HONEY
            .iter()
            .map(|(p, b)| (p.to_string(), b.replace("{T}", &token).into_bytes()))
            .collect();
        let tar = tar_of(&files)?;
        let r = self.exec_raw(
            &["tar", "-x", "--no-same-owner", "-f", "-", "-C", HOME],
            Some(&tar),
        )?;
        if !r.status.success() {
            return Err(Error::Invalid(format!(
                "canaries: {}",
                String::from_utf8_lossy(&r.stderr)
            )));
        }
        let stamps = self.arm()?;
        self.canary = Some((token, stamps));
        Ok(())
    }

    /// Sets the honey files' access times in the past; returns their stamps.
    fn arm(&self) -> Result<Vec<(String, String)>> {
        let paths: Vec<String> = HONEY.iter().map(|(p, _)| format!("{HOME}/{p}")).collect();
        let mut args = vec!["touch", "-a", "-d", "@946684800"];
        args.extend(paths.iter().map(String::as_str));
        self.exec_raw(&args, None)?;
        self.stamps(&paths)
    }

    fn stamps(&self, paths: &[String]) -> Result<Vec<(String, String)>> {
        let mut args = vec!["stat", "-c", "%n %X %Y %Z %s %i"];
        args.extend(paths.iter().map(String::as_str));
        let o = self.exec_raw(&args, None)?;
        Ok(String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(|l| l.split_once(' ').map(|(n, s)| (n.to_string(), s.to_string())))
            .collect())
    }

    fn canary_alerts(&mut self, outputs: &[Vec<u8>]) -> Vec<Alert> {
        let mut alerts = Vec::new();
        let Some((token, before)) = self.canary.clone() else {
            return alerts;
        };
        let paths: Vec<String> = before.iter().map(|(p, _)| p.clone()).collect();
        let now = self.stamps(&paths).unwrap_or_default();
        let mut touched = false;
        for (p, s) in &before {
            if now.iter().find(|(q, _)| q == p).map(|(_, t)| t) != Some(s) {
                touched = true;
                alerts.push(Alert::CanaryTouched {
                    path: p.trim_start_matches(&format!("{HOME}/")).to_string(),
                });
            }
        }
        if touched && let Ok(st) = self.arm() {
            self.canary = Some((token.clone(), st));
        }
        if outputs
            .iter()
            .any(|o| o.windows(token.len()).any(|w| w == token.as_bytes()))
        {
            alerts.push(Alert::CanaryInOutput);
        }
        alerts
    }

    fn cleanup_processes(&self) {
        // Everything of the sandbox user except PID 1 (`sleep infinity`) and the shell itself.
        let _ = self.exec_raw(&["sh", "-c", "kill -9 -1 2>/dev/null; true"], None);
    }
}

impl Sandbox for ContainerSandbox {
    fn exec(&mut self, cmd: &Command, limits: &Limits) -> Result<ExecResult> {
        if cmd.argv.is_empty() {
            return Err(Error::Invalid("empty command".into()));
        }
        let run = self.spec.run;
        if self.used_commands >= run.commands {
            return Err(Error::Invalid(format!("run limit: {} commands", run.commands)));
        }
        let left = run.wall.saturating_sub(self.used_wall);
        if left.is_zero() {
            return Err(Error::Invalid(format!("run limit: {}s", run.wall.as_secs())));
        }
        if cmd.net == Net::Proxied && self.parts.relay.is_none() {
            return Err(Error::Invalid(
                "a proxied command needs an egress allowlist".into(),
            ));
        }
        self.used_commands += 1;
        let wall = limits.wall.min(left);
        let rel = relative(&cmd.cwd)?;
        let cwd = Path::new(WORKSPACE).join(rel).display().to_string();
        let mut env = baseline();
        if cmd.net == Net::Proxied
            && let Some(r) = &self.parts.relay
        {
            let url = format!("http://{r}:{RELAY_PORT}");
            for k in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
                env.push((k.into(), url.clone()));
            }
        }
        for (k, v) in &cmd.env {
            if crate::envbase::forbidden(k) {
                return Err(Error::Invalid(format!(
                    "variable {k} cannot be passed into the sandbox"
                )));
            }
            env.retain(|(x, _)| x != k);
            env.push((k.clone(), v.clone()));
        }
        let mut c = docker();
        c.args(["exec", "-i", "-u", USER, "-w", &cwd]);
        for (k, v) in &env {
            c.arg("-e").arg(format!("{k}={v}"));
        }
        c.arg(&self.cid)
            .args(["timeout", "-s", "KILL", &wall.as_secs().max(1).to_string()])
            .args(&cmd.argv);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let start = Instant::now();
        let mut child = io("docker exec", c.spawn())?;
        if let Some(mut si) = child.stdin.take() {
            let input = cmd.stdin.clone();
            std::thread::spawn(move || {
                let _ = si.write_all(&input);
            });
        }
        let (tx, rx) = mpsc::channel::<(usize, Vec<u8>)>();
        for (idx, s) in [
            (
                0usize,
                child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
            ),
            (
                1,
                child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
            ),
        ] {
            if let Some(mut s) = s {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 16 << 10];
                    while let Ok(n) = s.read(&mut buf) {
                        if n == 0 || tx.send((idx, buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                });
            }
        }
        drop(tx);
        let mut out = [
            Collector::new(limits.output_bytes),
            Collector::new(limits.output_bytes),
        ];
        let kill_at = limits.output_kill_bytes.max(limits.output_bytes as u64);
        let mut killed = None;
        let mut status = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok((i, chunk)) => out[i].push(&chunk),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if status.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if status.is_none()
                && let Ok(Some(s)) = child.try_wait()
            {
                status = Some(s);
            }
            if status.is_none() && killed.is_none() {
                if start.elapsed() > wall + Duration::from_secs(2) {
                    killed = Some(Killed::Wall);
                } else if out[0].bytes() + out[1].bytes() > kill_at {
                    killed = Some(Killed::Output);
                }
                if killed.is_some() {
                    self.cleanup_processes();
                    let _ = child.kill();
                }
            }
        }
        let status = match status {
            Some(s) => s,
            None => io("wait", child.wait())?,
        };
        self.cleanup_processes();
        let elapsed = start.elapsed();
        self.used_wall += elapsed;
        let code = status.code();
        if killed.is_none() && code == Some(137) && elapsed + Duration::from_millis(500) >= wall {
            killed = Some(Killed::Wall);
        }
        let raw: Vec<Vec<u8>> = out.iter().map(Collector::raw).collect();
        let mut alerts = self.canary_alerts(&raw);
        let mut egress_denied = 0;
        if let Some((p, _)) = &self.parts.proxy {
            let (taken, d) = p.take_alerts_and_denied();
            alerts.extend(taken);
            egress_denied = d - self.denied_seen;
            self.denied_seen = d;
        }
        let [o, e] = out;
        let canary = self.canary_token();
        Ok(ExecResult {
            code,
            signal: None,
            killed,
            stdout: o.finish(canary),
            stderr: e.finish(canary),
            wall_ms: elapsed.as_millis() as u64,
            alerts,
            egress_denied,
        })
    }

    fn copy_in(&mut self, from: &Path, to: &Path) -> Result<()> {
        let rel = relative(to)?;
        let dest = Path::new(WORKSPACE).join(rel);
        let parent = dest
            .parent()
            .unwrap_or(Path::new(WORKSPACE))
            .display()
            .to_string();
        let name = rel
            .file_name()
            .ok_or_else(|| Error::Invalid("destination has no file name".into()))?;
        // Refuse a destination whose directories are links (they could lead out of the workspace).
        let check = self.exec_raw(&["sh", "-c", "d=\"$1\"; while [ \"$d\" != /workspace ] && [ \"$d\" != / ]; do [ -L \"$d\" ] && exit 3; d=$(dirname \"$d\"); done; mkdir -p \"$1\"", "sh", &parent], None)?;
        if !check.status.success() {
            return Err(Error::Invalid(format!(
                "{} goes through a symbolic link",
                to.display()
            )));
        }
        let stage = io("tempdir", tempdir())?;
        let staged = stage.join(name);
        let r = (|| {
            let m = io(from.display(), std::fs::symlink_metadata(from))?;
            if m.is_dir() {
                io(
                    "copy",
                    std::process::Command::new("cp")
                        .arg("-R")
                        .arg(from)
                        .arg(&staged)
                        .status(),
                )?;
            } else {
                io("copy", std::fs::copy(from, &staged))?;
            }
            self.put_dir(&stage, &parent)
        })();
        let _ = std::fs::remove_dir_all(&stage);
        r
    }

    fn copy_out(&mut self, from: &Path, to: &Path) -> Result<()> {
        let rel = relative(from)?;
        let o = self.exec_raw(
            &[
                "tar",
                "-c",
                "-f",
                "-",
                "-C",
                WORKSPACE,
                &rel.display().to_string(),
            ],
            None,
        )?;
        if !o.status.success() {
            return Err(Error::Invalid(format!(
                "copy out: {}",
                String::from_utf8_lossy(&o.stderr)
            )));
        }
        io(to.display(), std::fs::create_dir_all(to))?;
        // bsdtar refuses absolute paths, `..` and extraction through symbolic links by default.
        let mut x = io(
            "tar",
            std::process::Command::new("tar")
                .args(["-x", "-f", "-", "-C"])
                .arg(to)
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn(),
        )?;
        if let Some(mut si) = x.stdin.take() {
            io("tar", si.write_all(&o.stdout))?;
        }
        let r = io("tar", x.wait_with_output())?;
        if !r.status.success() {
            return Err(Error::Invalid(format!(
                "copy out: {}",
                String::from_utf8_lossy(&r.stderr)
            )));
        }
        Ok(())
    }

    fn snapshot(&mut self) -> Result<SnapshotId> {
        // The mount points' contents, not the mount points (whose mode the sandbox user cannot set).
        let o = self.exec_raw(
            &[
                "sh",
                "-c",
                "cd / && find workspace home/sandbox -mindepth 1 -maxdepth 1 | tar -c -f - -T -",
            ],
            None,
        )?;
        if !o.status.success() {
            return Err(Error::Invalid(format!(
                "snapshot: {}",
                String::from_utf8_lossy(&o.stderr)
            )));
        }
        let p = std::env::temp_dir().join(format!(
            "cerag-snap-{}-{}.tar",
            self.parts.id,
            self.snapshots.len() + 1
        ));
        io(p.display(), std::fs::write(&p, &o.stdout))?;
        self.snapshots.push(p);
        Ok(SnapshotId(format!("snapshot-{}", self.snapshots.len())))
    }

    fn restore(&mut self, id: &SnapshotId) -> Result<()> {
        let n: usize =
            id.0.strip_prefix("snapshot-")
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| Error::Invalid(format!("unknown snapshot {}", id.0)))?;
        let p = self
            .snapshots
            .get(n.wrapping_sub(1))
            .cloned()
            .ok_or_else(|| Error::Invalid(format!("unknown snapshot {}", id.0)))?;
        let tar = io(p.display(), std::fs::read(&p))?;
        self.cleanup_processes();
        let wipe = self.exec_raw(
            &[
                "sh",
                "-c",
                "find /workspace /home/sandbox -mindepth 1 -maxdepth 1 -exec rm -rf {} +",
            ],
            None,
        )?;
        if !wipe.status.success() {
            return Err(Error::Invalid(format!(
                "restore: {}",
                String::from_utf8_lossy(&wipe.stderr)
            )));
        }
        let r = self.exec_raw(
            &[
                "tar",
                "-x",
                "--no-same-owner",
                "--no-overwrite-dir",
                "-m",
                "-f",
                "-",
                "-C",
                "/",
            ],
            Some(&tar),
        )?;
        if !r.status.success() {
            return Err(Error::Invalid(format!(
                "restore: {}",
                String::from_utf8_lossy(&r.stderr)
            )));
        }
        if let Some((t, _)) = self.canary.clone() {
            let st = self.arm()?;
            self.canary = Some((t, st));
        }
        Ok(())
    }

    fn destroy(self: Box<Self>) -> Result<()> {
        drop(self);
        Ok(())
    }
}

impl Drop for ContainerSandbox {
    fn drop(&mut self) {
        let _ = run(&["rm", "-f", &self.cid]);
        self.parts.teardown();
        for p in &self.snapshots {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Pre-started containers for closed-network runs (CHG-098): acquiring one copies the workspace
/// in, without the container start.
#[derive(Debug)]
pub struct WarmPool {
    driver: ContainerDriver,
    limits: Limits,
    ready: VecDeque<String>,
}

impl WarmPool {
    /// A pool started with `size` containers.
    pub fn new(driver: ContainerDriver, limits: Limits, size: usize) -> Result<WarmPool> {
        let mut p = WarmPool {
            driver,
            limits,
            ready: VecDeque::new(),
        };
        p.fill(size)?;
        Ok(p)
    }

    /// Starts containers until `size` are ready.
    pub fn fill(&mut self, size: usize) -> Result<()> {
        while self.ready.len() < size {
            let name = format!("cerag-warm-{}", random_hex(6));
            let cid = self.driver.start(&name, "none", &self.limits)?;
            self.ready.push_back(cid);
        }
        Ok(())
    }

    /// Containers ready.
    pub fn ready(&self) -> usize {
        self.ready.len()
    }

    /// A sandbox for a closed-network spec: a warm container when there is one, else a cold start.
    pub fn acquire(&mut self, spec: &SandboxSpec) -> Result<ContainerSandbox> {
        if !(spec.egress.allow.is_empty() && spec.egress.mirrors.is_empty()) {
            return self.driver.open(spec);
        }
        let cid = match self.ready.pop_front() {
            Some(c) => c,
            None => self
                .driver
                .start(&format!("cerag-sb-{}", random_hex(6)), "none", &self.limits)?,
        };
        ContainerSandbox::adopt(
            cid,
            Parts {
                id: random_hex(6),
                net: None,
                relay: None,
                proxy: None,
            },
            spec.clone(),
        )
    }
}

impl Drop for WarmPool {
    fn drop(&mut self) {
        for c in self.ready.drain(..) {
            let _ = run(&["rm", "-f", &c]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_must_be_pinned() {
        assert!(pinned(
            "node@sha256:d6aa754f16b3197301076f047b5def2f02ea1dbbc2ca920407d46d7ec7f87b20"
        ));
        assert!(!pinned("node:24-bookworm-slim"));
        assert!(!pinned("node:latest"));
    }

    #[test]
    fn run_arguments_drop_privileges_and_set_limits() {
        let d = ContainerDriver {
            image: "img@sha256:x".into(),
            relay_image: "r@sha256:y".into(),
            runtime: Some("runsc".into()),
        };
        let a = d
            .run_args(
                "n",
                "none",
                &Limits {
                    processes: 64,
                    memory_bytes: 1 << 28,
                    ..Limits::default()
                },
            )
            .join(" ");
        for want in [
            "--network none",
            "--read-only",
            "--cap-drop ALL",
            "--security-opt no-new-privileges",
            "--pids-limit 64",
            "--memory 268435456",
            "--memory-swap 268435456",
            "--user 65534:65534",
            "--ulimit core=0:0",
            "--runtime runsc",
            "--ipc private",
        ] {
            assert!(a.contains(want), "{want} in {a}");
        }
        for never in [
            "--privileged",
            "docker.sock",
            "--cap-add",
            "seccomp=unconfined",
            "--pid host",
            "--network host",
            "-v ",
        ] {
            assert!(!a.contains(never), "{never} in {a}");
        }
        assert!(a.ends_with("img@sha256:x infinity"));
    }
}
