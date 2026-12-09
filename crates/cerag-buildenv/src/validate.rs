//! Validation runs (ING-071, CHG-037): a recipe runs in the sandbox against the default branch.
//!
//! Install runs first, with the network open to the recipe's registries through the egress proxy
//! and package-manager scripts off; build and test then run with the network closed. A run
//! succeeds when the tests ran and behaved: at least one test ran, and the command passed or its
//! failures are within the tolerance (a few tests that fail on any machine but CI's). Installation
//! alone is never success.

use crate::tests_output::{self, Counts};
use crate::{Field, Recipe};
use cerag_sandbox::{Command, ExecResult, Killed, Limits, Net, Sandbox};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Outcome of a validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Tests ran and behaved.
    Success,
    /// A step failed, or the tests did not behave.
    Failure,
    /// The recipe cannot be run here (no test command, a missing toolchain, needed services).
    Unavailable,
}

/// One step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// `install`, `build` or `test`.
    pub step: String,
    /// The command.
    pub command: String,
    /// Network: `proxied` or `closed`.
    pub net: String,
    /// Exit code.
    pub code: Option<i32>,
    /// Set when the sandbox stopped it.
    pub killed: Option<String>,
    /// Wall-clock time, milliseconds.
    pub wall_ms: u64,
    /// The end of its output (redacted, untrusted).
    pub tail: String,
    /// Test counts, for the test step.
    pub tests: Option<Counts>,
}

/// A validation (ING-071).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Validation {
    /// The commit validated.
    pub commit: String,
    /// Hash of the toolchain, lockfiles and install command (`snapshot::cache_key`).
    pub cache_key: String,
    /// Hash of the recipe's commands.
    pub recipe_hash: String,
    /// The recipe.
    pub recipe: Recipe,
    /// Outcome.
    pub status: Status,
    /// Why, when not a success.
    pub reason: Option<String>,
    /// Steps run.
    pub steps: Vec<Step>,
    /// Test counts.
    pub tests: Option<Counts>,
    /// Total wall-clock time, milliseconds.
    pub duration_ms: u64,
    /// When, seconds since the Unix epoch.
    pub at: u64,
}

/// How validation runs.
#[derive(Debug, Clone)]
pub struct Options {
    /// The workspace's path on the host (for `PATH` entries).
    pub workspace: PathBuf,
    /// Project directory relative to the sandbox workspace.
    pub cwd: PathBuf,
    /// Host toolchains.
    pub host: crate::host::Host,
    /// Limits for install and build steps.
    pub limits: Limits,
    /// Limits for the test step.
    pub test_limits: Limits,
    /// Share of tests that may fail on the default branch (0.02: 2%).
    pub tolerance: f64,
    /// Whether the install step may use the proxy (the sandbox has an egress allowlist).
    pub network: bool,
}

impl Options {
    /// Defaults for a workspace.
    pub fn new(workspace: impl Into<PathBuf>) -> Options {
        let l = Limits {
            wall: std::time::Duration::from_secs(900),
            output_bytes: 64 << 10,
            ..Limits::default()
        };
        Options {
            workspace: workspace.into(),
            cwd: PathBuf::new(),
            host: crate::host::Host::default(),
            limits: l,
            test_limits: Limits {
                wall: std::time::Duration::from_secs(1800),
                ..l
            },
            tolerance: 0.02,
            network: true,
        }
    }

    /// `PATH` for commands: the recipe's directories, the host's toolchains, the baseline.
    pub fn path(&self, recipe: &Recipe) -> String {
        let mut p: Vec<String> = recipe
            .path
            .iter()
            .map(|d| self.workspace.join(d).display().to_string())
            .collect();
        p.extend(self.host.path.iter().map(|d| d.display().to_string()));
        p.push(cerag_sandbox::envbase::PATH.to_string());
        p.join(":")
    }

