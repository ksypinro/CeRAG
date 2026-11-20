//! Synthetic tasks (EVAL-072): faults injected into a repository with a working environment,
//! kept only when an existing test fails. Four methods:
//!
//! - **procedural:** one operator per site (`==` to `!=`, `<` to `<=`, `and` to `or`,
//!   `return True` to `return False`, `+ 1` to `- 1`, …) in non-test source files;
//! - **combination:** two kept procedural faults in different files, together;
//! - **reverted pull request:** the source-file changes of a merged pull request, reversed;
//! - **model-written:** a model rewrites one line ([`model_edit`]); exercised on recorded replies
//!   under the development budget.
//!
//! Every task carries `gating: false`: synthetic tasks are for regression tracking and ranker
//! training, never for gating (EVAL-072).

use crate::synth::Chat;
use crate::tests_output::{self, Counts};
use crate::validate::{self, Options};
use crate::{Field, Recipe};
use cerag_sandbox::{Net, Sandbox};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How a fault was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// One operator applied at one site.
    Procedural,
    /// Two procedural faults together.
    Combination,
    /// A merged pull request's source changes, reversed.
    RevertedPr,
    /// A line rewritten by a model.
    ModelWritten,
}

/// A one-line edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    /// File, relative to the workspace.
    pub path: String,
    /// Line, 1-based.
    pub line: usize,
    /// The line before.
    pub before: String,
    /// The line after.
    pub after: String,
    /// The operator (`==->!=`, `model`).
    pub operator: String,
}

/// A kept task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    /// A stable id: a hash of the patch.
    pub id: String,
    /// How it was made.
    pub method: Method,
    /// The commit the patch applies to.
    pub base_commit: String,
    /// The fault, as a patch that `git apply` takes.
    pub patch: String,
    /// What was changed, for people.
    pub description: String,
    /// The command whose tests fail.
    pub test_command: String,
    /// Tests that fail with the fault and not without it, as far as the output names them.
    pub failing: Vec<String>,
    /// Counts with the fault.
    pub counts: Counts,
    /// Always false (EVAL-072).
    pub gating: bool,
}

const OPERATORS: &[(&str, &str)] = &[
    (" == ", " != "),
    (" != ", " == "),
    (" <= ", " < "),
    (" >= ", " > "),
    (" < ", " <= "),
    (" > ", " >= "),
    (" and ", " or "),
    (" or ", " and "),
    (" && ", " || "),
    (" || ", " && "),
    ("return True", "return False"),
    ("return False", "return True"),
    ("return true", "return false"),
    ("return false", "return true"),
    ("if not ", "if "),
    (" + 1", " - 1"),
    (" - 1", " + 1"),
    ("+= 1", "-= 1"),
];

fn is_code_line(l: &str) -> bool {
    let t = l.trim_start();
    !(t.is_empty()
        || t.starts_with('#')
        || t.starts_with("//")
        || t.starts_with('*')
        || t.starts_with("/*")
        || t.starts_with("\"\"\"")
        || t.starts_with("'''")
        || t.starts_with("assert"))
}

/// Mutation sites in a file: the first matching operator per line.
pub fn sites(path: &str, text: &str) -> Vec<Edit> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if !is_code_line(line) || line.len() > 300 {
            continue;
        }
        // Not inside a string literal: the operator must come before any quote on the line.
        let quote = line.find(['"', '\'']).unwrap_or(usize::MAX);
        if let Some((from, to)) = OPERATORS
            .iter()
            .find(|(f, _)| line.find(f).is_some_and(|p| p < quote))
        {
            out.push(Edit {
                path: path.into(),
                line: i + 1,
                before: line.into(),
                after: line.replacen(from, to, 1),
                operator: format!("{}->{}", from.trim(), to.trim()),
            });
        }
    }
    out
}

/// A unified diff for one-line edits in one file, with three lines of context. Edits whose
/// contexts touch share a hunk.
pub fn patch(text: &str, edits: &[&Edit]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let path = &edits[0].path;
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    let mut sorted: Vec<&Edit> = edits.to_vec();
    sorted.sort_by_key(|e| e.line);
    // Hunks: (start, end) of context, and the edits inside.
    let mut hunks: Vec<(usize, usize, Vec<&Edit>)> = Vec::new();
    for e in sorted {
        let i = e.line - 1;
        let (a, z) = (i.saturating_sub(3), (i + 4).min(lines.len()));
        match hunks.last_mut() {
            Some(h) if a <= h.1 => {
                h.1 = h.1.max(z);
                h.2.push(e);
            }
            _ => hunks.push((a, z, vec![e])),
        }
    }
    for (a, z, es) in hunks {
        out.push_str(&format!("@@ -{},{} +{},{} @@\n", a + 1, z - a, a + 1, z - a));
        for (j, l) in lines.iter().enumerate().take(z).skip(a) {
            match es.iter().find(|e| e.line - 1 == j) {
                Some(e) => out.push_str(&format!("-{l}\n+{}\n", e.after)),
                None => out.push_str(&format!(" {l}\n")),
            }
        }
    }
    out
}

