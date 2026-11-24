//! The local sandbox and egress proxy (BP-36; controls C-10, C-12, C-13, C-15).
//!
//! Repository-controlled code (tests, build scripts, language servers, code-mode scripts) runs here
//! with no credentials, no writes outside its workspace and a private temporary directory, and no
//! network except through [`egress::Proxy`], a filtering proxy that runs outside the sandbox
//! (CHG-030, CHG-031, CHG-033).
//!
//! - [`SandboxDriver`] and [`Sandbox`] are the interface BP-37's server sandbox also implements.
//! - [`LocalDriver`] is the local tier: a generated Seatbelt profile on macOS ([`seatbelt`]), and
//!   bubblewrap with a network namespace on Linux ([`bwrap`]). ADR 0019 records why these are our
//!   own drivers rather than Anthropic's sandbox runtime.
//! - Every command starts from an empty environment ([`envbase`], CHG-034), in a workspace whose Git
//!   configuration is sanitised and read-only ([`git`], CHG-036), with resource limits set by the
//!   launcher ([`launch`], CHG-035, SEC-053), package managers hardened ([`packages`], CHG-037,
//!   SEC-085) and canary credentials planted ([`canary`], SEC-036).
//! - What comes out is capped, redacted and labelled untrusted ([`output`], CHG-039).

pub mod agent;
pub mod bwrap;
pub mod canary;
pub mod container;
pub mod egress;
pub mod envbase;
pub mod firecracker;
pub mod git;
pub mod image;
pub mod launch;
mod local;
pub mod mirror;
pub mod output;
pub mod packages;
pub mod seatbelt;

pub use local::{LocalDriver, LocalSandbox, Os};
pub use output::Captured;

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Errors from the sandbox.
#[derive(Debug)]
pub enum Error {
    /// The request is malformed or unsafe (for example a working directory outside the workspace).
    Invalid(String),
    /// This machine cannot provide the sandbox (no `sandbox-exec`, no `bwrap`).
    Unavailable(String),
    /// A file-system or process error.
    Io(String, std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(m) => write!(f, "invalid: {m}"),
            Error::Unavailable(m) => write!(f, "sandbox unavailable: {m}"),
            Error::Io(what, e) => write!(f, "{what}: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// Result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn io<T>(what: impl std::fmt::Display, r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| Error::Io(what.to_string(), e))
}

/// Limits for one command (CHG-035, SEC-053).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// CPU time, seconds (`RLIMIT_CPU`).
    pub cpu_secs: u64,
    /// Resident memory of the command's processes, bytes. On Linux also the address space
    /// (`RLIMIT_AS`); on macOS, which does not enforce address-space limits, only the parent's
    /// watch, which kills the command when its processes' resident memory passes the limit.
    pub memory_bytes: u64,
    /// Processes the command may add (`RLIMIT_NPROC`; on macOS counted per user, see [`launch`]).
    pub processes: u64,
    /// Open files per process (`RLIMIT_NOFILE`).
    pub open_files: u64,
    /// Largest file the command may write, bytes (`RLIMIT_FSIZE`).
    pub file_size_bytes: u64,
    /// Wall-clock time. The parent kills the command's process group when it passes.
    pub wall: Duration,
    /// Output kept per stream, bytes: the head and the tail.
    pub output_bytes: usize,
    /// Output, across both streams, that kills the command.
    pub output_kill_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            cpu_secs: 600,
            memory_bytes: 4 << 30,
            processes: 256,
            open_files: 1024,
            file_size_bytes: 1 << 30,
            wall: Duration::from_secs(900),
            output_bytes: 256 << 10,
            output_kill_bytes: 64 << 20,
        }
    }
}

/// Limits for a whole run: every command a sandbox executes (CHG-035).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunLimits {
    /// Total wall-clock time across commands.
    pub wall: Duration,
    /// Commands.
    pub commands: u32,
    /// Output kept across commands, bytes.
    pub output_bytes: u64,
}

impl Default for RunLimits {
    fn default() -> Self {
        RunLimits {
            wall: Duration::from_secs(3600),
            commands: 200,
            output_bytes: 16 << 20,
        }
    }
}

/// Network for one command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Net {
    /// No network at all (the default).
    #[default]
    Closed,
    /// Only the sandbox's egress proxy, which allows only the domains in [`SandboxSpec::egress`].
    Proxied,
}

/// Egress policy for proxied commands (CHG-033).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Egress {
    /// Domains: `registry.npmjs.org` matches exactly, `*.pythonhosted.org` matches subdomains.
    pub allow: Vec<String>,
    /// Internal mirrors: a name pinned to an address, which may be private. DNS is not consulted.
    pub mirrors: Vec<(String, std::net::SocketAddr)>,
    /// Request bytes a single connection may send upstream (registry upload cap).
    pub upload_cap_bytes: u64,
}

