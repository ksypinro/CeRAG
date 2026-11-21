//! Package-manager hardening and two-phase installation (CHG-037, SEC-085, VER-105).
//!
//! Each ecosystem gets its manager's native settings, written into the sandbox's own home:
//!
//! | Manager | Install scripts | Minimum release age | Builds from source |
//! |---|---|---|---|
//! | npm | `ignore-scripts=true` | `before=` (a date) | — |
//! | pnpm | `ignore-scripts=true` | `minimum-release-age=` (minutes, in pnpm's own `rc`) | — |
//! | Yarn (Berry) | `enableScripts: false` | `npmMinimalAgeGate:` (minutes) | — |
//! | Bun | `[install] ignoreScripts` | `minimumReleaseAge` (seconds) | — |
//! | pip | — | `uploaded-prior-to` (a date) | `only-binary = :all:` |
//! | uv | — | `exclude-newer` (a date) | `no-build = true` |
//! | Cargo | build scripts run in phase two | lockfile only (`--locked`) | — |
//! | Go | — | module proxy and checksum database | — |
//!
//! Installation runs in two phases: **fetch** with the network open to the ecosystem's registries
//! only, through the proxy, with scripts off; then **build** with the network closed. Install
//! scripts a project needs run in the build phase, with the network closed.

use crate::{Command, ExecResult, Limits, Sandbox};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// An ecosystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ecosystem {
    /// npm.
    Npm,
    /// pnpm.
    Pnpm,
    /// Yarn (Berry).
    Yarn,
    /// Bun.
    Bun,
    /// pip.
    Pip,
    /// uv.
    Uv,
    /// Cargo.
    Cargo,
    /// Go modules.
    Go,
}

impl Ecosystem {
    /// Every ecosystem.
    pub const ALL: [Ecosystem; 8] = [
        Self::Npm,
        Self::Pnpm,
        Self::Yarn,
        Self::Bun,
        Self::Pip,
        Self::Uv,
        Self::Cargo,
        Self::Go,
    ];

    /// The registries the fetch phase may reach.
    pub fn registries(self) -> &'static [&'static str] {
        match self {
            Self::Npm | Self::Pnpm | Self::Yarn | Self::Bun => {
                &["registry.npmjs.org", "registry.yarnpkg.com"]
            }
            Self::Pip | Self::Uv => &["pypi.org", "files.pythonhosted.org"],
            Self::Cargo => &["index.crates.io", "static.crates.io"],
            Self::Go => &["proxy.golang.org", "sum.golang.org", "storage.googleapis.com"],
        }
    }

    /// Detects ecosystems from the lockfiles in a workspace.
    pub fn detect(workspace: &Path) -> Vec<Ecosystem> {
        let has = |f: &str| workspace.join(f).exists();
        let mut v = Vec::new();
        if has("pnpm-lock.yaml") {
            v.push(Self::Pnpm);
        } else if has("yarn.lock") && has(".yarnrc.yml") {
            v.push(Self::Yarn);
        } else if has("bun.lock") || has("bun.lockb") {
            v.push(Self::Bun);
        } else if has("package-lock.json") {
            v.push(Self::Npm);
        }
        if has("uv.lock") {
            v.push(Self::Uv);
        } else if has("requirements.txt") {
            v.push(Self::Pip);
        }
        if has("Cargo.lock") {
            v.push(Self::Cargo);
        }
        if has("go.sum") {
            v.push(Self::Go);
        }
        v
    }
}

