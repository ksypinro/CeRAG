//! The daemon: `cerag daemon run`.
//!
//! - **One per user.** A lock in the private run directory admits one daemon per CERAG home; the socket
//!   is created in that directory with mode 0600.
//! - **Shared engines.** One engine per repository, shared by every client and profile, so decoded
//!   shards and open repositories are reused across agents.
//! - **Indexer.** A supervised child process at background priority keeps the overlays of the
//!   repositories in use current. It restarts with back-off if it exits.
//! - **Memory.** Every 30 seconds the daemon checks its resident memory; over the cap it drops its
//!   caches.
//! - **Offline.** Nothing here opens a network connection (NFR-035).

use crate::governance;
use crate::paths::{Layout, ensure_private_dir};
use crate::protocol::{Hello, Reply, Request, Status, Watched, read_frame, write_frame};
use crate::transport::{Listener, Stream};
use cerag_api::Api;
use cerag_tools::cursor::CursorKey;
use cerag_tools::{CallContext, Engine, Profile, RepoTarget};
use std::collections::BTreeMap;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most connections served at once.
pub const MAX_CONNECTIONS: usize = 64;

/// Daemon settings.
#[derive(Debug, Clone)]
pub struct DaemonOptions {
    /// Files under the CERAG home.
    pub layout: Layout,
    /// The program to run as the indexer (`<program> daemon __indexer`); `None` runs no indexer.
    pub indexer: Option<PathBuf>,
    /// Exit after this long without requests.
    pub idle_exit: Option<Duration>,
}

impl DaemonOptions {
    /// Settings from the environment: this executable as the indexer, and `CERAG_DAEMON_IDLE_EXIT_SECS`.
    pub fn from_env() -> Self {
        Self {
            layout: Layout::from_env(),
            indexer: std::env::current_exe().ok(),
            idle_exit: std::env::var("CERAG_DAEMON_IDLE_EXIT_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|s| *s > 0)
                .map(Duration::from_secs),
        }
    }
}

struct IndexerState {
    stdin: Option<std::process::ChildStdin>,
    pid: Option<u32>,
}

struct State {
    opts: DaemonOptions,
    started: Instant,
    last_request: Mutex<Instant>,
    calls: AtomicU64,
    connections: AtomicUsize,
    stopping: AtomicBool,
    engines: Mutex<BTreeMap<(PathBuf, String), Arc<Engine>>>,
    watched: Mutex<Vec<Watched>>,
    indexer: Mutex<IndexerState>,
    restarts: AtomicU32,
    governance: Mutex<String>,
}

fn log(msg: &str) {
    eprintln!(
        "{} daemon[{}]: {msg}",
        cerag_catalog::catalog::now(),
        std::process::id()
    );
}

/// Runs the daemon until it is shut down or idle for `idle_exit`.
pub fn run(opts: DaemonOptions) -> Result<(), String> {
    let layout = opts.layout.clone();
    let run_dir = layout.run_dir();
    ensure_private_dir(&run_dir)?;
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(layout.lock())
        .map_err(|e| format!("{}: {e}", layout.lock().display()))?;
    if lock.try_lock().is_err() {
        return Err("a daemon is already running for this CERAG home".into());
    }
    // Under the lock, any existing socket or endpoint is left over from a daemon that did not exit
    // cleanly: binding replaces it.
    let listener = Listener::bind(&layout)?;
    log(&format!("listening on {}", listener.describe(&layout)));
    // The flight recorder keeps recent history in memory and writes it out after an internal error.
    cerag_telemetry::recorder::global().set_error_dump_dir(Some(layout.debug_dir()));

    let state = Arc::new(State {
        opts,
        started: Instant::now(),
        last_request: Mutex::new(Instant::now()),
        calls: AtomicU64::new(0),
        connections: AtomicUsize::new(0),
        stopping: AtomicBool::new(false),
        engines: Mutex::new(BTreeMap::new()),
        watched: Mutex::new(Vec::new()),
        indexer: Mutex::new(IndexerState {
            stdin: None,
            pid: None,
        }),
        restarts: AtomicU32::new(0),
        governance: Mutex::new("no indexer".into()),
    });
    if let Some(program) = state.opts.indexer.clone() {
        let s = state.clone();
        spawn_named("supervisor", move || supervise(&s, &program));
    }
    {
        let s = state.clone();
        spawn_named("housekeeping", move || housekeeping(&s));
    }
    let gate = listener.gate();
    loop {
        let conn = listener.accept_raw();
        if state.stopping.load(Ordering::SeqCst) {
            // `stop` is exiting the process; never return first and cut it short.
            loop {
                std::thread::park();
            }
        }
        let Ok(stream) = conn else { continue };
        let s = state.clone();
        spawn_named("connection", move || {
            if let Some(stream) = gate.admit(stream) {
                serve_connection(&s, stream);
            }
        });
    }
}

/// Spawns a named thread (names show in `ps -T` and `/proc/<pid>/task/*/comm`).
fn spawn_named(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        log(&format!("cannot start thread {name}: {e}"));
    }
}

