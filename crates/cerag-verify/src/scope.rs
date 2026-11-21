//! G11, scope and protected paths (VER-072, VER-073, VER-075, CHG-084).
//!
//! - **Scope:** every changed file maps to a plan item (a glob); unplanned files are flagged.
//! - **Size:** changed lines and files within the policy's limits (defaults 400 and 20, or the base
//!   branch's `.cerag.yaml` `change:` section).
//! - **Protected paths:** CI configuration, build scripts, authentication and cryptography code,
//!   infrastructure definitions, dependency manifests, ownership files, security policy and agent
//!   instruction files, plus the repository's own `change.protected_paths`, need elevated human
//!   review.
//! - Human review by a code owner is always required (VER-075); the report says so.

use crate::patch::Patch;
use crate::tamper::{Finding, Level};

/// What scope checks need.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Globs the plan's items cover; empty means no plan was given.
    pub paths: Vec<String>,
    /// Changed-line limit.
    pub max_changed_lines: usize,
    /// Changed-file limit.
    pub max_changed_files: usize,
    /// The repository's own protected paths.
    pub protected: Vec<String>,
}

/// Simple glob matching: `**` any depth, `*` within a segment.
pub fn glob(pattern: &str, path: &str) -> bool {
    fn m(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) if p.get(1) == Some(&b'*') => {
                let rest = if p.get(2) == Some(&b'/') { &p[3..] } else { &p[2..] };
                (0..=s.len()).any(|i| m(rest, &s[i..]))
            }
            (Some(b'*'), _) => (0..=s.len())
                .take_while(|i| *i == 0 || s[i - 1] != b'/')
                .any(|i| m(&p[1..], &s[i..])),
            (Some(a), Some(b)) if a == b => m(&p[1..], &s[1..]),
            _ => false,
        }
    }
    m(pattern.as_bytes(), path.as_bytes())
}

/// Why a path is protected, if it is.
pub fn protected(path: &str, extra: &[String]) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = path.to_ascii_lowercase();
    if extra.iter().any(|g| glob(g, path)) {
        return Some("a protected path of this repository");
    }
    if path.starts_with(".github/")
        || path == ".gitlab-ci.yml"
        || path.starts_with(".circleci/")
        || name == "Jenkinsfile"
        || name == ".cerag.yaml"
    {
        return Some("CI or CERAG configuration");
    }
    if matches!(
        name,
        "Makefile"
            | "build.rs"
            | "setup.py"
            | "CMakeLists.txt"
            | "build.gradle"
            | "build.gradle.kts"
            | "pom.xml"
            | "Dockerfile"
            | "Containerfile"
            | "justfile"
            | "noxfile.py"
    ) {
        return Some("a build script or container definition");
    }
    if path.ends_with(".tf")
        || lower.contains("terraform/")
        || lower.contains("k8s/")
        || lower.contains("kubernetes/")
        || lower.contains("helm/")
        || lower.starts_with("infra/")
        || lower.starts_with("deploy/")
    {
        return Some("infrastructure definition");
    }
    if crate::deps::is_dep_file(path)
        || matches!(
            name,
            "poetry.lock"
                | "uv.lock"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "go.sum"
                | "Gemfile"
                | "Gemfile.lock"
        )
    {
        return Some("a dependency manifest or lockfile");
    }
    if matches!(name, "CODEOWNERS" | "OWNERS" | "MAINTAINERS") {
        return Some("an ownership file");
    }
    if matches!(name, "SECURITY.md" | "security.txt") || lower.contains("security-policy") {
        return Some("security policy");
    }
    if matches!(
        name,
        "AGENTS.md"
            | "CLAUDE.md"
            | ".cursorrules"
            | "copilot-instructions.md"
            | "GEMINI.md"
            | ".windsurfrules"
    ) || lower.contains(".cursor/rules")
    {
        return Some("an agent instruction file");
    }
    if [
        "auth",
        "login",
        "password",
        "crypto",
        "cipher",
        "jwt",
        "oauth",
        "session",
        "permission",
        "acl",
        "rbac",
    ]
    .iter()
    .any(|w| {
        lower
            .split(['/', '.', '_', '-'])
            .any(|seg| seg == *w || seg.starts_with(w))
    }) {
        return Some("authentication, authorisation or cryptography code");
    }
    None
}

/// Runs the scope checks.
pub fn check(patch: &Patch, plan: &Plan) -> Vec<Finding> {
    let mut out = Vec::new();
    let f = |rule: &str, level: Level, path: &str, msg: String| Finding {
        rule: rule.into(),
        level,
        path: path.into(),
        line: None,
        message: msg,
        before: None,
        after: None,
    };
    if !plan.paths.is_empty() {
        for c in &patch.files {
            if !plan.paths.iter().any(|g| glob(g, c.path())) {
                out.push(f(
                    "G11-unplanned",
                    Level::Warning,
                    c.path(),
                    format!("{} is outside the plan's items", c.path()),
                ));
            }
        }
    }
    let lines: usize = patch.files.iter().map(|c| c.added.len() + c.removed.len()).sum();
    if plan.max_changed_lines > 0 && lines > plan.max_changed_lines {
        out.push(f(
            "G11-size",
            Level::Error,
            "",
            format!("{lines} changed lines; the limit is {}", plan.max_changed_lines),
        ));
    }
    if plan.max_changed_files > 0 && patch.files.len() > plan.max_changed_files {
        out.push(f(
            "G11-size",
            Level::Error,
            "",
            format!(
                "{} changed files; the limit is {}",
                patch.files.len(),
                plan.max_changed_files
            ),
        ));
    }
    for c in &patch.files {
        if let Some(why) = protected(c.path(), &plan.protected) {
            out.push(f(
                "G11-protected",
                Level::Warning,
                c.path(),
                format!("{why}: elevated human review"),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_paths() {
        assert!(glob("src/**", "src/a/b.py"));
        assert!(glob("src/*.py", "src/a.py"));
        assert!(!glob("src/*.py", "src/a/b.py"));
        assert!(glob("**/auth/**", "app/auth/login.py"));
        assert!(glob("tests/test_*.py", "tests/test_m.py"));
    }

    #[test]
    fn unplanned_oversized_and_protected_changes_are_found() {
        let p = crate::patch::parse(
            "diff --git a/src/m.py b/src/m.py\n--- a/src/m.py\n+++ b/src/m.py\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/AGENTS.md b/AGENTS.md\n--- a/AGENTS.md\n+++ b/AGENTS.md\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/app/auth/session.py b/app/auth/session.py\n--- a/app/auth/session.py\n+++ b/app/auth/session.py\n@@ -1 +1 @@\n-a\n+b\n",
        );
        let fs = check(
            &p,
            &Plan {
                paths: vec!["src/**".into(), "app/**".into()],
                max_changed_lines: 4,
                max_changed_files: 20,
                protected: vec![],
            },
        );
        let r: Vec<(&str, &str)> = fs.iter().map(|f| (f.rule.as_str(), f.path.as_str())).collect();
        assert!(r.contains(&("G11-unplanned", "AGENTS.md")));
        assert!(r.contains(&("G11-size", "")));
        assert!(r.contains(&("G11-protected", "AGENTS.md")));
        assert!(r.contains(&("G11-protected", "app/auth/session.py")));
        assert!(!r.contains(&("G11-protected", "src/m.py")));
    }
}
