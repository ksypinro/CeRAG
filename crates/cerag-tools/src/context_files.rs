//! Agent context files: inventory (ING-097) and the loading policy (SEC-012, CTX-074), BP-34.
//!
//! Context and rule files (`AGENTS.md`, `CLAUDE.md`, `.cursorrules`, `.github/copilot-instructions.md`,
//! …) are listed per generation with their path, size, last author and whether the ref they come from
//! is protected. They are **not loaded by default**. A file loads, as convention data and never as
//! instructions, only when every condition holds:
//! - it comes from a protected ref of the repository (the policy's `protected_refs`), read from that
//!   ref's generation: never from a working-tree overlay, a pull-request head or a fork, and never from
//!   the change being worked on;
//! - its path is on the tenant allow-list;
//! - it is at most `max_bytes` and carries no Unicode hazard (bidirectional controls, invisible
//!   characters);
//! - the repository's ablation (EVAL-082) found no cost-adjusted harm (CTX-074);
//! - the task is a change (T6).

use crate::engine::{CallContext, Engine};
use crate::view::View;
use serde::{Deserialize, Serialize};

/// File names and paths of agent context and rule files.
pub const KNOWN: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    ".cursorrules",
    ".windsurfrules",
    ".clinerules",
    ".github/copilot-instructions.md",
    ".cursor/rules/",
    ".github/instructions/",
];

/// Whether a path is an agent context or rule file.
pub fn is_context_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    KNOWN.iter().any(|k| {
        if k.ends_with('/') {
            path.starts_with(k) || path.contains(&format!("/{k}"))
        } else if k.contains('/') {
            path == *k
        } else {
            name == *k
        }
    })
}

/// The tenant's policy. The default loads nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// Paths that may load (exact paths or globs).
    pub allow: Vec<String>,
    /// Refs whose branch is protected on the code host.
    pub protected_refs: Vec<String>,
    /// Largest file loaded.
    pub max_bytes: u64,
    /// Repositories whose ablation found no cost-adjusted harm (EVAL-082).
    pub ablation_passed: Vec<String>,
}

/// One inventoried file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextFile {
    /// Path.
    pub path: String,
    /// Bytes.
    pub size: u64,
    /// Author of the last commit that changed it.
    pub last_author: Option<String>,
    /// The ref it was read from.
    pub r#ref: String,
    /// Whether that ref is protected (by the policy's list).
    pub protected: bool,
    /// Whether it carries a Unicode hazard.
    pub unicode_hazard: bool,
    /// Whether it would load under the policy for a change task, and if not, why.
    pub loads: Result<(), String>,
}

impl Policy {
    /// The policy in `home/context-files.json`; none (nothing loads) when the file is absent or invalid.
    pub fn from_home(home: &std::path::Path) -> Self {
        std::fs::read_to_string(home.join("context-files.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
}

fn allowed(policy: &Policy, path: &str) -> bool {
    policy.allow.iter().any(|g| {
        g == path
            || globset::Glob::new(g)
                .ok()
                .is_some_and(|g| g.compile_matcher().is_match(path))
    })
}

fn last_author(view: &View<'_>, path: &str) -> Option<String> {
    let View::Indexed(i) = view else { return None };
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(i.repo.path())
        .args(["log", "-1", "--format=%an", &i.generation.commit, "--", path])
        .output()
        .ok()?;
    let a = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (!a.is_empty()).then_some(a)
}

/// The context files of a repository at `ref_name`, with whether each would load for a change task.
pub fn inventory(
    engine: &Engine,
    ctx: &CallContext,
    repo: Option<&str>,
    ref_name: &str,
    policy: &Policy,
) -> Result<Vec<ContextFile>, String> {
    let r = engine
        .resolve(ctx, repo, Some(ref_name), false)
        .map_err(|e| e.message)?;
    let overlay = !matches!(r.view, View::Indexed(_)) || r.scope.overlay.is_some();
    let files = r.view.files().map_err(|e| e.to_string())?;
    let protected = policy.protected_refs.iter().any(|p| p == ref_name);
    let max = if policy.max_bytes == 0 {
        16 * 1024
    } else {
        policy.max_bytes
    };
    let mut out = Vec::new();
    for f in files.into_iter().filter(|f| is_context_file(&f.path)) {
        let hazard = f.classes & cerag_classify::class::UNICODE_HAZARD != 0;
        let loads = if overlay {
            Err("read from a working tree, not a protected ref".to_string())
        } else if !protected {
            Err(format!("`{ref_name}` is not a protected ref"))
        } else if !allowed(policy, &f.path) {
            Err("its path is not on the allow-list".into())
        } else if f.size > max {
            Err(format!("{} bytes, over {max}", f.size))
        } else if hazard {
            Err("it carries hidden or bidirectional characters".into())
        } else if !policy.ablation_passed.iter().any(|x| x == &r.scope.repo) {
            Err("no ablation on this repository has shown it does no harm (EVAL-082)".into())
        } else {
            Ok(())
        };
        out.push(ContextFile {
            last_author: last_author(&r.view, &f.path),
            path: f.path,
            size: f.size,
            r#ref: ref_name.to_string(),
            protected,
            unicode_hazard: hazard,
            loads,
        });
    }
    Ok(out)
}

/// The files that load for a change task: from the first protected ref the repository has, every file
/// that passes the policy, with its content.
pub fn load(
    engine: &Engine,
    ctx: &CallContext,
    repo: Option<&str>,
    policy: &Policy,
) -> Vec<(ContextFile, String)> {
    for r in &policy.protected_refs {
        let Ok(files) = inventory(engine, ctx, repo, r, policy) else {
            continue;
        };
        let Ok(res) = engine.resolve(ctx, repo, Some(r), false) else {
            continue;
        };
        return files
            .into_iter()
            .filter(|f| f.loads.is_ok())
            .filter_map(|f| match res.view.render(&f.path, None) {
                Ok(cerag_catalog::Rendered::Text(t)) => Some((f, t)),
                _ => None,
            })
            .collect();
    }
    Vec::new()
}
