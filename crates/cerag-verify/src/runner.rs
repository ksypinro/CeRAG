//! Running a command in a tree. [`SandboxRunner`] gives every command a new sandbox with the
//! network closed and fixed seeds (VER-024); [`HostRunner`] runs commands directly and is for the
//! crate's own tests with trusted fixtures only.

use cerag_sandbox::{Command, Limits, SandboxDriver, SandboxSpec};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A command's result.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// Exit code.
    pub code: Option<i32>,
    /// Standard output then standard error (redacted when sandboxed).
    pub text: String,
    /// Wall-clock time, milliseconds.
    pub wall_ms: u64,
    /// Stopped by a limit.
    pub killed: bool,
}

/// Variables that fix seeds and keep runs from writing caches into the tree.
pub const SEEDS: &[(&str, &str)] = &[
    ("PYTHONHASHSEED", "0"),
    ("PYTHONDONTWRITEBYTECODE", "1"),
    ("RUST_TEST_THREADS", "1"),
    ("TZ", "UTC"),
    ("LC_ALL", "C.UTF-8"),
    ("NODE_OPTIONS", "--no-warnings"),
];

/// Runs commands.
pub trait Runner {
    /// Checks whether continuing the verification is still permitted.
    fn check_active(&self) -> Result<(), String> {
        Ok(())
    }

    /// Runs a shell command in a tree, with the network closed.
    fn run(&mut self, tree: &Path, script: &str) -> Result<Output, String>;
    /// What runs commands, for the report.
    fn describe(&self) -> String;
}

/// Runs nothing: every command is refused, so the gates that execute report "not verified" and
/// only the static gates decide (BP-41's replay of history).
#[derive(Debug, Default)]
pub struct StaticRunner;

impl Runner for StaticRunner {
    fn run(&mut self, _: &Path, _: &str) -> Result<Output, String> {
        Err("static verification: commands are not run".into())
    }

    fn describe(&self) -> String {
        "static (no commands run)".into()
    }
}

/// A new sandbox per command.
pub struct SandboxRunner {
    driver: Box<dyn SandboxDriver>,
    /// Limits per command.
    pub limits: Limits,
    /// Paths the sandbox may read (toolchains).
    pub read_allow: Vec<PathBuf>,
    /// Extra variables (toolchains).
    pub env: Vec<(String, String)>,
    /// `PATH`.
    pub path: String,
    name: String,
}

impl SandboxRunner {
    /// A runner over a driver.
    pub fn new(
        driver: Box<dyn SandboxDriver>,
        name: &str,
        host: &cerag_buildenv::host::Host,
    ) -> SandboxRunner {
        let mut path: Vec<String> = host.path.iter().map(|p| p.display().to_string()).collect();
        path.push(cerag_sandbox::envbase::PATH.into());
        SandboxRunner {
            driver,
            limits: Limits {
                wall: Duration::from_secs(600),
                output_bytes: 256 << 10,
                ..Limits::default()
            },
            read_allow: host.read_allow.clone(),
            env: host.env.clone(),
            path: path.join(":"),
            name: name.into(),
        }
    }
}

impl SandboxRunner {
    /// Runs with a tighter deadline and an opt-in cancellation predicate.
    pub fn run_controlled(
        &mut self,
        tree: &Path,
        script: &str,
        wall: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Output, String> {
        let limits = Limits {
            wall: self.limits.wall.min(wall),
            ..self.limits
        };
        self.execute(tree, script, |sb, cmd| {
            sb.exec_controlled(cmd, &limits, cancelled)
        })
    }

    fn execute(
        &self,
        tree: &Path,
        script: &str,
        exec: impl FnOnce(
            &mut dyn cerag_sandbox::Sandbox,
            &Command,
        ) -> cerag_sandbox::Result<cerag_sandbox::ExecResult>,
    ) -> Result<Output, String> {
        let mut spec = SandboxSpec::new(tree);
        spec.read_allow = self.read_allow.clone();
        spec.canaries = false;
        let mut sb = self.driver.create(&spec).map_err(|e| e.to_string())?;
        let mut c = Command::new(["/bin/sh", "-c", script]).env("PATH", self.path.clone());
        for (k, v) in self
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .chain(SEEDS.iter().copied())
        {
            c = c.env(k, v);
        }
        let r = exec(&mut *sb, &c).map_err(|e| e.to_string())?;
        Ok(Output {
            code: r.code,
            text: format!("{}\n{}", r.stdout.text, r.stderr.text),
            wall_ms: r.wall_ms,
            killed: r.killed.is_some(),
        })
    }
}

impl Runner for SandboxRunner {
    fn run(&mut self, tree: &Path, script: &str) -> Result<Output, String> {
        self.execute(tree, script, |sb, cmd| sb.exec(cmd, &self.limits))
    }
    fn describe(&self) -> String {
        format!("{} sandbox, network closed, a new sandbox per command", self.name)
    }
}

/// Runs commands directly on the host. Not isolated: for tests over trusted fixtures only.
#[derive(Debug, Default)]
pub struct HostRunner;

impl Runner for HostRunner {
    fn run(&mut self, tree: &Path, script: &str) -> Result<Output, String> {
        let t = std::time::Instant::now();
        let o = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .current_dir(tree)
            .envs(SEEDS.iter().copied())
            .output()
            .map_err(|e| e.to_string())?;
        Ok(Output {
            code: o.status.code(),
            text: format!(
                "{}\n{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
            wall_ms: t.elapsed().as_millis() as u64,
            killed: false,
        })
    }

    fn describe(&self) -> String {
        "host (unsandboxed; tests only)".into()
    }
}
