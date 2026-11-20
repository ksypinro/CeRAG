//! The toolchains on this machine, and what the sandbox needs to use them: paths to read inside the
//! home directory, variables, and `PATH` entries.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

/// Toolchains available to sandboxed commands.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Host {
    /// Paths inside the home directory the sandbox must read (toolchain installs).
    pub read_allow: Vec<PathBuf>,
    /// Variables (`RUSTUP_HOME`).
    pub env: Vec<(String, String)>,
    /// Directories added to `PATH`, after the recipe's own.
    pub path: Vec<PathBuf>,
    /// Toolchain versions found (`python` → `3.13.7`).
    pub versions: BTreeMap<String, String>,
}

fn first_version(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c == '"')
        .map(|w| w.trim_start_matches(['v', 'g', 'o']))
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()) && w.contains('.'))
        .map(|w| w.trim_end_matches(',').to_string())
}

fn version(program: &str, args: &[&str], env: &[(String, String)]) -> Option<String> {
    let o = Command::new(program)
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .output()
        .ok()?;
    if !o.status.success() {
        return None;
    }
    first_version(&format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    ))
}

/// Finds the toolchains here.
pub fn detect() -> Host {
    let mut h = Host::default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(home) = &home {
        let rustup = home.join(".rustup");
        if rustup.is_dir() {
            h.read_allow.push(rustup.clone());
            h.env.push(("RUSTUP_HOME".into(), rustup.display().to_string()));
        }
        let cargo_bin = home.join(".cargo/bin");
        if cargo_bin.is_dir() {
            h.read_allow.push(cargo_bin.clone());
            h.path.push(cargo_bin);
        }
    }
    {
        let dir = "/opt/homebrew/opt/rustup/bin";
        if std::path::Path::new(dir).is_dir() {
            h.path.push(dir.into());
        }
    }
    let path_env: Vec<(String, String)> = {
        let mut p: Vec<String> = h.path.iter().map(|p| p.display().to_string()).collect();
        p.push(std::env::var("PATH").unwrap_or_default());
        let mut v = h.env.clone();
        v.push(("PATH".into(), p.join(":")));
        v
    };
    for (tool, program, args) in [
        ("python", "python3", &["--version"][..]),
        ("node", "node", &["--version"][..]),
        ("go", "go", &["version"][..]),
        ("rust", "rustc", &["--version"][..]),
    ] {
        if let Some(v) = version(program, args, &path_env) {
            h.versions.insert(tool.into(), v);
        }
    }
    // `/usr/bin/java` on macOS is a stub that offers to install a JDK; ask java_home first.
    let jdk = if cfg!(target_os = "macos") {
        Command::new("/usr/libexec/java_home")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        true
    };
    if jdk && let Some(v) = version("java", &["-version"], &path_env) {
        h.versions.insert("java".into(), v);
    }
    h
}

/// Does an available version satisfy one the repository accepts? Matches by prefix
/// (`3.13` accepts `3.13.7`); `stable`, `lts/*` and similar accept any.
pub fn satisfies(available: &str, wanted: &str) -> bool {
    let w = wanted.trim().trim_start_matches(['v', '^', '~', '=', '>']);
    if w.is_empty() || !w.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    let w = w.trim_end_matches(".x").trim_end_matches(".*");
    available == w || available.starts_with(&format!("{w}."))
}

/// Notes on toolchains the recipe asks for that this machine lacks or has in another version.
pub fn mismatches(recipe: &crate::Recipe, host: &Host) -> Vec<String> {
    let mut out = Vec::new();
    for (tool, wanted) in &recipe.toolchain {
        match host.versions.get(tool) {
            None => out.push(format!("{tool} is not installed here")),
            Some(have) if !wanted.iter().any(|w| satisfies(have, w)) => out.push(format!(
                "{tool} {have} here; the repository asks for {}",
                wanted.join(" or ")
            )),
            Some(_) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_match_by_prefix() {
        assert!(satisfies("3.13.7", "3.13"));
        assert!(!satisfies("3.13.7", "3.1"));
        assert!(satisfies("20.11.1", "v20"));
        assert!(satisfies("1.99.0", "stable"));
        assert!(satisfies("22.1.0", "22.x"));
        assert!(!satisfies("3.13.7", "3.10"));
        assert_eq!(first_version("Python 3.13.7\n").as_deref(), Some("3.13.7"));
        assert_eq!(
            first_version("go version go1.22.3 darwin/arm64").as_deref(),
            Some("1.22.3")
        );
        assert_eq!(
            first_version("openjdk version \"21.0.2\" 2024-01-16").as_deref(),
            Some("21.0.2")
        );
    }
}