/// Starts the indexer, sends it the watch list, and restarts it when it exits.
fn supervise(state: &State, program: &Path) {
    let mut backoff = Duration::from_secs(1);
    while !state.stopping.load(Ordering::SeqCst) {
        let mut cmd = Command::new(program);
        cmd.args(["daemon", "__indexer"])
            .env("CERAG_HOME", &state.opts.layout.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        // On Unix the indexer lowers its own priority; on Windows it starts in the idle class.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(crate::governance::INDEXER_CREATION_FLAGS);
        }
        let child = cmd.spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                log(&format!("cannot start the indexer: {e}"));
                std::thread::sleep(Duration::from_secs(30));
                continue;
            }
        };
        let started = Instant::now();
        {
            let mut ix = state.indexer.lock().unwrap_or_else(|e| e.into_inner());
            ix.pid = Some(child.id());
            ix.stdin = child.stdin.take();
            if let Some(stdin) = ix.stdin.as_mut() {
                for w in state.watched.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                    let _ = write_frame(stdin, w);
                }
            }
        }
        *state.governance.lock().unwrap_or_else(|e| e.into_inner()) =
            "indexer at background priority (see the daemon log)".into();
        let status = child.wait();
        {
            let mut ix = state.indexer.lock().unwrap_or_else(|e| e.into_inner());
            ix.pid = None;
            ix.stdin = None;
        }
        if state.stopping.load(Ordering::SeqCst) {
            return;
        }
        let code = status.ok().and_then(|s| s.code());
        state.restarts.fetch_add(1, Ordering::SeqCst);
        if code == Some(crate::indexer::RESTART_EXIT) {
            log("indexer restarted over the memory cap");
            backoff = Duration::from_secs(1);
            std::thread::sleep(backoff);
            continue;
        }
        if started.elapsed() > Duration::from_secs(300) {
            backoff = Duration::from_secs(1);
        }
        log(&format!(
            "indexer exited ({code:?}); restarting in {} s",
            backoff.as_secs()
        ));
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

/// Memory cap and idle exit.
fn housekeeping(state: &State) {
    let cap = governance::memory_cap();
    // Local-mode objectives (NFR-002, NFR-004; BP-27): the daemon's own resource gauges, and an engine
    // over its metrics that writes alerts to its log (`cerag debug slo` shows the state).
    let mut objectives = cerag_telemetry::slo::Engine::new(cerag_telemetry::slo::objectives(
        cerag_telemetry::slo::Scope::Local,
    ));
    let pid = std::process::id();
    let mut last_cpu = (Instant::now(), governance::cpu_time(pid));
    let mut last_eval = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(if state.opts.idle_exit.is_some() {
            1
        } else {
            30
        }));
        let m = &cerag_telemetry::recorder::global().metrics;
        if let Some(rss) = governance::rss_bytes(pid) {
            m.set("process.rss_bytes", &[("process", "daemon")], rss as f64);
        }
        let now_cpu = (Instant::now(), governance::cpu_time(pid));
        let idle = state
            .last_request
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
            > Duration::from_secs(60);
        if let ((t0, Some(c0)), (t1, Some(c1))) = (last_cpu, now_cpu)
            && idle
        {
            let wall = t1.duration_since(t0).as_secs_f64().max(1e-3);
            let pct = 100.0 * c1.saturating_sub(c0).as_secs_f64() / wall;
            m.set("process.idle_cpu_percent", &[("process", "daemon")], pct);
        }
        last_cpu = now_cpu;
        if last_eval.elapsed() >= Duration::from_secs(60) {
            last_eval = Instant::now();
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            for a in objectives.observe(ts, m.snapshot()) {
                log(&format!(
                    "objective {} {} ({:?})",
                    a.objective,
                    if a.firing { "breached" } else { "recovered" },
                    a.severity
                ));
            }
        }
        if governance::rss_bytes(std::process::id()).is_some_and(|rss| rss > cap) {
            log("over the memory cap; dropping caches");
            for e in state.engines.lock().unwrap_or_else(|e| e.into_inner()).values() {
                e.clear_caches();
            }
        }
        if let Some(idle) = state.opts.idle_exit {
            let last = *state.last_request.lock().unwrap_or_else(|e| e.into_inner());
            if last.elapsed() > idle && state.connections.load(Ordering::SeqCst) == 0 {
                log("idle; exiting");
                stop(state);
            }
        }
    }
}

/// Stops the daemon: closes the indexer's channel, removes the socket and exits.
///
/// The socket goes first. Once `stopping` is set, the accept loop may return and end the process at
/// any moment; removing the socket afterwards could then be skipped, leaving a stale socket after a
/// stop that clients already saw succeed.
fn stop(state: &State) -> ! {
    Listener::cleanup(&state.opts.layout);
    state.stopping.store(true, Ordering::SeqCst);
    state.indexer.lock().unwrap_or_else(|e| e.into_inner()).stdin = None;
    std::process::exit(0)
}

