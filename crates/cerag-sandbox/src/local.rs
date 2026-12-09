//! The local driver: one sandbox per run, on this machine.

use crate::canary::Canaries;
use crate::egress::{self, Proxy};
use crate::launch::Rlimits;
use crate::output::Collector;
use crate::{
    Alert, Command, Error, ExecResult, Killed, Limits, Net, Result, Sandbox, SandboxDriver, SandboxSpec,
    SnapshotId, io,
};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

/// The operating system a driver targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    /// macOS: Seatbelt.
    Macos,
    /// Linux: bubblewrap.
    Linux,
}

impl Os {
    /// This machine's, when supported.
    pub fn current() -> Option<Os> {
        if cfg!(target_os = "macos") {
            Some(Os::Macos)
        } else if cfg!(target_os = "linux") {
            Some(Os::Linux)
        } else {
            None
        }
    }
}

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join(name))
                .find(|c| c.is_file())
        })
        .unwrap_or(None)
}

/// The local driver.
#[derive(Debug, Clone)]
pub struct LocalDriver {
    os: Os,
    launcher: Vec<String>,
    home: Option<PathBuf>,
}

impl LocalDriver {
    /// A driver for this machine. `launcher` is the launcher's program and leading arguments:
    /// `["/path/cerag-sandbox-launch"]` or `["/path/cerag", "sandbox-launch"]`.
    pub fn new(launcher: Vec<String>) -> Result<LocalDriver> {
        let os = Os::current()
            .ok_or_else(|| Error::Unavailable("no local sandbox for this operating system".into()))?;
        if launcher.is_empty() {
            return Err(Error::Invalid("empty launcher".into()));
        }
        let d = LocalDriver {
            os,
            launcher,
            home: None,
        };
        d.check()?;
        Ok(d)
    }

    /// The same driver protecting another home directory than `$HOME` (another account's, or a
    /// test's).
    pub fn with_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home = Some(home.into());
        self
    }

    /// Checks that the sandbox mechanism exists here.
    pub fn check(&self) -> Result<()> {
        match self.os {
            Os::Macos if Path::new(SANDBOX_EXEC).exists() => Ok(()),
            Os::Macos => Err(Error::Unavailable(format!("{SANDBOX_EXEC} not found"))),
            Os::Linux => find_on_path("bwrap")
                .map(|_| ())
                .ok_or_else(|| Error::Unavailable("bwrap not found on PATH".into())),
        }
    }

    /// Creates a sandbox, as its concrete type.
    pub fn open(&self, spec: &SandboxSpec) -> Result<LocalSandbox> {
        LocalSandbox::new(self.os, self.launcher.clone(), self.home.clone(), spec.clone())
    }
}

impl SandboxDriver for LocalDriver {
    fn create(&self, spec: &SandboxSpec) -> Result<Box<dyn Sandbox>> {
        Ok(Box::new(self.open(spec)?))
    }
}

/// A local sandbox.
#[derive(Debug)]
pub struct LocalSandbox {
    os: Os,
    launcher: Vec<String>,
    spec: SandboxSpec,
    real_home: PathBuf,
    workspace: PathBuf,
    root: PathBuf,
    owned_root: bool,
    home: PathBuf,
    tmp: PathBuf,
    meta: PathBuf,
    readable: Vec<PathBuf>,
    sockets: Vec<PathBuf>,
    git: crate::git::Hardening,
    base_env: Vec<(String, String)>,
    proxy: Option<Proxy>,
    canaries: Option<Canaries>,
    run_id: String,
    used_wall: Duration,
    used_commands: u32,
    used_output: u64,
    denied_seen: u32,
    snapshots: u32,
}

fn canonical(p: &Path) -> Result<PathBuf> {
    io(p.display(), p.canonicalize())
}