/// `YYYY-MM-DD` for days since the Unix epoch.
fn civil(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The cut-off date for a minimum release age, at midnight UTC.
pub fn cutoff(now: SystemTime, min_age_days: u32) -> String {
    let days = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    civil(days - i64::from(min_age_days))
}

/// Writes every ecosystem's configuration into `home`. Returns the files written.
pub fn write_configs(home: &Path, min_age_days: u32, now: SystemTime) -> std::io::Result<Vec<PathBuf>> {
    let date = cutoff(now, min_age_days);
    let minutes = u64::from(min_age_days) * 24 * 60;
    let files: Vec<(&str, String)> = vec![
        (
            ".npmrc",
            format!(
                "# CERAG sandbox (SEC-085)\nignore-scripts=true\nbefore={date}T00:00:00.000Z\naudit=false\nfund=false\nupdate-notifier=false\n"
            ),
        ),
        (
            ".config/pnpm/rc",
            format!("ignore-scripts=true\nminimum-release-age={minutes}\n"),
        ),
        (
            ".yarnrc.yml",
            format!("enableScripts: false\nnpmMinimalAgeGate: {minutes}\nenableTelemetry: false\n"),
        ),
        (
            ".bunfig.toml",
            format!(
                "[install]\nignoreScripts = true\nminimumReleaseAge = {}\n",
                minutes * 60
            ),
        ),
        (
            ".config/pip/pip.conf",
            format!(
                "[global]\nonly-binary = :all:\nuploaded-prior-to = {date}T00:00:00Z\ndisable-pip-version-check = true\n"
            ),
        ),
        (
            ".config/uv/uv.toml",
            format!("exclude-newer = \"{date}T00:00:00Z\"\nno-build = true\n"),
        ),
        // Not `[term] quiet`: it makes `cargo test` print dots instead of one line per test, and
        // verification reads per-test results (BP-38).
        (
            ".cargo/config.toml",
            "[net]\ngit-fetch-with-cli = false\n".to_string(),
        ),
    ];
    let mut out = Vec::new();
    for (rel, text) in files {
        let p = home.join(rel);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&p, text)?;
        out.push(p);
    }
    Ok(out)
}

/// Variables that carry the same settings, for managers that read them first.
pub fn env(home: &Path, min_age_days: u32, now: SystemTime) -> Vec<(String, String)> {
    let date = cutoff(now, min_age_days);
    let h = home.display();
    vec![
        ("npm_config_ignore_scripts".into(), "true".into()),
        ("npm_config_userconfig".into(), format!("{h}/.npmrc")),
        ("PIP_CONFIG_FILE".into(), format!("{h}/.config/pip/pip.conf")),
        ("PIP_ONLY_BINARY".into(), ":all:".into()),
        ("UV_EXCLUDE_NEWER".into(), format!("{date}T00:00:00Z")),
        ("UV_NO_BUILD".into(), "1".into()),
        ("CARGO_HOME".into(), format!("{h}/.cargo")),
        ("GOPATH".into(), format!("{h}/go")),
        ("GOFLAGS".into(), "-mod=readonly".into()),
        ("GOTOOLCHAIN".into(), "local".into()),
        ("YARN_ENABLE_SCRIPTS".into(), "false".into()),
    ]
}

/// A two-phase installation plan.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Ecosystem.
    pub ecosystem: Ecosystem,
    /// Phase one, network through the proxy to [`Ecosystem::registries`], scripts off.
    pub fetch: Vec<Command>,
    /// Phase two, network closed.
    pub build: Vec<Command>,
}

impl Plan {
    /// The standard plan for an ecosystem. `scripts` runs the project's install scripts in phase
    /// two (with the network closed) where the manager can do that separately.
    pub fn standard(eco: Ecosystem, scripts: bool) -> Plan {
        let c = |a: &[&str]| Command::new(a.iter().copied());
        let (fetch, mut build) = match eco {
            Ecosystem::Npm => (vec![c(&["npm", "ci", "--ignore-scripts", "--no-audit"])], vec![]),
            Ecosystem::Pnpm => (
                vec![c(&["pnpm", "install", "--frozen-lockfile", "--ignore-scripts"])],
                vec![],
            ),
            Ecosystem::Yarn => (
                vec![c(&["yarn", "install", "--immutable", "--mode=skip-build"])],
                vec![],
            ),
            Ecosystem::Bun => (
                vec![c(&["bun", "install", "--frozen-lockfile", "--ignore-scripts"])],
                vec![],
            ),
            Ecosystem::Pip => (
                vec![c(&[
                    "python3",
                    "-m",
                    "pip",
                    "download",
                    "-r",
                    "requirements.txt",
                    "-d",
                    ".cerag-wheels",
                    "--only-binary=:all:",
                ])],
                vec![c(&[
                    "python3",
                    "-m",
                    "pip",
                    "install",
                    "--no-index",
                    "--find-links",
                    ".cerag-wheels",
                    "-r",
                    "requirements.txt",
                    "--target",
                    ".cerag-site",
                ])],
            ),
            Ecosystem::Uv => (
                vec![c(&[
                    "uv",
                    "sync",
                    "--frozen",
                    "--no-build",
                    "--no-install-project",
                ])],
                vec![],
            ),
            Ecosystem::Cargo => (
                vec![c(&["cargo", "fetch", "--locked"])],
                vec![c(&["cargo", "build", "--offline", "--locked"])],
            ),
            Ecosystem::Go => (
                vec![c(&["go", "mod", "download"])],
                vec![
                    c(&["go", "build", "./..."])
                        .env("GOPROXY", "off")
                        .env("GOFLAGS", "-mod=mod"),
                ],
            ),
        };
        if scripts {
            match eco {
                Ecosystem::Npm => build.insert(0, c(&["npm", "rebuild", "--ignore-scripts=false"])),
                Ecosystem::Pnpm => build.insert(0, c(&["pnpm", "rebuild"])),
                Ecosystem::Yarn => build.insert(0, c(&["yarn", "rebuild"])),
                _ => {}
            }
        }
        Plan {
            ecosystem: eco,
            fetch: fetch.into_iter().map(Command::proxied).collect(),
            build,
        }
    }
}