    /// A command for a step.
    pub fn command(&self, recipe: &Recipe, script: &str, net: Net) -> Command {
        let mut c = Command::new(["/bin/sh", "-c", script])
            .cwd(&self.cwd)
            .env("PATH", self.path(recipe));
        for (k, v) in &self.host.env {
            c = c.env(k.clone(), v.clone());
        }
        c.net = net;
        c
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Did the tests run and behave?
pub fn behaved(code: Option<i32>, counts: Option<Counts>, tolerance: f64) -> bool {
    match counts {
        Some(c) if c.ran() > 0 => code == Some(0) || f64::from(c.failed) <= tolerance * f64::from(c.ran()),
        _ => false,
    }
}

/// Runs one step and records it.
pub fn step(sb: &mut dyn Sandbox, name: &str, cmd: &Command, limits: &Limits) -> (Step, ExecResult) {
    let r = match sb.exec(cmd, limits) {
        Ok(r) => r,
        Err(e) => {
            let s = Step {
                step: name.into(),
                command: cmd.argv.last().cloned().unwrap_or_default(),
                net: net_name(cmd.net),
                code: None,
                killed: None,
                wall_ms: 0,
                tail: e.to_string(),
                tests: None,
            };
            let empty = cerag_sandbox::Captured {
                text: String::new(),
                bytes: 0,
                omitted: 0,
                trust: cerag_core::trust::TrustClass::External,
            };
            return (
                s,
                ExecResult {
                    code: None,
                    signal: None,
                    killed: None,
                    stdout: empty.clone(),
                    stderr: empty,
                    wall_ms: 0,
                    alerts: Vec::new(),
                    egress_denied: 0,
                },
            );
        }
    };
    let all = format!("{}\n{}", r.stdout.text, r.stderr.text);
    let tests = if name == "test" {
        tests_output::counts(&all)
    } else {
        None
    };
    let tail: String = {
        let chars: Vec<char> = all.trim_end().chars().collect();
        chars[chars.len().saturating_sub(2000)..].iter().collect()
    };
    let s = Step {
        step: name.into(),
        command: cmd.argv.last().cloned().unwrap_or_default(),
        net: net_name(cmd.net),
        code: r.code,
        killed: r.killed.map(|k| match k {
            Killed::Cancelled => "cancelled".to_string(),
            Killed::Wall => "wall".to_string(),
            Killed::Memory => "memory".to_string(),
            Killed::Output => "output".to_string(),
        }),
        wall_ms: r.wall_ms,
        tail,
        tests,
    };
    (s, r)
}

fn net_name(n: Net) -> String {
    if n == Net::Proxied {
        "proxied".into()
    } else {
        "closed".into()
    }
}

/// Validates a recipe in a sandbox whose workspace holds `commit`.
pub fn validate(
    sb: &mut dyn Sandbox,
    recipe: &Recipe,
    commit: &str,
    cache_key: &str,
    opts: &Options,
) -> Validation {
    let mut v = Validation {
        commit: commit.into(),
        cache_key: cache_key.into(),
        recipe_hash: recipe.hash(),
        recipe: recipe.clone(),
        status: Status::Failure,
        reason: None,
        steps: Vec::new(),
        tests: None,
        duration_ms: 0,
        at: now(),
    };
    let unavailable = |v: &mut Validation, why: String| {
        v.status = Status::Unavailable;
        v.reason = Some(why);
    };
    let Some(test) = recipe.get(Field::Test) else {
        unavailable(&mut v, "no test command".into());
        return v;
    };
    if !recipe.services.is_empty() {
        unavailable(
            &mut v,
            format!(
                "the tests need services ({}), which do not run locally",
                recipe.services.join(", ")
            ),
        );
        return v;
    }
    let missing: Vec<String> = crate::host::mismatches(recipe, &opts.host)
        .into_iter()
        .filter(|m| m.ends_with("not installed here"))
        .collect();
    if !missing.is_empty() {
        unavailable(&mut v, missing.join("; "));
        return v;
    }
    let install_net = if opts.network && !recipe.registries.is_empty() {
        Net::Proxied
    } else {
        Net::Closed
    };
    for (name, field, net) in [
        ("install", Field::Install, install_net),
        ("build", Field::Build, Net::Closed),
    ] {
        if let Some(c) = recipe.get(field) {
            let (s, r) = step(sb, name, &opts.command(recipe, c, net), &opts.limits);
            v.duration_ms += s.wall_ms;
            let failed = !r.ok();
            v.steps.push(s);
            if failed {
                v.reason = Some(format!("{name} failed"));
                return v;
            }
        }
    }
    let (s, _) = step(
        sb,
        "test",
        &opts.command(recipe, test, Net::Closed),
        &opts.test_limits,
    );
    v.duration_ms += s.wall_ms;
    v.tests = s.tests;
    let ok = behaved(s.code, s.tests, opts.tolerance);
    if ok {
        v.status = Status::Success;
    } else {
        v.reason = Some(match s.tests {
            None => "no test results in the output".into(),
            Some(c) if c.ran() == 0 => "no tests ran".into(),
            Some(c) => format!("{} of {} tests failed", c.failed, c.ran()),
        });
    }
    v.steps.push(s);
    v
}

/// The commit a workspace holds.
pub fn head(ws: &Path) -> Option<String> {
    let o = cerag_git::git_command(Some(ws))
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_core::trust::TrustClass;
    use cerag_sandbox::{SnapshotId, output::Captured};

    #[derive(Default)]
    struct RecordingSandbox(Vec<Net>);

    impl Sandbox for RecordingSandbox {
        fn exec(&mut self, cmd: &Command, _: &Limits) -> cerag_sandbox::Result<ExecResult> {
            self.0.push(cmd.net);
            let capture = |text: &str| Captured {
                text: text.into(),
                bytes: text.len() as u64,
                omitted: 0,
                trust: TrustClass::External,
            };
            Ok(ExecResult {
                code: Some(0),
                signal: None,
                killed: None,
                stdout: capture("Ran 1 test in 0.01s\n\nOK\n"),
                stderr: capture(""),
                wall_ms: 0,
                alerts: vec![],
                egress_denied: 0,
            })
        }

        fn copy_in(&mut self, _: &Path, _: &Path) -> cerag_sandbox::Result<()> {
            unreachable!()
        }
        fn copy_out(&mut self, _: &Path, _: &Path) -> cerag_sandbox::Result<()> {
            unreachable!()
        }
        fn snapshot(&mut self) -> cerag_sandbox::Result<SnapshotId> {
            unreachable!()
        }
        fn restore(&mut self, _: &SnapshotId) -> cerag_sandbox::Result<()> {
            unreachable!()
        }
        fn destroy(self: Box<Self>) -> cerag_sandbox::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn validation_only_proxies_install_with_configured_registries() {
        use crate::recipe::Source;

        let mut recipe = Recipe::default();
        for field in [Field::Install, Field::Build, Field::Test] {
            recipe.set(field, "fixture", Source::Config);
        }
        let workspace = tempfile::tempdir().unwrap();
        let mut opts = Options::new(workspace.path());
        for (network, registries, expected) in [
            (true, vec!["registry.npmjs.org".into()], Net::Proxied),
            (true, vec![], Net::Closed),
            (false, vec!["registry.npmjs.org".into()], Net::Closed),
        ] {
            opts.network = network;
            recipe.registries = registries;
            let mut sandbox = RecordingSandbox::default();
            let run = validate(&mut sandbox, &recipe, "fixture", "key", &opts);
            assert_eq!(run.status, Status::Success, "{run:?}");
            assert_eq!(sandbox.0, [expected, Net::Closed, Net::Closed]);
        }
    }

    #[test]
    fn behaving_needs_tests_that_ran_and_few_failures() {
        let c = |p, f| {
            Some(Counts {
                passed: p,
                failed: f,
                skipped: 0,
            })
        };
        assert!(behaved(Some(0), c(10, 0), 0.02));
        assert!(behaved(Some(1), c(200, 3), 0.02));
        assert!(!behaved(Some(1), c(20, 3), 0.02));
        assert!(
            !behaved(Some(0), None, 0.02),
            "a passing command with no tests is not success"
        );
        assert!(!behaved(Some(0), c(0, 0), 0.02));
    }
}