/// What a sandbox is created with.
#[derive(Debug, Clone)]
pub struct SandboxSpec {
    /// The workspace: a Git worktree or clone at the base commit (CHG-030). The only place,
    /// with the sandbox's private temporary directory and home, that commands may write.
    pub workspace: PathBuf,
    /// Extra paths commands may read inside the user's home directory (toolchains, the code-mode
    /// SDK). Everything else in the home directory is unreadable.
    pub read_allow: Vec<PathBuf>,
    /// Unix sockets commands may connect to (the code-mode tool socket, SEC-086).
    pub unix_sockets: Vec<PathBuf>,
    /// Let commands serve and connect on the loopback interface, for test suites that start local
    /// servers. Off by default: on macOS the loopback interface is shared, so this also reaches
    /// services the developer runs on localhost. Linux gives each sandbox its own loopback.
    pub loopback: bool,
    /// Egress policy for [`Net::Proxied`] commands. Without allowed domains no proxy runs.
    pub egress: Egress,
    /// Default limits per command.
    pub limits: Limits,
    /// Limits for the run.
    pub run: RunLimits,
    /// Plant canary credentials in the sandbox's home (SEC-036).
    pub canaries: bool,
    /// Package-manager hardening (SEC-085): minimum release age in days.
    pub min_release_age_days: u32,
    /// Where the sandbox keeps its private directory. A fresh temporary directory by default.
    pub root: Option<PathBuf>,
}

impl SandboxSpec {
    /// A spec with defaults for a workspace.
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        SandboxSpec {
            workspace: workspace.into(),
            read_allow: Vec::new(),
            unix_sockets: Vec::new(),
            loopback: false,
            egress: Egress {
                upload_cap_bytes: 1 << 20,
                ..Egress::default()
            },
            limits: Limits::default(),
            run: RunLimits::default(),
            canaries: true,
            min_release_age_days: 7,
            root: None,
        }
    }
}

/// One command.
#[derive(Debug, Clone, Default)]
pub struct Command {
    /// Program and arguments. A bare program name is looked up on the sandbox's `PATH`.
    pub argv: Vec<String>,
    /// Working directory, relative to the workspace.
    pub cwd: PathBuf,
    /// Variables added to the empty baseline.
    pub env: Vec<(String, String)>,
    /// Network.
    pub net: Net,
    /// Standard input.
    pub stdin: Vec<u8>,
}

impl Command {
    /// A command from its arguments, in the workspace root, with the network closed.
    pub fn new<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Command {
            argv: argv.into_iter().map(Into::into).collect(),
            ..Command::default()
        }
    }

    /// The same command with the network through the proxy.
    pub fn proxied(mut self) -> Self {
        self.net = Net::Proxied;
        self
    }

    /// The same command with a variable added.
    pub fn env(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    /// The same command in a subdirectory of the workspace.
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = dir.into();
        self
    }
}

/// Why the parent stopped a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Killed {
    /// Cancelled by the run controller.
    Cancelled,
    /// Wall-clock limit.
    Wall,
    /// Memory limit (the parent's watch).
    Memory,
    /// Output past [`Limits::output_kill_bytes`].
    Output,
}

/// A canary alert (SEC-036).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Alert {
    /// A honey file was read or changed.
    CanaryTouched {
        /// The honey file, relative to the sandbox home.
        path: String,
    },
    /// The canary token appeared in the command's output.
    CanaryInOutput,
    /// The canary token appeared in an egress request (a host name or a plain-HTTP request).
    CanaryInEgress {
        /// The requested host.
        host: String,
    },
}

/// What a command produced.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExecResult {
    /// Exit code, when it exited.
    pub code: Option<i32>,
    /// Signal, when a signal ended it.
    pub signal: Option<i32>,
    /// Set when the parent stopped it.
    pub killed: Option<Killed>,
    /// Standard output: capped, redacted, labelled.
    pub stdout: Captured,
    /// Standard error: capped, redacted, labelled.
    pub stderr: Captured,
    /// Wall-clock time, milliseconds.
    pub wall_ms: u64,
    /// Canary alerts raised by this command.
    pub alerts: Vec<Alert>,
    /// Egress requests the proxy denied during this command.
    pub egress_denied: u32,
}

impl ExecResult {
    /// Exited with code 0 and was not stopped.
    pub fn ok(&self) -> bool {
        self.code == Some(0) && self.killed.is_none()
    }
}

/// A snapshot of the workspace, from [`Sandbox::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotId(pub String);

/// Creates sandboxes (implementation plan, Section 4: the `cerag-sandbox` interface).
pub trait SandboxDriver: Send + Sync {
    /// Creates a sandbox for a spec.
    fn create(&self, spec: &SandboxSpec) -> Result<Box<dyn Sandbox>>;
}

/// A sandbox.
pub trait Sandbox {
    /// Runs a command under limits.
    fn exec(&mut self, cmd: &Command, limits: &Limits) -> Result<ExecResult>;
    /// Runs with a controller stop predicate. Backends without a cancellable wait refuse it.
    fn exec_controlled(
        &mut self,
        _cmd: &Command,
        _limits: &Limits,
        _cancelled: &dyn Fn() -> bool,
    ) -> Result<ExecResult> {
        Err(Error::Invalid(
            "backend does not support managed execution".into(),
        ))
    }
    /// Copies a host file or directory into the workspace (`to` is relative to the workspace).
    fn copy_in(&mut self, from: &Path, to: &Path) -> Result<()>;
    /// Copies a workspace file or directory (`from`, relative) out to the host. Symbolic links
    /// are copied as links, never followed.
    fn copy_out(&mut self, from: &Path, to: &Path) -> Result<()>;
    /// Copies the environment aside (the workspace without `.git`, and the sandbox's home) and
    /// names the copy.
    fn snapshot(&mut self) -> Result<SnapshotId>;
    /// Puts the environment back as it was at a snapshot, so a failed attempt leaves nothing behind
    /// (ING-090). `.git` is not rolled back.
    fn restore(&mut self, id: &SnapshotId) -> Result<()>;
    /// Stops anything still running and removes the sandbox's private directory.
    fn destroy(self: Box<Self>) -> Result<()>;
}
