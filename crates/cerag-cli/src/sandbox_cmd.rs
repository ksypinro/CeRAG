//! `cerag sandbox run|check` (BP-36): run a command in the local sandbox, and check that the sandbox
//! works on this machine.

use crate::index_cmd::fail;
use cerag_sandbox::{Command, Egress, LocalDriver, LocalSandbox, Sandbox, SandboxSpec};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "usage: cerag sandbox run --workspace DIR [--allow DOMAIN,...] [--mirror NAME=HOST:PORT]
                         [--timeout SECS] [--memory MB] [--processes N] [--sanitise-git] -- COMMAND [ARGS...]
       cerag sandbox check
       cerag sandbox mirror --cache DIR [--port N] [--secrets FILE --upstream NAME --index URL --files URL]
       cerag sandbox image build --context DIR --file CONTAINERFILE --tag TAG
       cerag sandbox image scan IMAGE [--offline]
       cerag sandbox warm-start --image IMAGE@sha256:... [--runs N]";

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

/// The driver, with this executable as the launcher (`cerag sandbox-launch`).
pub fn driver() -> Result<LocalDriver, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current executable: {e}"))?;
    LocalDriver::new(vec![exe.display().to_string(), "sandbox-launch".into()]).map_err(|e| e.to_string())
}

/// Opens a sandbox. A clone's Git configuration is rewritten by the sandbox, so a workspace that is
/// a clone (not a worktree) needs `sanitise_git`: never point it at a checkout whose configuration
/// you want to keep.
pub fn open(spec: &SandboxSpec, sanitise_git: bool) -> Result<LocalSandbox, String> {
    if spec.workspace.join(".git").is_dir() && !sanitise_git {
        return Err(format!(
            "{} is a clone: the sandbox would rewrite its .git/config. Use a worktree (cerag worktree) or pass --sanitise-git",
            spec.workspace.display()
        ));
    }
    driver()?.open(spec).map_err(|e| e.to_string())
}