fn is_test_path(p: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    p.split('/')
        .any(|c| matches!(c, "tests" | "test" | "testing" | "__tests__" | "spec"))
        || name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name == "conftest.py"
}

/// Non-test source files of a workspace, relative, sorted.
pub fn source_files(ws: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(ws.join(&rel)) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let r = rel.join(&name);
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            if m.is_dir() {
                if !name.starts_with('.')
                    && !matches!(
                        name.as_str(),
                        "node_modules"
                            | "target"
                            | "vendor"
                            | "build"
                            | "dist"
                            | "doc"
                            | "docs"
                            | "__pycache__"
                            | "venv"
                    )
                {
                    stack.push(r);
                }
            } else if m.is_file() {
                let s = r.display().to_string();
                let ext = s.rsplit('.').next().unwrap_or("");
                if matches!(ext, "py" | "rs" | "js" | "ts" | "go" | "java") && !is_test_path(&s) {
                    out.push(s);
                }
            }
        }
    }
    out.sort();
    out
}

/// What fault generation did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    /// Counts without any fault.
    pub baseline: Counts,
    /// Kept tasks.
    pub tasks: Vec<Task>,
    /// Faults tried, by method.
    pub tried: std::collections::BTreeMap<String, usize>,
    /// Faults that broke no test, or did not apply.
    pub rejected: usize,
}

/// Settings.
#[derive(Debug, Clone)]
pub struct Config {
    /// Procedural faults to try.
    pub procedural: usize,
    /// Combinations to try.
    pub combinations: usize,
    /// Merged pull requests to try reverting.
    pub reverted: usize,
    /// Sampling seed.
    pub seed: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            procedural: 20,
            combinations: 5,
            reverted: 5,
            seed: 1,
        }
    }
}

struct Runner<'a> {
    sb: &'a mut dyn Sandbox,
    recipe: &'a Recipe,
    opts: &'a Options,
    test: String,
}

impl Runner<'_> {
    fn run(&mut self) -> (Option<Counts>, Vec<String>) {
        let cmd = self
            .opts
            .command(self.recipe, &self.test, Net::Closed)
            .env("PYTHONDONTWRITEBYTECODE", "1");
        let (step, r) = validate::step(self.sb, "test", &cmd, &self.opts.test_limits);
        let all = format!("{}\n{}", r.stdout.text, r.stderr.text);
        (step.tests, tests_output::failing(&all))
    }
}

fn hash_id(s: &str) -> String {
    blake3::hash(s.as_bytes()).to_hex()[..12].to_string()
}

fn broke(
    base: &Counts,
    base_failing: &[String],
    c: Option<Counts>,
    failing: &[String],
) -> Option<Vec<String>> {
    let c = c?;
    let new: Vec<String> = failing
        .iter()
        .filter(|f| !base_failing.contains(f))
        .cloned()
        .collect();
    (c.failed > base.failed || !new.is_empty()).then_some(new)
}

/// Applies edits to the workspace; returns the original texts to put back.
fn apply(ws: &Path, edits: &[&Edit]) -> std::io::Result<Vec<(PathBuf, String)>> {
    let mut originals = Vec::new();
    for e in edits {
        let p = ws.join(&e.path);
        let text = std::fs::read_to_string(&p)?;
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        if lines.get(e.line - 1) != Some(&e.before) {
            return Err(std::io::Error::other("the line changed"));
        }
        lines[e.line - 1] = e.after.clone();
        let mut new = lines.join("\n");
        if text.ends_with('\n') {
            new.push('\n');
        }
        originals.push((p.clone(), text));
        std::fs::write(&p, new)?;
    }
    Ok(originals)
}

fn put_back(originals: Vec<(PathBuf, String)>) {
    for (p, t) in originals.into_iter().rev() {
        let _ = std::fs::write(p, t);
    }
}

fn git(ws: &Path, args: &[&str]) -> Option<String> {
    let o = cerag_git::git_command(Some(ws))
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(args)
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).to_string())
}

