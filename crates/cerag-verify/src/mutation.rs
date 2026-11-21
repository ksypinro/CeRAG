//! Mutation-guided adequacy (VER-062, VER-101): realistic faults in the changed lines, each run
//! against the change's tests on the patched tree.
//!
//! - **Mutants:** classic operators (BP-35's procedural faults) on lines the patch added in
//!   non-test source files, at most [`MAX_MUTANTS`]; model-proposed mutants can be added
//!   ([`cerag_buildenv::faults::model_edit`]).
//! - **Killed** when the test command fails where the unmutated patched tree passed.
//! - **Equivalence:** survivors go to an equivalence judge (by default the execution judge on
//!   generated inputs, for Python); judged-equivalent mutants are set aside, not counted.
//! - **Adequacy** is killed / non-equivalent mutants. Below the policy's threshold the gate warns;
//!   survivors are listed with a suggestion for a test that would kill them, for a person to write.
//!   Tests are never added silently.

use crate::judges::{Equiv, EquivalenceJudge};
use crate::runner::Runner;
use crate::trees::{Trees, Variant};
use cerag_buildenv::faults::Edit;
use serde::Serialize;

/// Most mutants per change.
pub const MAX_MUTANTS: usize = 12;

/// A mutant's outcome.
#[derive(Debug, Clone, Serialize)]
pub struct Mutant {
    /// The edit.
    pub edit: Edit,
    /// Killed by the tests.
    pub killed: bool,
    /// The equivalence judge's verdict, for a survivor.
    pub equivalence: Option<Equiv>,
    /// A test that would kill it, as a suggestion for a person.
    pub suggestion: Option<String>,
}

/// The adequacy result.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Adequacy {
    /// Mutants run.
    pub total: usize,
    /// Killed.
    pub killed: usize,
    /// Judged equivalent and set aside.
    pub equivalent: usize,
    /// Killed / (total − equivalent).
    pub score: Option<f64>,
    /// Each mutant.
    pub mutants: Vec<Mutant>,
    /// The equivalence judge.
    pub judge: String,
}

/// Mutation sites on the lines a patch added (non-test source files), spread across files.
pub fn sites(patch: &crate::patch::Patch, texts: &[crate::tamper::Texts]) -> Vec<Edit> {
    let mut all = Vec::new();
    for c in patch
        .files
        .iter()
        .filter(|c| !crate::patch::is_test_path(c.path()) && c.status != crate::patch::Status::Deleted)
    {
        let Some(new) = texts
            .iter()
            .find(|t| t.path == c.path())
            .and_then(|t| t.new.as_deref())
        else {
            continue;
        };
        let added: Vec<usize> = c.added.iter().map(|(l, _)| *l).collect();
        all.extend(
            cerag_buildenv::faults::sites(c.path(), new)
                .into_iter()
                .filter(|e| added.contains(&e.line)),
        );
    }
    all.sort_by_key(|e| {
        blake3::hash(format!("{}:{}", e.path, e.line).as_bytes())
            .to_hex()
            .to_string()
    });
    all.truncate(MAX_MUTANTS);
    all
}

fn apply(tree: &std::path::Path, e: &Edit) -> Option<(String, String)> {
    let p = tree.join(&e.path);
    let text = std::fs::read_to_string(&p).ok()?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.get(e.line - 1) != Some(&e.before) {
        return None;
    }
    lines[e.line - 1] = e.after.clone();
    let mut new = lines.join("\n");
    if text.ends_with('\n') {
        new.push('\n');
    }
    std::fs::write(&p, &new).ok()?;
    Some((text, new))
}

/// Runs mutants against the test command on the patched tree.
pub fn run(
    trees: &mut Trees,
    runner: &mut dyn Runner,
    test: &str,
    edits: Vec<Edit>,
    judge: &mut dyn EquivalenceJudge,
) -> Result<Adequacy, String> {
    let mut out = Adequacy {
        judge: judge.name(),
        ..Adequacy::default()
    };
    for e in edits {
        let tree = trees.make(Variant::Patched)?;
        let Some((original, mutated)) = apply(&tree, &e) else {
            let _ = std::fs::remove_dir_all(&tree);
            continue;
        };
        let r = runner.run(&tree, test);
        let _ = std::process::Command::new("/bin/chmod")
            .args(["-R", "u+w"])
            .arg(&tree)
            .status();
        let _ = std::fs::remove_dir_all(&tree);
        let r = r?;
        let failed = cerag_buildenv::tests_output::counts(&r.text).is_some_and(|c| c.failed > 0);
        let killed = r.code != Some(0) || failed;
        out.total += 1;
        let mut m = Mutant {
            edit: e.clone(),
            killed,
            equivalence: None,
            suggestion: None,
        };
        if killed {
            out.killed += 1;
        } else {
            let eq = if e.path.ends_with(".py") {
                judge.judge(runner, &original, &mutated)
            } else {
                Equiv::Unknown
            };
            if eq == Equiv::Equivalent {
                out.equivalent += 1;
            } else {
                m.suggestion = Some(format!(
                    "add a test that fails when {}:{} reads `{}` instead of `{}`",
                    e.path,
                    e.line,
                    e.after.trim(),
                    e.before.trim()
                ));
            }
            m.equivalence = Some(eq);
        }
        out.mutants.push(m);
    }
    let live = out.total - out.equivalent;
    out.score = (live > 0).then(|| out.killed as f64 / live as f64);
    Ok(out)
}