/// A relative path with no `..`, root or prefix components.
fn relative(p: &Path) -> Result<&Path> {
    if p.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        Ok(p)
    } else {
        Err(Error::Invalid(format!(
            "{} must be relative to the workspace, without ..",
            p.display()
        )))
    }
}

/// Creates `rel`'s directories under `base` one at a time, refusing symbolic links.
fn safe_dirs(base: &Path, rel: &Path) -> Result<PathBuf> {
    let mut cur = base.to_path_buf();
    for c in rel.components() {
        if let Component::Normal(n) = c {
            cur.push(n);
            match std::fs::symlink_metadata(&cur) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(Error::Invalid(format!("{} is a symbolic link", cur.display())));
                }
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(Error::Invalid(format!("{} is not a directory", cur.display()))),
                Err(_) => io(cur.display(), std::fs::create_dir(&cur))?,
            }
        }
    }
    Ok(cur)
}

/// Copies a tree, copying symbolic links as links and never following them.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let m = io(from.display(), std::fs::symlink_metadata(from))?;
    if m.file_type().is_symlink() {
        let target = io(from.display(), std::fs::read_link(from))?;
        io(to.display(), std::os::unix::fs::symlink(target, to))
    } else if m.is_dir() {
        if std::fs::symlink_metadata(to).is_err() {
            io(to.display(), std::fs::create_dir(to))?;
        }
        for e in io(from.display(), std::fs::read_dir(from))? {
            let e = io(from.display(), e)?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        io(to.display(), std::fs::copy(from, to)).map(|_| ())
    }
}

/// Gives the owner write permission on a tree's directories, so that it can be removed (some
/// tools write read-only directories).
fn make_writable(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let m = std::fs::symlink_metadata(p)?;
    if m.is_dir() {
        let mode = m.permissions().mode();
        if mode & 0o700 != 0o700 {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode | 0o700))?;
        }
        for e in std::fs::read_dir(p)? {
            make_writable(&e?.path())?;
        }
    }
    Ok(())
}

fn user_processes() -> u64 {
    let uid = rustix::process::getuid().as_raw().to_string();
    std::process::Command::new("/bin/ps")
        .args(["-U", &uid, "-o", "pid="])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().count() as u64)
        .unwrap_or(0)
}

/// Resident memory of a process group, bytes.
fn group_rss(pgid: u32) -> u64 {
    let Ok(o) = std::process::Command::new("/bin/ps")
        .args(["-A", "-o", "pgid=,rss="])
        .output()
    else {
        return 0;
    };
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let g: u32 = it.next()?.parse().ok()?;
            let kb: u64 = it.next()?.parse().ok()?;
            (g == pgid).then_some(kb * 1024)
        })
        .sum()
}

fn kill_group(pgid: u32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pgid as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
}