/// Generates tasks in a sandbox whose workspace (`opts.workspace`) has a working environment.
pub fn generate(sb: &mut dyn Sandbox, recipe: &Recipe, opts: &Options, cfg: &Config) -> Report {
    let ws = opts.workspace.clone();
    let mut report = Report::default();
    let Some(test) = recipe.get(Field::Test).map(str::to_string) else {
        return report;
    };
    let commit = validate::head(&ws).unwrap_or_default();
    let mut runner = Runner {
        sb,
        recipe,
        opts,
        test: test.clone(),
    };
    let (base, base_failing) = runner.run();
    let Some(base) = base else { return report };
    report.baseline = base;
    let keep = |report: &mut Report,
                method: Method,
                patch: String,
                description: String,
                counts: Counts,
                failing: Vec<String>| {
        report.tasks.push(Task {
            id: hash_id(&patch),
            method,
            base_commit: commit.clone(),
            patch,
            description,
            test_command: test.clone(),
            failing,
            counts,
            gating: false,
        });
    };

    // Procedural: a seeded sample of sites across files.
    let mut all: Vec<(String, Edit)> = Vec::new();
    for f in source_files(&ws) {
        if let Ok(text) = std::fs::read_to_string(ws.join(&f)) {
            for e in sites(&f, &text) {
                all.push((text.clone(), e));
            }
        }
    }
    all.sort_by_key(|(_, e)| {
        blake3::hash(format!("{}:{}:{}", cfg.seed, e.path, e.line).as_bytes())
            .to_hex()
            .to_string()
    });
    let mut kept_edits: Vec<(String, Edit)> = Vec::new();
    for (text, e) in all.into_iter().take(cfg.procedural) {
        *report.tried.entry("procedural".into()).or_default() += 1;
        let Ok(orig) = apply(&ws, &[&e]) else {
            report.rejected += 1;
            continue;
        };
        let (c, failing) = runner.run();
        put_back(orig);
        match broke(&base, &base_failing, c, &failing) {
            Some(new) => {
                keep(
                    &mut report,
                    Method::Procedural,
                    patch(&text, &[&e]),
                    format!("{}:{} {}", e.path, e.line, e.operator),
                    c.unwrap_or_default(),
                    new,
                );
                kept_edits.push((text, e));
            }
            None => report.rejected += 1,
        }
    }

    // Combinations of kept faults in different files.
    let mut pairs = Vec::new();
    for (i, a) in kept_edits.iter().enumerate() {
        for b in kept_edits.iter().skip(i + 1) {
            if a.1.path != b.1.path {
                pairs.push((a, b));
            }
        }
    }
    for ((ta, a), (tb, b)) in pairs.into_iter().take(cfg.combinations) {
        *report.tried.entry("combination".into()).or_default() += 1;
        let Ok(orig) = apply(&ws, &[a, b]) else {
            report.rejected += 1;
            continue;
        };
        let (c, failing) = runner.run();
        put_back(orig);
        match broke(&base, &base_failing, c, &failing) {
            Some(new) => {
                let p = format!("{}{}", patch(ta, &[a]), patch(tb, &[b]));
                keep(
                    &mut report,
                    Method::Combination,
                    p,
                    format!(
                        "{}:{} {} + {}:{} {}",
                        a.path, a.line, a.operator, b.path, b.line, b.operator
                    ),
                    c.unwrap_or_default(),
                    new,
                );
            }
            None => report.rejected += 1,
        }
    }

    // Reverted pull requests: merged commits whose subject names a pull request.
    let log = git(&ws, &["log", "--first-parent", "--format=%H%x09%s", "-n", "200"]).unwrap_or_default();
    let prs: Vec<(String, String)> = log
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, s)| s.contains("(#"))
        .map(|(h, s)| (h.to_string(), s.to_string()))
        .collect();
    let mut tried_prs = 0;
    for (h, subject) in prs {
        if tried_prs >= cfg.reverted {
            break;
        }
        let Some(names) = git(&ws, &["diff", "--name-only", &format!("{h}^"), &h]) else {
            continue;
        };
        let files: Vec<&str> = names
            .lines()
            .filter(|f| {
                !is_test_path(f)
                    && matches!(
                        f.rsplit('.').next(),
                        Some("py" | "rs" | "js" | "ts" | "go" | "java")
                    )
            })
            .collect();
        if files.is_empty() {
            continue;
        }
        let parent = format!("{h}^");
        let mut refs = vec!["diff", h.as_str(), parent.as_str(), "--"];
        refs.extend(files.iter().copied());
        let Some(rev) = git(&ws, &refs).filter(|p| !p.is_empty()) else {
            continue;
        };
        tried_prs += 1;
        *report.tried.entry("reverted_pr".into()).or_default() += 1;
        let pf = ws.join(".cerag-fault.patch");
        if std::fs::write(&pf, &rev).is_err() || git(&ws, &["apply", ".cerag-fault.patch"]).is_none() {
            let _ = std::fs::remove_file(&pf);
            report.rejected += 1;
            continue;
        }
        let (c, failing) = runner.run();
        let _ = git(&ws, &["apply", "-R", ".cerag-fault.patch"]);
        let _ = std::fs::remove_file(&pf);
        match broke(&base, &base_failing, c, &failing) {
            Some(new) => keep(
                &mut report,
                Method::RevertedPr,
                rev,
                format!("revert of {} {subject}", &h[..h.len().min(12)]),
                c.unwrap_or_default(),
                new,
            ),
            None => report.rejected += 1,
        }
    }
    report
}

