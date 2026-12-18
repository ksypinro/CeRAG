//! The daemon's client: what `cerag mcp` and the read commands use to reach the shared daemon.

use crate::paths::Layout;
use crate::protocol::{Hello, Reply, Request, read_frame, write_frame};
use crate::transport::Stream;
use cerag_api::{Operations, Response, internal_error};
use cerag_tools::{CallContext, Profile, tools};
use serde_json::Value;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long to wait for a daemon to start or stop.
pub const START_TIMEOUT: Duration = Duration::from_secs(10);

/// A connection to the daemon.
#[derive(Debug)]
pub struct Client {
    reader: BufReader<Stream>,
    writer: Stream,
}

impl Client {
    /// Connects to the daemon of `layout`.
    pub fn connect(layout: &Layout) -> std::io::Result<Self> {
        let s = crate::transport::connect(layout)?;
        s.set_read_timeout(Some(Duration::from_secs(300)))?;
        Ok(Self {
            writer: s.try_clone()?,
            reader: BufReader::new(s),
        })
    }

    /// Sends a request and reads its reply.
    pub fn request(&mut self, req: &Request) -> std::io::Result<Reply> {
        write_frame(&mut self.writer, req)?;
        read_frame(&mut self.reader)?.ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the daemon closed the connection",
            )
        })
    }

    /// The daemon's version information.
    pub fn hello(&mut self) -> std::io::Result<Hello> {
        match self.request(&Request::Hello)? {
            Reply::Hello(h) => Ok(h),
            other => Err(std::io::Error::other(format!("unexpected reply {other:?}"))),
        }
    }
}

/// A connection to a running daemon of this exact build, if there is one.
pub fn running(layout: &Layout) -> Option<Client> {
    let mut c = Client::connect(layout).ok()?;
    let h = c.hello().ok()?;
    h.compatible().then_some(c)
}

/// Asks the daemon to stop and waits until it has. Returns whether one was running.
pub fn stop(layout: &Layout) -> Result<bool, String> {
    let Ok(mut c) = Client::connect(layout) else {
        return Ok(false);
    };
    let _ = c.request(&Request::Shutdown);
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        if Client::connect(layout).is_err() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("the daemon did not stop".into())
}

/// Connects to the daemon, starting it if none runs, and replacing one from a different build.
/// `program` is the `cerag` executable to start (`program daemon run`).
pub fn ensure(layout: &Layout, program: &Path) -> Result<Client, String> {
    if let Ok(mut c) = Client::connect(layout) {
        match c.hello() {
            Ok(h) if h.compatible() => return Ok(c),
            Ok(h) => {
                eprintln!(
                    "cerag: replacing daemon {} (tools {}) with {}",
                    h.version,
                    h.tools_version,
                    env!("CARGO_PKG_VERSION")
                );
                stop(layout)?;
            }
            Err(_) => {
                stop(layout)?;
            }
        }
    }
    start(layout, program)?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(c) = running(layout) {
            return Ok(c);
        }
        if Instant::now() > deadline {
            return Err(format!(
                "the daemon did not start within {} s; see {}",
                START_TIMEOUT.as_secs(),
                layout.log_file().display()
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Starts `program daemon run` detached: its own process group, output to the daemon log.
pub fn start(layout: &Layout, program: &Path) -> Result<(), String> {
    let log = layout.log_file();
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let out = std::fs::File::options()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|e| format!("{}: {e}", log.display()))?;
    let mut cmd = Command::new(program);
    cmd.args(["daemon", "run"])
        .env("CERAG_HOME", &layout.home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(out);
    detach(&mut cmd);
    cmd.spawn().map_err(|e| format!("{}: {e}", program.display()))?;
    Ok(())
}

/// Detaches the daemon from the client: its own process group on Unix, so the client's terminal
/// signals do not reach it; on Windows a new process group with no console window.
fn detach(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = cmd;
}

/// [`Operations`] served by the daemon: the thin client behind `cerag mcp` (BP-12).
#[derive(Debug, Clone)]
pub struct RemoteApi {
    /// Files under the CERAG home.
    pub layout: Layout,
    /// Working-tree root.
    pub repo: PathBuf,
    /// Catalogue name, if not `local:<root>`.
    pub name: Option<String>,
    /// Profile served.
    pub profile: Profile,
    /// The program that restarts the daemon if it went away; `None` never restarts it.
    pub program: Option<PathBuf>,
}

impl RemoteApi {
    fn request(&self, req: &Request) -> Result<Reply, String> {
        let first = Client::connect(self.layout_ref()).and_then(|mut c| c.request(req));
        match (first, &self.program) {
            (Ok(r), _) => Ok(r),
            (Err(e), None) => Err(format!("the daemon is unavailable: {e}")),
            (Err(_), Some(p)) => ensure(&self.layout, p)?
                .request(req)
                .map_err(|e| format!("the daemon is unavailable: {e}")),
        }
    }

    fn layout_ref(&self) -> &Layout {
        &self.layout
    }

    /// Asks the daemon to keep this repository's overlay current.
    pub fn watch(&self) -> Result<(), String> {
        match self.request(&Request::Watch {
            repo: self.repo.clone(),
            name: self.name.clone(),
        })? {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(message),
            other => Err(format!("unexpected reply {other:?}")),
        }
    }
}

impl Operations for RemoteApi {
    fn definitions(&self) -> Vec<tools::ToolDef> {
        // The daemon is the same build (checked by `hello`), so its definitions are these.
        tools::definitions(self.profile)
    }

    fn call(&self, name: &str, args: &Value, ctx: &CallContext, traceparent: Option<&str>) -> Response {
        let req = Request::Call {
            repo: self.repo.clone(),
            name: self.name.clone(),
            profile: self.profile.name().into(),
            tool: name.into(),
            args: args.clone(),
            family: ctx.family,
            traceparent: traceparent.map(str::to_string),
        };
        match self.request(&req) {
            Ok(Reply::Call(r)) => r,
            Ok(Reply::Error { message }) => internal_error(&message),
            Ok(other) => internal_error(&format!("unexpected reply {other:?}")),
            Err(e) => internal_error(&e),
        }
    }
}
