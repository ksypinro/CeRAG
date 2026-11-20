//! A build recipe (ING-070) and its named actions (CHG-041).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Where a recipe field came from, in detection order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The repository's `.cerag.yaml`.
    Config,
    /// A CI workflow definition.
    Ci,
    /// A development-container definition.
    Devcontainer,
    /// A tool-version file (`.tool-versions`, `.python-version`, `rust-toolchain.toml`, …).
    ToolVersions,
    /// The ecosystem's conventions (lockfiles and manifests).
    Convention,
    /// Derived by synthesis (ING-090).
    Synthesised,
}

/// A command field of a recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// Installs dependencies (runs with the network open to the registries).
    Install,
    /// Builds.
    Build,
    /// Runs the test suite.
    Test,
    /// Runs selected tests; `{files}` is replaced.
    TestTargeted,
    /// Runs linters.
    Lint,
    /// Checks formatting; `{files}` is replaced.
    FormatCheck,
    /// Runs the type checker.
    Typecheck,
}

impl Field {
    /// Every field.
    pub const ALL: [Field; 7] = [
        Self::Install,
        Self::Build,
        Self::Test,
        Self::TestTargeted,
        Self::Lint,
        Self::FormatCheck,
        Self::Typecheck,
    ];

    /// The action name (CHG-041) and configuration key.
    pub fn name(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Build => "build",
            Self::Test => "test",
            Self::TestTargeted => "test_targeted",
            Self::Lint => "lint",
            Self::FormatCheck => "format_check",
            Self::Typecheck => "typecheck",
        }
    }

    /// The field for an action name.
    pub fn from_name(name: &str) -> Option<Field> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// How to build and test a repository.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recipe {
    /// Toolchains and the versions the repository accepts (`python` → `["3.12", "3.13"]`).
    pub toolchain: BTreeMap<String, Vec<String>>,
    /// Package manager (`pip`, `uv`, `npm`, `pnpm`, `cargo`, …).
    pub package_manager: Option<String>,
    /// Commands, by field.
    pub commands: BTreeMap<Field, String>,
    /// Services the tests need (from CI service containers). None can run locally.
    pub services: Vec<String>,
    /// Registries the install step may reach.
    pub registries: Vec<String>,
    /// Directories, relative to the workspace, put first on `PATH` (`.venv/bin`).
    pub path: Vec<String>,
    /// The development-container definition, when there is one.
    pub environment: Option<String>,
    /// Where each field came from.
    pub sources: BTreeMap<String, Source>,
}

/// Quotes a word for `/bin/sh`.
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+=:,@".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

impl Recipe {
    /// A command.
    pub fn get(&self, f: Field) -> Option<&str> {
        self.commands.get(&f).map(String::as_str)
    }

    /// Sets a command and its source.
    pub fn set(&mut self, f: Field, cmd: impl Into<String>, src: Source) {
        self.commands.insert(f, cmd.into());
        self.sources.insert(f.name().to_string(), src);
    }

    /// A named action (CHG-041) as a shell command, with `{files}` replaced by the quoted files.
    /// `None` when the recipe has no such action, or it needs files and none were given.
    pub fn action(&self, name: &str, files: &[&str]) -> Option<String> {
        let cmd = self.get(Field::from_name(name)?)?;
        if cmd.contains("{files}") {
            if files.is_empty() {
                return None;
            }
            let q: Vec<String> = files.iter().map(|f| shell_quote(f)).collect();
            return Some(cmd.replace("{files}", &q.join(" ")));
        }
        Some(cmd.to_string())
    }

    /// Fills fields this recipe lacks from another, recording `src`. Toolchains and registries
    /// are merged the same way.
    pub fn fill_from(&mut self, other: &Recipe, src: Source) {
        for (f, c) in &other.commands {
            if !self.commands.contains_key(f) {
                self.set(*f, c.clone(), src);
            }
        }
        for (k, v) in &other.toolchain {
            if !self.toolchain.contains_key(k) && !v.is_empty() {
                self.toolchain.insert(k.clone(), v.clone());
                self.sources.insert(format!("toolchain.{k}"), src);
            }
        }
        if self.package_manager.is_none() && other.package_manager.is_some() {
            self.package_manager = other.package_manager.clone();
            self.sources.insert("package_manager".into(), src);
        }
        if self.registries.is_empty() && !other.registries.is_empty() {
            self.registries = other.registries.clone();
            self.sources.insert("registries".into(), src);
        }
        for s in &other.services {
            if !self.services.contains(s) {
                self.services.push(s.clone());
            }
        }
        for p in &other.path {
            if !self.path.contains(p) {
                self.path.push(p.clone());
            }
        }
        if self.environment.is_none() {
            self.environment = other.environment.clone();
        }
    }

    /// A stable hash of what the recipe runs.
    pub fn hash(&self) -> String {
        let mut h = blake3::Hasher::new();
        for (f, c) in &self.commands {
            h.update(f.name().as_bytes());
            h.update(b"\0");
            h.update(c.as_bytes());
            h.update(b"\0");
        }
        for p in &self.path {
            h.update(p.as_bytes());
            h.update(b"\0");
        }
        h.finalize().to_hex()[..16].to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_substitute_quoted_files() {
        let mut r = Recipe::default();
        r.set(Field::TestTargeted, "pytest -q {files}", Source::Config);
        r.set(Field::Test, "pytest -q", Source::Ci);
        assert_eq!(
            r.action("test_targeted", &["tests/a b.py", "t;rm"]).unwrap(),
            "pytest -q 'tests/a b.py' 't;rm'"
        );
        assert_eq!(r.action("test_targeted", &[]), None);
        assert_eq!(r.action("test", &[]).unwrap(), "pytest -q");
        assert_eq!(r.action("deploy", &[]), None);
    }

    #[test]
    fn filling_keeps_the_earlier_source() {
        let mut a = Recipe::default();
        a.set(Field::Test, "make ci", Source::Config);
        let mut b = Recipe::default();
        b.set(Field::Test, "pytest", Source::Ci);
        b.set(Field::Install, "pip install -e .", Source::Ci);
        b.toolchain.insert("python".into(), vec!["3.12".into()]);
        a.fill_from(&b, Source::Ci);
        assert_eq!(a.get(Field::Test), Some("make ci"));
        assert_eq!(a.get(Field::Install), Some("pip install -e ."));
        assert_eq!(a.sources["test"], Source::Config);
        assert_eq!(a.sources["install"], Source::Ci);
        assert_eq!(a.sources["toolchain.python"], Source::Ci);
    }
}