impl LocalSandbox {
    fn new(os: Os, launcher: Vec<String>, home: Option<PathBuf>, spec: SandboxSpec) -> Result<LocalSandbox> {
        let real_home = home
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .ok_or_else(|| Error::Invalid("HOME is not set".into()))?;
        let real_home = canonical(&real_home)?;
        let workspace = canonical(&spec.workspace)?;
        if !workspace.is_dir() {
            return Err(Error::Invalid(format!(
                "{} is not a directory",
                workspace.display()
            )));
        }
        if workspace == real_home || real_home.starts_with(&workspace) {
            return Err(Error::Invalid(
                "the workspace cannot be the home directory or contain it".into(),
            ));
        }
        let run_id = crate::canary::random_hex(8);
        let (root, owned_root) = match &spec.root {
            Some(r) => {
                io(r.display(), std::fs::create_dir_all(r))?;
                (canonical(r)?, false)
            }
            None => {
                let r = std::env::temp_dir().join(format!("cerag-sb-{run_id}"));
                io(r.display(), std::fs::create_dir(&r))?;
                (canonical(&r)?, true)
            }
        };
        io(
            root.display(),
            std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)),
        )?;
        let (home, tmp, meta) = (root.join("home"), root.join("tmp"), root.join("meta"));
        for d in [&home, &tmp, &meta] {
            io(d.display(), std::fs::create_dir_all(d))?;
        }
        if workspace.starts_with(&root) || root.starts_with(&workspace) {
            return Err(Error::Invalid(
                "the sandbox directory and the workspace must not overlap".into(),
            ));
        }

        let git = io("git hardening", crate::git::harden(&workspace))?;
        let gitconfig = meta.join("gitconfig");
        io(
            gitconfig.display(),
            std::fs::write(&gitconfig, crate::git::global_config()),
        )?;
        let now = SystemTime::now();
        io(
            "package-manager configuration",
            crate::packages::write_configs(&home, spec.min_release_age_days, now),
        )?;
        let canaries = if spec.canaries {
            Some(io("canaries", Canaries::plant(&home))?)
        } else {
            None
        };

        let proxy = if spec.egress.allow.is_empty() && spec.egress.mirrors.is_empty() {
            None
        } else {
            let policy = egress::Policy {
                allow: spec.egress.allow.clone(),
                mirrors: spec.egress.mirrors.clone(),
                upload_cap_bytes: spec.egress.upload_cap_bytes,
                canary: canaries.as_ref().map(|c| c.token().to_string()),
            };
            Some(io(
                "egress proxy",
                Proxy::start(policy, &meta.join("egress.jsonl")),
            )?)
        };

        let mut readable = vec![meta.clone()];
        if let Ok(l) = Path::new(&launcher[0]).canonicalize() {
            readable.push(l);
        }
        readable.extend(spec.read_allow.iter().filter_map(|p| p.canonicalize().ok()));
        readable.extend(git.read.iter().cloned());
        let sockets = spec
            .unix_sockets
            .iter()
            .map(|s| canonical(s))
            .collect::<Result<Vec<_>>>()?;

        let mut base_env = crate::envbase::baseline(&home, &tmp);
        base_env.extend(crate::git::env(&gitconfig));
        base_env.extend(crate::packages::env(&home, spec.min_release_age_days, now));

        Ok(LocalSandbox {
            os,
            launcher,
            spec,
            real_home,
            workspace,
            root,
            owned_root,
            home,
            tmp,
            meta,
            readable,
            sockets,
            git,
            base_env,
            proxy,
            canaries,
            run_id,
            used_wall: Duration::ZERO,
            used_commands: 0,
            used_output: 0,
            denied_seen: 0,
            snapshots: 0,
        })
    }

    /// The workspace (canonical).
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// The sandbox's home directory.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The sandbox's private directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The egress request log (JSON lines).
    pub fn egress_log(&self) -> PathBuf {
        self.meta.join("egress.jsonl")
    }

    /// The command log (JSON lines).
    pub fn command_log(&self) -> PathBuf {
        self.meta.join("commands.jsonl")
    }

    /// The canaries, when planted.
    pub fn canaries(&self) -> Option<&Canaries> {
        self.canaries.as_ref()
    }

    /// The Git hardening applied to the workspace.
    pub fn git(&self) -> &crate::git::Hardening {
        &self.git
    }

    /// The egress proxy's counts, when it runs.
    pub fn egress_counts(&self) -> Option<egress::Counts> {
        self.proxy.as_ref().map(Proxy::counts)
    }

    fn sweep(&self, pgid: Option<u32>) {
        if let Some(g) = pgid {
            kill_group(g);
        }
        // Processes that left the group: found by the run marker in their environment.
        let marker = format!("CERAG_SANDBOX_RUN={}", self.run_id);
        if let Ok(o) = std::process::Command::new("/bin/ps")
            .args(["eww", "-A", "-o", "pid=,command="])
            .output()
        {
            for line in String::from_utf8_lossy(&o.stdout).lines() {
                if line.contains(&marker)
                    && let Some(pid) = line
                        .split_whitespace()
                        .next()
                        .and_then(|p| p.parse::<i32>().ok())
                        .and_then(rustix::process::Pid::from_raw)
                {
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                }
            }
        }
    }

    fn command(&self, cmd: &Command, limits: &Limits, seq: u32) -> Result<(std::process::Command, PathBuf)> {
        let rel = relative(&cmd.cwd)?;
        let cwd = self.workspace.join(rel);
        let mut env = self.base_env.clone();
        let proxy_port = match (cmd.net, &self.proxy) {
            (Net::Closed, _) => None,
            (Net::Proxied, Some(p)) => Some(p.port()),
            (Net::Proxied, None) => {
                return Err(Error::Invalid(
                    "a proxied command needs an egress allowlist".into(),
                ));
            }
        };
        if let Some(port) = proxy_port {
            env.extend(crate::envbase::proxy(port));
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
        env.push(("CERAG_SANDBOX_RUN".into(), self.run_id.clone()));
        let rl = Rlimits {
            cpu: Some(limits.cpu_secs),
            nofile: Some(limits.open_files),
            fsize: Some(limits.file_size_bytes),
            nproc: Some(match self.os {
                Os::Macos => user_processes() + limits.processes,
                Os::Linux => limits.processes,
            }),
            address_space: Some(limits.memory_bytes),
        };
        let mut tail: Vec<String> = self.launcher.clone();
        tail.extend(rl.args());
        tail.extend(cmd.argv.iter().cloned());
        let mut c = match self.os {
            Os::Macos => {
                let inputs = crate::seatbelt::Inputs {
                    home: self.real_home.clone(),
                    workspace: self.workspace.clone(),
                    writable: vec![self.home.clone(), self.tmp.clone()],
                    readable: self.readable.clone(),
                    protect: self.git.protect.clone(),
                    proxy_port,
                    unix_sockets: self.sockets.clone(),
                    loopback: self.spec.loopback,
                };
                let profile = self.meta.join(format!("cmd-{seq}.sb"));
                io(
                    profile.display(),
                    std::fs::write(&profile, crate::seatbelt::profile(&inputs)),
                )?;
                let mut c = std::process::Command::new(SANDBOX_EXEC);
                c.arg("-f").arg(&profile).args(&tail);
                c.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
                c
            }
            Os::Linux => {
                if proxy_port.is_some() {
                    return Err(Error::Unavailable(
                        "proxied commands on Linux need the Unix-socket bridge, which is not built".into(),
                    ));
                }
                let bwrap =
                    find_on_path("bwrap").ok_or_else(|| Error::Unavailable("bwrap not found".into()))?;
                let inputs = crate::bwrap::Inputs {
                    home: self.real_home.clone(),
                    workspace: self.workspace.clone(),
                    writable: vec![self.home.clone(), self.tmp.clone()],
                    readable: self.readable.clone(),
                    protect: self.git.protect.iter().filter(|p| p.exists()).cloned().collect(),
                    unix_sockets: self.sockets.clone(),
                    env,
                    cwd: cwd.clone(),
                };
                let mut c = std::process::Command::new(bwrap);
                c.args(crate::bwrap::args(&inputs)).args(&tail);
                c.env_clear();
                c
            }
        };
        c.current_dir(&cwd);
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        c.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        Ok((c, cwd))
    }

    fn log_command(&self, cmd: &Command, r: &ExecResult) {
        #[derive(serde::Serialize)]
        struct Line<'a> {
            argv: Vec<String>,
            net: &'a str,
            code: Option<i32>,
            signal: Option<i32>,
            killed: Option<Killed>,
            wall_ms: u64,
            alerts: &'a [Alert],
            egress_denied: u32,
        }
        let line = Line {
            argv: cmd.argv.iter().map(|a| crate::output::redact(a)).collect(),
            net: if cmd.net == Net::Proxied {
                "proxied"
            } else {
                "closed"
            },
            code: r.code,
            signal: r.signal,
            killed: r.killed,
            wall_ms: r.wall_ms,
            alerts: &r.alerts,
            egress_denied: r.egress_denied,
        };
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.command_log())
            && let Ok(mut v) = serde_json::to_vec(&line)
        {
            v.push(b'\n');
            let _ = f.write_all(&v);
        }
    }
}