/// Asks a model to rewrite one line of a file into a plausible bug. The reply is
/// `LINE <n>: <new text>`; anything else is refused. The edit is then tested like the others.
pub fn model_edit(chat: &mut dyn Chat, path: &str, text: &str, around: usize) -> Option<Edit> {
    let lines: Vec<&str> = text.lines().collect();
    let (a, z) = (around.saturating_sub(15), (around + 15).min(lines.len()));
    let mut p = format!(
        "Introduce one realistic bug into this code by rewriting exactly one line. Reply with one line: `LINE <number>: <new text of that line>`.\nFile {path}, lines {}-{}:\n",
        a + 1,
        z
    );
    for (i, l) in lines.iter().enumerate().take(z).skip(a) {
        p.push_str(&format!("{:>5} {l}\n", i + 1));
    }
    let reply = chat.complete(&p).ok()?;
    let line = reply
        .lines()
        .map(|l| l.trim().trim_matches('`'))
        .find_map(|l| l.strip_prefix("LINE "))?;
    let (n, new) = line.split_once(':')?;
    let n: usize = n.trim().parse().ok()?;
    if n <= a || n > z {
        return None;
    }
    let before = lines[n - 1];
    let indent: String = before.chars().take_while(|c| c.is_whitespace()).collect();
    let after = format!("{indent}{}", new.trim());
    (after != before).then(|| Edit {
        path: path.into(),
        line: n,
        before: before.into(),
        after,
        operator: "model".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_skip_comments_strings_and_asserts() {
        let text = "def f(a, b):\n    # a == b\n    if a == b:\n        return True\n    s = \"x == y\"\n    assert a < b\n    return a + 1\n";
        let s = sites("m.py", text);
        let ops: Vec<(usize, &str)> = s.iter().map(|e| (e.line, e.operator.as_str())).collect();
        assert_eq!(
            ops,
            [(3, "==->!="), (4, "return True->return False"), (7, "+ 1->- 1")]
        );
        assert_eq!(s[0].after, "    if a != b:");
    }

    #[test]
    fn patches_apply_with_git() {
        let ws = tempfile::tempdir().unwrap();
        let text = "a = 1\nb = 2\nif a == b:\n    pass\nc = 3\nd = 4\ne = 5\nf = 6\nif c < d:\n    pass\n";
        std::fs::write(ws.path().join("m.py"), text).unwrap();
        let s = sites("m.py", text);
        let p = patch(text, &[&s[0], &s[1]]);
        std::fs::write(ws.path().join("x.patch"), &p).unwrap();
        let o = std::process::Command::new("git")
            .args(["apply", "--check", "--unsafe-paths", "x.patch"])
            .current_dir(ws.path())
            .output()
            .unwrap();
        assert!(o.status.success(), "{p}\n{}", String::from_utf8_lossy(&o.stderr));
        let orig = apply(ws.path(), &[&s[0]]).unwrap();
        assert!(
            std::fs::read_to_string(ws.path().join("m.py"))
                .unwrap()
                .contains("if a != b:")
        );
        put_back(orig);
        assert_eq!(std::fs::read_to_string(ws.path().join("m.py")).unwrap(), text);
    }

    #[test]
    fn test_files_are_not_mutated() {
        for p in [
            "tests/test_x.py",
            "src/foo_test.go",
            "web/a.spec.ts",
            "testing/util.py",
            "conftest.py",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        assert!(!is_test_path("src/_pytest/python.py"));
    }

    #[test]
    fn model_edits_are_one_line_in_the_window() {
        let text = "def add(a, b):\n    return a + b\n";
        let mut chat = crate::synth::Recorded(
            [
                "LINE 2: return a - b".to_string(),
                "LINE 40: x".to_string(),
                "Sure".to_string(),
            ]
            .into(),
        );
        let e = model_edit(&mut chat, "m.py", text, 1).unwrap();
        assert_eq!((e.line, e.after.as_str()), (2, "    return a - b"));
        assert!(
            model_edit(&mut chat, "m.py", text, 1).is_none(),
            "outside the window"
        );
        assert!(
            model_edit(&mut chat, "m.py", text, 1).is_none(),
            "not a LINE reply"
        );
    }
}