fn serve_connection(state: &State, stream: Stream) {
    let n = state.connections.fetch_add(1, Ordering::SeqCst);
    let Ok(mut writer) = stream.try_clone() else {
        state.connections.fetch_sub(1, Ordering::SeqCst);
        return;
    };
    if n >= MAX_CONNECTIONS {
        let _ = write_frame(
            &mut writer,
            &Reply::Error {
                message: "too many connections".into(),
            },
        );
        state.connections.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let mut reader = BufReader::new(stream);
    loop {
        let req: Request = match read_frame(&mut reader) {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(e) => {
                let _ = write_frame(
                    &mut writer,
                    &Reply::Error {
                        message: format!("bad request: {e}"),
                    },
                );
                break;
            }
        };
        *state.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        let shutdown = req == Request::Shutdown;
        let reply = handle(state, req);
        let _ = write_frame(&mut writer, &reply);
        if shutdown {
            let _ = writer.flush();
            stop(state);
        }
    }
    state.connections.fetch_sub(1, Ordering::SeqCst);
}

fn target(repo: &Path, name: Option<String>) -> Result<RepoTarget, String> {
    let mut t = RepoTarget::local(repo).map_err(|e| format!("{}: {e}", repo.display()))?;
    if let Some(n) = name {
        t.name = n;
    }
    Ok(t)
}

impl State {
    fn engine(&self, t: &RepoTarget) -> Result<Arc<Engine>, String> {
        let key = (t.root.clone(), t.name.clone());
        if let Some(e) = self.engines.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Ok(e.clone());
        }
        let layout = &self.opts.layout;
        let index = cerag_catalog::Index::open(layout.index_dir()).map_err(|e| e.to_string())?;
        let ck = layout.cursor_key();
        let key_ = CursorKey::load_or_create(&ck).map_err(|e| format!("{}: {e}", ck.display()))?;
        let engine = Arc::new(Engine::new(index, key_, vec![t.clone()]));
        Ok(self
            .engines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key)
            .or_insert(engine)
            .clone())
    }

    /// Adds a repository to the indexer's watch list (once).
    fn watch(&self, t: &RepoTarget) {
        let w = Watched {
            root: t.root.clone(),
            name: t.name.clone(),
        };
        {
            let mut list = self.watched.lock().unwrap_or_else(|e| e.into_inner());
            if list.contains(&w) {
                return;
            }
            list.push(w.clone());
        }
        // Only Git repositories have overlays.
        if !t.root.join(".git").exists() {
            return;
        }
        if let Some(stdin) = self
            .indexer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stdin
            .as_mut()
        {
            let _ = write_frame(stdin, &w);
        }
    }

    fn status(&self) -> Status {
        let (indexer_pid, _) = {
            let ix = self.indexer.lock().unwrap_or_else(|e| e.into_inner());
            (ix.pid, ())
        };
        Status {
            hello: Hello::current(),
            uptime_secs: self.started.elapsed().as_secs(),
            calls: self.calls.load(Ordering::SeqCst),
            repositories: self.watched.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            rss_bytes: governance::rss_bytes(std::process::id()),
            indexer_pid,
            indexer_rss_bytes: indexer_pid.and_then(governance::rss_bytes),
            indexer_restarts: self.restarts.load(Ordering::SeqCst),
            memory_cap_bytes: governance::memory_cap(),
            governance: self.governance.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            on_battery: governance::on_battery(),
        }
    }
}

fn handle(state: &State, req: Request) -> Reply {
    match req {
        Request::Hello => Reply::Hello(Hello::current()),
        Request::Status => Reply::Status(Box::new(state.status())),
        Request::Shutdown => Reply::Ok,
        Request::DebugBundle { out } => match cerag_telemetry::recorder::global().dump_ring(&out) {
            Ok(_) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("{}: {e}", out.display()),
            },
        },
        Request::Watch { repo, name } => match target(&repo, name) {
            Ok(t) => {
                state.watch(&t);
                Reply::Ok
            }
            Err(message) => Reply::Error { message },
        },
        Request::Call {
            repo,
            name,
            profile,
            tool,
            args,
            family,
            traceparent,
        } => {
            let Some(profile) = Profile::parse(&profile) else {
                return Reply::Error {
                    message: format!("unknown profile `{profile}`"),
                };
            };
            let t = match target(&repo, name) {
                Ok(t) => t,
                Err(message) => return Reply::Error { message },
            };
            let engine = match state.engine(&t) {
                Ok(e) => e,
                Err(message) => return Reply::Error { message },
            };
            state.watch(&t);
            state.calls.fetch_add(1, Ordering::SeqCst);
            let ctx = CallContext {
                family,
                ..Default::default()
            };
            Reply::Call(Api::shared(engine, profile).call(&tool, &args, &ctx, traceparent.as_deref()))
        }
    }
}