impl Sandbox for LocalSandbox {
    fn exec(&mut self, cmd: &Command, limits: &Limits) -> Result<ExecResult> {
        self.exec_controlled(cmd, limits, &|| false)
    }

    fn exec_controlled(
        &mut self,
        cmd: &Command,
        limits: &Limits,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ExecResult> {
        if cancelled() {
            return Err(Error::Invalid("cancelled before starting command".into()));
        }
        if cmd.argv.is_empty() {
            return Err(Error::Invalid("empty command".into()));
        }
        let run = self.spec.run;
        if self.used_commands >= run.commands {
            return Err(Error::Invalid(format!("run limit: {} commands", run.commands)));
        }
        if self.used_output >= run.output_bytes {
            return Err(Error::Invalid(format!(
                "run limit: {} bytes of output",
                run.output_bytes
            )));
        }
        let left = run.wall.saturating_sub(self.used_wall);
        if left.is_zero() {
            return Err(Error::Invalid(format!("run limit: {}s", run.wall.as_secs())));
        }
        let wall = limits.wall.min(left);
        self.used_commands += 1;
        let (mut c, _) = self.command(cmd, limits, self.used_commands)?;

        let start = Instant::now();
        let mut child = io("spawn", c.spawn())?;
        let pgid = child.id();
        if let Some(mut stdin) = child.stdin.take() {
            let input = cmd.stdin.clone();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
        let (tx, rx) = mpsc::channel::<(usize, Vec<u8>)>();
        for (idx, stream) in [
            (
                0usize,
                child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
            ),
            (
                1,
                child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
            ),
        ] {
            if let Some(mut s) = stream {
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
        let mut killed: Option<Killed> = None;
        let mut status = None;
        let mut last_mem = Instant::now();
        let mut exited_at: Option<Instant> = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok((idx, chunk)) => out[idx].push(&chunk),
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
                exited_at = Some(Instant::now());
                // Anything the command left running in its group goes with it.
                self.sweep(Some(pgid));
            }
            if status.is_none() && killed.is_none() {
                if cancelled() {
                    killed = Some(Killed::Cancelled);
                } else if start.elapsed() > wall {
                    killed = Some(Killed::Wall);
                } else if out[0].bytes() + out[1].bytes() > kill_at {
                    killed = Some(Killed::Output);
                } else if last_mem.elapsed() > Duration::from_millis(250) {
                    last_mem = Instant::now();
                    if group_rss(pgid) > limits.memory_bytes {
                        killed = Some(Killed::Memory);
                    }
                }
                if killed.is_some() {
                    self.sweep(Some(pgid));
                    let _ = child.kill();
                }
            }
            // Readers held open by an escaped process: stop waiting after a grace period.
            if exited_at.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                break;
            }
        }
        let status = match status {
            Some(s) => s,
            None => io("wait", child.wait())?,
        };
        self.sweep(Some(pgid));
        let elapsed = start.elapsed();
        self.used_wall += elapsed;

        let mut alerts = Vec::new();
        if let Some(c) = self.canaries.as_mut() {
            for path in c.touched() {
                alerts.push(Alert::CanaryTouched { path });
            }
            if out.iter().any(|o| c.in_text(&o.raw())) {
                alerts.push(Alert::CanaryInOutput);
            }
        }
        let mut egress_denied = 0;
        if let Some(p) = &self.proxy {
            let (taken, d) = p.take_alerts_and_denied();
            alerts.extend(taken);
            egress_denied = d - self.denied_seen;
            self.denied_seen = d;
        }
        let [o, e] = out;
        let canary = self.canaries.as_ref().map(|c| c.token());
        let (stdout, stderr) = (o.finish(canary), e.finish(canary));
        self.used_output += (stdout.bytes - stdout.omitted) + (stderr.bytes - stderr.omitted);
        let r = ExecResult {
            code: status.code(),
            signal: std::os::unix::process::ExitStatusExt::signal(&status),
            killed,
            stdout,
            stderr,
            wall_ms: elapsed.as_millis() as u64,
            alerts,
            egress_denied,
        };
        self.log_command(cmd, &r);
        Ok(r)
    }

    fn copy_in(&mut self, from: &Path, to: &Path) -> Result<()> {
        let rel = relative(to)?;
        let name = rel
            .file_name()
            .ok_or_else(|| Error::Invalid("destination has no file name".into()))?;
        let dir = safe_dirs(&self.workspace, rel.parent().unwrap_or(Path::new("")))?;
        let dest = dir.join(name);
        if std::fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(Error::Invalid(format!("{} is a symbolic link", dest.display())));
        }
        copy_tree(from, &dest)
    }