/// What a two-phase installation did.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Phase one results.
    pub fetch: Vec<ExecResult>,
    /// Phase two results.
    pub build: Vec<ExecResult>,
}

impl Outcome {
    /// Every command succeeded.
    pub fn ok(&self) -> bool {
        self.fetch.iter().chain(&self.build).all(ExecResult::ok)
    }
}

/// Runs a plan, stopping at the first failure. Phase two commands always run with the network
/// closed, whatever they ask for. The sandbox's egress allowlist must include the registries.
pub fn run(sb: &mut dyn Sandbox, plan: &Plan, limits: &Limits) -> crate::Result<Outcome> {
    let mut out = Outcome {
        fetch: Vec::new(),
        build: Vec::new(),
    };
    for cmd in &plan.fetch {
        let r = sb.exec(cmd, limits)?;
        let ok = r.ok();
        out.fetch.push(r);
        if !ok {
            return Ok(out);
        }
    }
    for cmd in &plan.build {
        let mut closed = cmd.clone();
        closed.net = crate::Net::Closed;
        let r = sb.exec(&closed, limits)?;
        let ok = r.ok();
        out.build.push(r);
        if !ok {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cutoff_dates_are_civil_dates() {
        assert_eq!(civil(0), "1970-01-01");
        assert_eq!(civil(19_782), "2024-02-29");
        let now = UNIX_EPOCH + Duration::from_secs(1_795_132_800); // 2026-11-20
        assert_eq!(cutoff(now, 7), "2026-11-13");
    }

    #[test]
    fn configs_turn_scripts_off_and_set_an_age_for_every_manager() {
        let home = tempfile::tempdir().unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(1_795_132_800);
        let files = write_configs(home.path(), 7, now).unwrap();
        assert_eq!(files.len(), 7);
        let read = |p: &str| std::fs::read_to_string(home.path().join(p)).unwrap();
        assert!(
            read(".npmrc").contains("ignore-scripts=true") && read(".npmrc").contains("before=2026-11-13")
        );
        assert!(read(".config/pnpm/rc").contains("minimum-release-age=10080"));
        assert!(
            !read(".npmrc").contains("minimum-release-age"),
            "npm warns about keys it does not know"
        );
        assert!(read(".yarnrc.yml").contains("enableScripts: false"));
        assert!(read(".bunfig.toml").contains("minimumReleaseAge = 604800"));
        assert!(read(".config/pip/pip.conf").contains("only-binary = :all:"));
        assert!(read(".config/uv/uv.toml").contains("exclude-newer = \"2026-11-13T00:00:00Z\""));
    }

    #[test]
    fn fetch_is_proxied_and_build_is_closed() {
        for eco in Ecosystem::ALL {
            let p = Plan::standard(eco, true);
            assert!(p.fetch.iter().all(|c| c.net == crate::Net::Proxied), "{eco:?}");
            assert!(p.build.iter().all(|c| c.net == crate::Net::Closed), "{eco:?}");
            assert!(!eco.registries().is_empty());
        }
        let npm = Plan::standard(Ecosystem::Npm, true);
        assert_eq!(npm.build[0].argv[..2], ["npm", "rebuild"]);
    }
}