/// `cerag sandbox …`.
pub fn sandbox(args: &[&str]) -> ExitCode {
    let r = match args {
        ["run", rest @ ..] => run(rest),
        ["check"] => check(),
        ["mirror", rest @ ..] => mirror(rest),
        ["image", "build", rest @ ..] => image_build(rest),
        ["image", "scan", image, rest @ ..] => image_scan(image, rest),
        ["warm-start", rest @ ..] => warm_start(rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(code) => code,
        Err(e) => fail(e),
    }
}

fn run(args: &[&str]) -> Result<ExitCode, String> {
    let split = args.iter().position(|a| *a == "--").ok_or(USAGE)?;
    let (opts, cmd) = (&args[..split], &args[split + 1..]);
    if cmd.is_empty() {
        return Err(USAGE.into());
    }
    let ws = PathBuf::from(value(opts, "--workspace").ok_or(USAGE)?);
    let mut spec = SandboxSpec::new(&ws);
    if let Some(a) = value(opts, "--allow") {
        spec.egress = Egress {
            allow: a.split(',').map(str::to_string).collect(),
            ..spec.egress
        };
    }
    if let Some(m) = value(opts, "--mirror") {
        let (name, addr) = m.split_once('=').ok_or("--mirror takes NAME=HOST:PORT")?;
        let addr = addr.parse().map_err(|_| "--mirror takes NAME=HOST:PORT")?;
        spec.egress.mirrors.push((name.to_string(), addr));
    }
    if let Some(t) = value(opts, "--timeout") {
        spec.limits.wall = Duration::from_secs(t.parse().map_err(|_| "--timeout takes seconds")?);
    }
    if let Some(m) = value(opts, "--memory") {
        spec.limits.memory_bytes = m.parse::<u64>().map_err(|_| "--memory takes megabytes")? << 20;
    }
    if let Some(n) = value(opts, "--processes") {
        spec.limits.processes = n.parse().map_err(|_| "--processes takes a number")?;
    }
    let mut sb = open(&spec, opts.contains(&"--sanitise-git"))?;
    let mut c = Command::new(cmd.iter().copied());
    if !spec.egress.allow.is_empty() || !spec.egress.mirrors.is_empty() {
        c = c.proxied();
    }
    let r = sb.exec(&c, &spec.limits).map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?);
    Ok(if r.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// A quick self-check: a command runs, the home directory and the network are closed, writes outside
/// the workspace fail. The full escape suite is `cargo test -p cerag-sandbox --test escape`.
fn check() -> Result<ExitCode, String> {
    let ws = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut sb = driver()?
        .open(&SandboxSpec::new(ws.path()))
        .map_err(|e| e.to_string())?;
    let home = std::env::var("HOME").unwrap_or_default();
    let checks: [(&str, String, bool); 4] = [
        ("runs a command", "echo ok".into(), true),
        ("home directory unreadable", format!("ls '{home}'"), false),
        (
            "no network",
            "/usr/bin/curl -sS -m 5 https://example.com".into(),
            false,
        ),
        (
            "no writes outside the workspace",
            format!("echo x > '{home}/cerag-sandbox-check'"),
            false,
        ),
    ];
    let mut ok = true;
    for (name, script, want) in checks {
        let r = sb
            .exec(&Command::new(["/bin/sh", "-c", script.as_str()]), &sb_limits())
            .map_err(|e| e.to_string())?;
        let pass = r.ok() == want;
        ok &= pass;
        println!("{} {name}", if pass { "pass" } else { "FAIL" });
    }
    let _ = std::fs::remove_file(Path::new(&home).join("cerag-sandbox-check"));
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

fn sb_limits() -> cerag_sandbox::Limits {
    cerag_sandbox::Limits {
        wall: Duration::from_secs(20),
        ..Default::default()
    }
}

/// Runs a code-mode script in the sandbox (SEC-086): no network, the tool socket only, CPU, memory
/// and time limits, output capped and labelled. Prints the result as JSON.
pub fn codemode_run(script: &Path, socket: &Path, sdk: &Path, timeout: Duration) -> Result<ExitCode, String> {
    let lang = match script.extension().and_then(|e| e.to_str()) {
        Some("py") => "python",
        Some("js" | "mjs" | "ts") => "node",
        _ => return Err("the script must be .py, .js, .mjs or .ts".into()),
    };
    let ws = tempfile::tempdir().map_err(|e| e.to_string())?;
    let name = script.file_name().ok_or("script has no file name")?;
    let sdk = sdk
        .canonicalize()
        .map_err(|e| format!("{}: {e}", sdk.display()))?;
    let mut spec = SandboxSpec::new(ws.path());
    spec.unix_sockets = vec![socket.to_path_buf()];
    spec.read_allow = vec![sdk.clone()];
    spec.limits = cerag_sandbox::Limits {
        cpu_secs: timeout.as_secs().max(1),
        memory_bytes: 1 << 30,
        processes: 16,
        wall: timeout,
        output_bytes: 64 << 10,
        ..cerag_sandbox::Limits::default()
    };
    spec.canaries = true;
    let mut sb = driver()?.open(&spec).map_err(|e| e.to_string())?;
    sb.copy_in(script, Path::new(name)).map_err(|e| e.to_string())?;
    let socket = socket
        .canonicalize()
        .map_err(|e| format!("{}: {e}", socket.display()))?;
    let name = name.to_string_lossy().to_string();
    let cmd = match lang {
        "python" => {
            Command::new(["python3", name.as_str()]).env("PYTHONPATH", sdk.join("py").display().to_string())
        }
        _ => Command::new(["node", "--experimental-strip-types", name.as_str()]),
    }
    .env("CERAG_CODEMODE_SOCKET", socket.display().to_string());
    let r = sb.exec(&cmd, &spec.limits).map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?);
    Ok(if r.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// Fetches upstream over HTTPS with the platform's roots.
struct Https(reqwest::blocking::Client);

impl cerag_sandbox::mirror::Upstream for Https {
    fn get(&self, url: &str, authorization: Option<&str>) -> Result<(u16, Vec<u8>), String> {
        let mut r = self.0.get(url).header("Accept", "text/html");
        if let Some(a) = authorization {
            r = r.header("Authorization", a);
        }
        let resp = r.send().map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        Ok((status, resp.bytes().map_err(|e| e.to_string())?.to_vec()))
    }
}

/// Credentials from the broker: a grant per request for the named upstream, exchanged at once.
struct BrokerAuth {
    broker: cerag_authz::broker::Broker,
    upstream: String,
    index: String,
}

impl cerag_sandbox::mirror::Auth for BrokerAuth {
    fn authorization(&self, url: &str) -> Option<String> {
        if !url.starts_with(&self.index) {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        let g = self
            .broker
            .mint(
                "mirror-fetch",
                "*",
                &["registry:read"],
                Some(&self.upstream),
                60,
                now,
            )
            .ok()?;
        self.broker
            .credential(&g, &self.upstream, now)
            .ok()
            .map(|c| c.header())
    }
}

/// `cerag sandbox mirror`: serves the pull-through mirror until killed.
fn mirror(args: &[&str]) -> Result<ExitCode, String> {
    use std::sync::Arc;
    let cache = PathBuf::from(value(args, "--cache").ok_or(USAGE)?);
    let mut cfg = cerag_sandbox::mirror::Config::pypi(&cache);
    if let Some(i) = value(args, "--index") {
        cfg.index = i.trim_end_matches('/').to_string();
    }
    if let Some(f) = value(args, "--files") {
        cfg.files = f.trim_end_matches('/').to_string();
    }
    let tls = cerag_connectors::tls::client_config(None).map_err(|e| e.to_string())?;
    let http = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .tls_backend_preconfigured(tls)
        .build()
        .map_err(|e| e.to_string())?;
    let auth: Option<Arc<dyn cerag_sandbox::mirror::Auth>> =
        match (value(args, "--secrets"), value(args, "--upstream")) {
            (Some(f), Some(u)) => {
                let broker = cerag_authz::broker::Broker::from_file(Path::new(f))?;
                Some(Arc::new(BrokerAuth {
                    broker,
                    upstream: u.to_string(),
                    index: cfg.index.clone(),
                }))
            }
            (None, None) => None,
            _ => return Err("--secrets and --upstream go together".into()),
        };
    let port: u16 = value(args, "--port")
        .unwrap_or("0")
        .parse()
        .map_err(|_| "--port takes a number")?;
    let m = cerag_sandbox::mirror::Mirror::start_on(cfg, Arc::new(Https(http)), auth, ("127.0.0.1", port))
        .map_err(|e| e.to_string())?;
    println!("cerag sandbox mirror: http://127.0.0.1:{}/simple/", m.port());
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn image_build(args: &[&str]) -> Result<ExitCode, String> {
    let ctx = PathBuf::from(value(args, "--context").ok_or(USAGE)?);
    let file = value(args, "--file").ok_or(USAGE)?;
    let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let id = cerag_sandbox::image::build(&ctx, &text, value(args, "--tag").ok_or(USAGE)?)?;
    println!("{id}");
    Ok(ExitCode::SUCCESS)
}

fn image_scan(image: &str, args: &[&str]) -> Result<ExitCode, String> {
    let s = cerag_sandbox::image::scan(image, args.contains(&"--offline"))?;
    println!("{}", serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?);
    Ok(if s.passes() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// `cerag sandbox warm-start`: workspace start times from a warm pool and cold (CHG-098).
fn warm_start(args: &[&str]) -> Result<ExitCode, String> {
    use cerag_sandbox::Sandbox;
    use cerag_sandbox::container::{ContainerDriver, WarmPool};
    let image = value(args, "--image").ok_or(USAGE)?;
    let runs: usize = value(args, "--runs")
        .unwrap_or("20")
        .parse()
        .map_err(|_| "--runs takes a number")?;
    let d = ContainerDriver::new(image, image).map_err(|e| e.to_string())?;
    let ws = tempfile::tempdir().map_err(|e| e.to_string())?;
    for i in 0..50 {
        std::fs::write(ws.path().join(format!("f{i}.txt")), "x".repeat(4096)).map_err(|e| e.to_string())?;
    }
    let limits = cerag_sandbox::Limits {
        wall: Duration::from_secs(30),
        ..Default::default()
    };
    let spec = SandboxSpec::new(ws.path());
    let pct = |v: &mut Vec<f64>, q: f64| {
        v.sort_by(f64::total_cmp);
        v[((v.len() as f64 - 1.0) * q).round() as usize]
    };
    let mut cold = Vec::new();
    for _ in 0..runs {
        let t = std::time::Instant::now();
        let mut sb = d.open(&spec).map_err(|e| e.to_string())?;
        sb.exec(&Command::new(["true"]), &limits)
            .map_err(|e| e.to_string())?;
        cold.push(t.elapsed().as_secs_f64());
    }
    let mut pool = WarmPool::new(d, limits, runs).map_err(|e| e.to_string())?;
    let mut warm = Vec::new();
    for _ in 0..runs {
        let t = std::time::Instant::now();
        let mut sb = pool.acquire(&spec).map_err(|e| e.to_string())?;
        sb.exec(&Command::new(["true"]), &limits)
            .map_err(|e| e.to_string())?;
        warm.push(t.elapsed().as_secs_f64());
    }
    let out = serde_json::json!({
        "runs": runs,
        "workspace_files": 50,
        "warm_s": { "p50": pct(&mut warm, 0.5), "p95": pct(&mut warm, 0.95), "max": warm.last() },
        "cold_s": { "p50": pct(&mut cold, 0.5), "p95": pct(&mut cold, 0.95), "max": cold.last() },
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(ExitCode::SUCCESS)
}