    fn copy_out(&mut self, from: &Path, to: &Path) -> Result<()> {
        let rel = relative(from)?;
        let src = self.workspace.join(rel);
        let parent = canonical(src.parent().unwrap_or(&self.workspace))?;
        if !parent.starts_with(&self.workspace) {
            return Err(Error::Invalid(format!("{} leaves the workspace", from.display())));
        }
        copy_tree(&src, to)
    }

    fn snapshot(&mut self) -> Result<SnapshotId> {
        self.snapshots += 1;
        let id = format!("snapshot-{}", self.snapshots);
        let dir = self.root.join("snapshots").join(&id);
        for (from, to) in [(&self.workspace, dir.join("ws")), (&self.home, dir.join("home"))] {
            io(to.display(), std::fs::create_dir_all(&to))?;
            for e in io(from.display(), std::fs::read_dir(from))? {
                let e = io(from.display(), e)?;
                if e.file_name() != ".git" {
                    copy_tree(&e.path(), &to.join(e.file_name()))?;
                }
            }
        }
        Ok(SnapshotId(id))
    }

    fn restore(&mut self, id: &SnapshotId) -> Result<()> {
        if !id.0.starts_with("snapshot-") || id.0.contains('/') {
            return Err(Error::Invalid(format!("unknown snapshot {}", id.0)));
        }
        let dir = self.root.join("snapshots").join(&id.0);
        if !dir.is_dir() {
            return Err(Error::Invalid(format!("unknown snapshot {}", id.0)));
        }
        self.sweep(None);
        for (live, saved) in [
            (self.workspace.clone(), dir.join("ws")),
            (self.home.clone(), dir.join("home")),
        ] {
            for e in io(live.display(), std::fs::read_dir(&live))? {
                let e = io(live.display(), e)?;
                if e.file_name() == ".git" {
                    continue;
                }
                let p = e.path();
                let is_dir = std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir());
                let r = if is_dir {
                    make_writable(&p).and_then(|_| std::fs::remove_dir_all(&p))
                } else {
                    std::fs::remove_file(&p)
                };
                io(p.display(), r)?;
            }
            for e in io(saved.display(), std::fs::read_dir(&saved))? {
                let e = io(saved.display(), e)?;
                copy_tree(&e.path(), &live.join(e.file_name()))?;
            }
        }
        if let Some(c) = self.canaries.as_mut() {
            c.rearm();
        }
        Ok(())
    }

    fn destroy(self: Box<Self>) -> Result<()> {
        drop(self);
        Ok(())
    }
}

impl Drop for LocalSandbox {
    fn drop(&mut self) {
        self.sweep(None);
        self.proxy = None;
        if self.owned_root {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}
