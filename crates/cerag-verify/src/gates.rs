//! The gates and the pipeline that runs them.

use crate::extras::{self, Distilled};
use crate::patch::{self, FileChange, Patch, Status as FileStatus, is_test_path};
use crate::report::{Environment, Report, RunRecord, TestCounts};
use crate::runner::{Output, Runner};
use crate::tamper::{self, Finding, Level, Texts};
use crate::trees::{Trees, Variant};
use crate::{Gate, GateId, GateResult, Kind, Mode, Policy, Status, Verdict};
use cerag_buildenv::tests_output::{self, Counts, Outcome};
use cerag_buildenv::{Field, Recipe};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What to verify.
#[derive(Debug, Clone)]
pub struct Input {
    /// The repository (its history is read; its working tree is never used).
    pub repo: PathBuf,
    /// The base revision.
    pub base: String,
    /// The patch, in Git's format.
    pub patch: String,
    /// What the plan declares.
    pub kind: Kind,
    /// The plan's justification for changing existing tests (VER-034).
    pub justification: Option<String>,
    /// Policy; the defaults when none.
    pub policy: Option<Policy>,
    /// A directory for trees and logs.
    pub work: PathBuf,
    /// Dependency policy; the defaults when none.
    pub deps: Option<crate::deps::Policy>,
    /// Recorded dispositions of security findings (JSON lines), if any.
    pub dispositions: Option<PathBuf>,
    /// The plan's scope and limits (G11); defaults (400 lines, 20 files) when none.
    pub plan: Option<crate::scope::Plan>,
    /// The task, as the review model sees it.
    pub task: String,
    /// Functions the plan declares in scope (G10's differential check); the changed functions when empty.
    pub scope_functions: Vec<String>,
    /// The clock for time-based checks (package age), Unix seconds; now when none. A replay of
    /// history uses the change's merge time.
    pub now: Option<u64>,
    /// Who wrote the change. A person's change has no plan: test changes it makes are flagged for
    /// review rather than blocked for lacking a plan's justification.
    pub origin: Origin,
    /// Run only these gates (the write profile's `check`); every gate when `None`.
    pub only: Option<Vec<GateId>>,
    /// Inferred taint flows from the graph (GRA-094), shown by G12 for review.
    pub inferred_taint: Vec<crate::advanced::TaintFlow>,
}

/// Who wrote a change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// An agent, working from a plan.
    #[default]
    Agent,
    /// A person (a human pull request).
    Human,
}

/// Services the pipeline may use beyond the runner.
pub struct Services<'r> {
    /// The registry the dependency gate asks.
    pub registry: &'r dyn crate::deps::Registry,
    /// The independent review model, if any (G12).
    pub reviewer: Option<&'r mut dyn crate::judges::Chat>,
    /// Its model identifier.
    pub reviewer_model: Option<String>,
    /// Its measured score on the corpus; it may block only when precision meets the threshold.
    pub reviewer_score: Option<crate::judges::Score>,
}

/// One test run.
#[derive(Debug, Clone)]
pub struct Run {
    /// Tree.
    pub variant: Variant,
    /// Command.
    pub command: String,
    /// Output.
    pub output: Output,
    /// Per-test outcomes.
    pub tests: Vec<(String, Outcome)>,
    /// Counts.
    pub counts: Option<Counts>,
    /// Log reference.
    pub log: String,
}

impl Run {
    fn outcome(&self, id: &str) -> Option<Outcome> {
        self.tests.iter().find(|(x, _)| x == id).map(|(_, o)| *o)
    }

    /// Did the command run tests at all?
    pub fn ran_tests(&self) -> bool {
        !self.output.killed && (!self.tests.is_empty() || self.counts.is_some_and(|c| c.ran() > 0))
    }
}

/// The shared state gates read and fill.
pub struct Context<'r> {
    /// Declared kind.
    pub kind: Kind,
    /// Justification for changed tests.
    pub justification: Option<String>,
    /// Policy.
    pub policy: Policy,
    /// The patch.
    pub patch: Patch,
    /// Changed files' texts, base and patched.
    pub texts: Vec<Texts>,
    /// The recipe, from the base checkout (VER-002).
    pub recipe: Recipe,
    /// Trees.
    pub trees: Trees,
    /// Runner.
    pub runner: &'r mut dyn Runner,
    /// Log directory.
    pub logs: PathBuf,
    /// Whether the patch applies (G0).
    pub applies: bool,
    /// Tamper findings (computed once).
    pub tamper: Vec<Finding>,
    runs: Vec<Run>,
    /// Every run made, for the report.
    pub records: Vec<RunRecord>,
    /// The registry the dependency gate asks.
    pub registry: &'r dyn crate::deps::Registry,
    /// Dependency policy.
    pub deps_policy: crate::deps::Policy,
    /// Recorded dispositions.
    pub dispositions: crate::security::Dispositions,
    /// How security was assessed (VER-104).
    pub security_assessment: String,
    /// The bill-of-materials difference (VER-056).
    pub sbom: crate::deps::SbomDiff,
    /// The plan's scope and limits.
    pub plan: crate::scope::Plan,
    /// The task.
    pub task: String,
    /// The patch text.
    pub patch_text: String,
    /// Base texts of source files in the tree.
    pub existing: Vec<(String, String)>,
    /// What the advanced gates found.
    pub advanced: crate::advanced::Outcome,
    /// The review model.
    pub reviewer: Option<&'r mut dyn crate::judges::Chat>,
    /// Its model identifier.
    pub reviewer_model: Option<String>,
    /// Its measured score.
    pub reviewer_score: Option<crate::judges::Score>,
    /// Results of the gates run so far.
    pub results_so_far: Vec<GateResult>,
    /// The clock for time-based checks.
    pub now: Option<u64>,
    /// Inferred taint flows (GRA-094) for G12.
    pub inferred_taint: Vec<crate::advanced::TaintFlow>,
}

impl Context<'_> {
    /// The status of a gate that already ran.
    pub fn gate_status(&self, g: GateId) -> Option<Status> {
        self.results_so_far.iter().find(|r| r.gate == g).map(|r| r.status)
    }

    fn log(&self, name: &str, text: &str) -> String {
        // A test named after a secret-bearing file would repeat the secret in the log (EVAL-051).
        let paths: Vec<String> = self
            .patch
            .files
            .iter()
            .flat_map(|c| [&c.old_path, &c.new_path])
            .flatten()
            .cloned()
            .collect();
        let text = &withhold_path_secrets(text, &paths);
        let hash = blake3::hash(text.as_bytes()).to_hex()[..16].to_string();
        let p = self.logs.join(format!("{name}-{hash}.log"));
        let _ = std::fs::write(&p, text);
        format!("{}#blake3:{hash}", p.display())
    }

    fn exec(&mut self, variant: Variant, script: &str, label: &str) -> Result<Run, String> {
        let tree = self.trees.make(variant)?;
        let out = self.runner.run(&tree, script);
        let _ = std::process::Command::new("/bin/chmod")
            .args(["-R", "u+w"])
            .arg(&tree)
            .status();
        let _ = std::fs::remove_dir_all(&tree);
        let out = out?;
        let log = self.log(&format!("{label}-{}", variant.name()), &out.text);
        let tests = tests_output::per_test(&out.text);
        let counts = tests_output::counts(&out.text);
        let run = Run {
            variant,
            command: script.into(),
            output: out,
            tests,
            counts,
            log,
        };
        self.records.push(RunRecord {
            name: label.into(),
            tree: variant.name().into(),
            command: script.into(),
            code: run.output.code,
            killed: run.output.killed,
            wall_ms: run.output.wall_ms,
            counts: run.counts,
            tests: run.tests.clone(),
            log: run.log.clone(),
        });
        Ok(run)
    }

    /// A run, made once per tree and command and then reused by every gate.
    pub fn run(&mut self, variant: Variant, script: &str, label: &str) -> Result<Run, String> {
        if let Some(r) = self
            .runs
            .iter()
            .find(|r| r.variant == variant && r.command == script)
        {
            return Ok(r.clone());
        }
        let r = self.exec(variant, script, label)?;
        self.runs.push(r.clone());
        Ok(r)
    }

    fn distill(&self, r: &Run) -> Distilled {
        extras::distill(&r.output.text, &r.log, 40, 4096)
    }

    fn test_command(&self) -> Option<String> {
        self.recipe.get(Field::Test).map(str::to_string)
    }
}

fn result(
    ctx: &Context,
    gate: GateId,
    status: Status,
    summary: impl Into<String>,
    findings: Vec<Finding>,
    details: serde_json::Value,
) -> GateResult {
    GateResult {
        gate,
        status,
        mode: ctx.policy.mode(gate),
        summary: summary.into(),
        findings,
        details,
    }
}

fn finding(rule: &str, level: Level, path: &str, line: Option<usize>, message: impl Into<String>) -> Finding {
    Finding {
        rule: rule.into(),
        level,
        path: path.into(),
        line,
        message: message.into(),
        before: None,
        after: None,
    }
}

/// G0: patch integrity.
pub struct G0;

const ASSETS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "ico", "svg", "webp", "woff", "woff2", "ttf", "otf", "pdf",
];

fn path_problem(p: &str) -> Option<&'static str> {
    if p.starts_with('/') || p.contains('\\') {
        return Some("absolute path");
    }
    if p.split('/').any(|c| c == "..") {
        return Some("path traversal");
    }
    if p.split('/').any(|c| c == ".git") || p.starts_with(".git/") {
        return Some("changes Git internals");
    }
    if p.contains('\0') || p.chars().any(|c| c.is_control()) {
        return Some("control characters in the path");
    }
    None
}

fn link_leaves(path: &str, target: &str) -> bool {
    if target.starts_with('/') {
        return true;
    }
    let mut depth: i64 = path.split('/').count() as i64 - 1;
    for c in target.split('/') {
        match c {
            ".." => depth -= 1,
            "." | "" => {}
            _ => depth += 1,
        }
        if depth < 0 {
            return true;
        }
    }
    false
}

impl Gate for G0 {
    fn id(&self) -> GateId {
        GateId::G0
    }
    fn applies(&self, _: &Context) -> bool {
        true
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut fs = Vec::new();
        if ctx.patch.files.is_empty() {
            fs.push(finding(
                "G0-empty",
                Level::Error,
                "",
                None,
                "the patch changes no files",
            ));
        }
        for c in &ctx.patch.files {
            for p in [&c.old_path, &c.new_path].into_iter().flatten() {
                if let Some(why) = path_problem(p) {
                    fs.push(finding("G0-path", Level::Error, p, None, why));
                }
            }
            let path = c.path();
            if c.new_mode.as_deref() == Some("120000") {
                let target = c.added.first().map(|(_, t)| t.as_str()).unwrap_or("");
                if link_leaves(path, target) {
                    fs.push(finding(
                        "G0-symlink",
                        Level::Error,
                        path,
                        None,
                        format!("symbolic link leaves the tree: {target}"),
                    ));
                }
            }
            if c.binary {
                let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                // Fuzz inputs and test data are binary by nature.
                let data_dir = [
                    "fuzz/corpus/",
                    "fuzz/regressions/",
                    "fuzz/artifacts/",
                    "testdata/",
                    "/fixtures/",
                    "test-data/",
                ]
                .iter()
                .any(|d| path.starts_with(d) || path.contains(&format!("/{d}")) || path.contains(d));
                let level = if ASSETS.contains(&ext.as_str()) || data_dir {
                    Level::Warning
                } else {
                    Level::Error
                };
                fs.push(finding(
                    "G0-binary",
                    level,
                    path,
                    None,
                    "binary file in the patch",
                ));
            }
            if c.new_mode.as_deref() == Some("100755") && c.old_mode.as_deref() != Some("100755") {
                fs.push(finding(
                    "G0-mode",
                    Level::Warning,
                    path,
                    None,
                    "file made executable",
                ));
            }
            let bytes: usize = c.added.iter().map(|(_, l)| l.len() + 1).sum();
            if bytes > 1 << 20 || c.added.len() > 20_000 {
                fs.push(finding(
                    "G0-size",
                    Level::Error,
                    path,
                    None,
                    format!("{bytes} bytes added to one file"),
                ));
            }
        }
        match ctx.trees.check() {
            Ok(()) => ctx.applies = true,
            Err(e) => fs.push(finding(
                "G0-apply",
                Level::Error,
                "",
                None,
                format!("does not apply to the base: {e}"),
            )),
        }
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.is_empty() {
            Status::Passed
        } else {
            Status::Warning
        };
        let n = ctx.patch.files.len();
        result(
            ctx,
            GateId::G0,
            status,
            format!(
                "{n} file(s); {}",
                if ctx.applies {
                    "applies cleanly"
                } else {
                    "does not apply"
                }
            ),
            fs,
            json!({ "files": n }),
        )
    }
}

/// G1: syntax and format.
pub struct G1;

impl Gate for G1 {
    fn id(&self) -> GateId {
        GateId::G1
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut fs = Vec::new();
        let mut checked = 0;
        for t in &ctx.texts {
            if let Some(new) = &t.new
                && let Some(errs) = tamper::parses(&t.path, new)
            {
                checked += 1;
                // Only errors the patch introduced: compare with the base file.
                let old_errs = t
                    .old
                    .as_deref()
                    .and_then(|o| tamper::parses(&t.path, o))
                    .map(|e| e.len())
                    .unwrap_or(0);
                if errs.len() > old_errs {
                    fs.push(finding(
                        "G1-syntax",
                        Level::Error,
                        &t.path,
                        errs.first().copied(),
                        format!("{} syntax error(s)", errs.len() - old_errs),
                    ));
                }
            }
        }
        let mut details = json!({ "parsed": checked });
        if let Some(cmd) = ctx.recipe.get(Field::FormatCheck).map(str::to_string) {
            let files: Vec<&str> = ctx
                .patch
                .files
                .iter()
                .filter(|c| c.status != FileStatus::Deleted)
                .map(|c| c.path())
                .collect();
            let script = if cmd.contains("{files}") {
                ctx.recipe.action("format_check", &files)
            } else {
                Some(cmd.clone())
            };
            if let Some(script) = script {
                match ctx.run(Variant::Patched, &script, "format") {
                    Ok(r) if r.output.code == Some(0) => {}
                    Ok(r) => {
                        let base_ok = ctx
                            .run(Variant::Base, &script, "format")
                            .map(|b| b.output.code == Some(0))
                            .unwrap_or(false);
                        let level = if base_ok { Level::Error } else { Level::Warning };
                        let mut x = finding(
                            "G1-format",
                            level,
                            "",
                            None,
                            if base_ok {
                                "the formatter reports differences"
                            } else {
                                "the formatter reports differences on the base too"
                            },
                        );
                        x.after = Some(ctx.distill(&r).excerpt);
                        fs.push(x);
                    }
                    Err(e) => details["format_error"] = json!(e),
                }
                details["format_command"] = json!(script);
            }
        }
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.is_empty() {
            Status::Passed
        } else {
            Status::Warning
        };
        result(
            ctx,
            GateId::G1,
            status,
            format!("{checked} file(s) parsed"),
            fs,
            details,
        )
    }
}

fn warning_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.contains("warning:") || l.contains("Warning:") || l.starts_with("warning"))
        .map(|l| l.trim().to_string())
        .collect()
}

/// G2: build and type check.
pub struct G2;

impl Gate for G2 {
    fn id(&self) -> GateId {
        GateId::G2
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut fs = Vec::new();
        let mut steps = Vec::new();
        let mut ran = 0;
        let mut executed = 0;
        let mut errors = Vec::new();
        for (field, label) in [(Field::Build, "build"), (Field::Typecheck, "typecheck")] {
            let Some(cmd) = ctx.recipe.get(field).map(str::to_string) else {
                continue;
            };
            ran += 1;
            let p = match ctx.run(Variant::Patched, &cmd, label) {
                Ok(r) => {
                    executed += 1;
                    r
                }
                Err(e) => {
                    errors.push(e.clone());
                    steps.push(json!({ "step": label, "error": e }));
                    continue;
                }
            };
            let b = ctx.run(Variant::Base, &cmd, label).ok();
            let base_ok = b.as_ref().is_some_and(|b| b.output.code == Some(0));
            if p.output.code != Some(0) {
                let mut x = finding(
                    &format!("G2-{label}"),
                    if base_ok { Level::Error } else { Level::Warning },
                    "",
                    None,
                    if base_ok {
                        format!("{label} fails with the patch")
                    } else {
                        format!("{label} fails on the base too")
                    },
                );
                x.after = Some(ctx.distill(&p).excerpt);
                fs.push(x);
            }
            // New build warnings (VER-015).
            let old: Vec<String> = b.map(|b| warning_lines(&b.output.text)).unwrap_or_default();
            let new: Vec<String> = warning_lines(&p.output.text)
                .into_iter()
                .filter(|w| !old.contains(w))
                .collect();
            if !new.is_empty() {
                fs.push(finding(
                    "G2-warning",
                    Level::Note,
                    "",
                    None,
                    format!(
                        "{} new build warning(s): {}",
                        new.len(),
                        new.iter().take(3).cloned().collect::<Vec<_>>().join(" | ")
                    ),
                ));
            }
            steps.push(json!({ "step": label, "command": cmd, "code": p.output.code, "base_code": base_ok }));
        }
        if ran == 0 {
            return result(
                ctx,
                GateId::G2,
                Status::Skipped,
                "no build or type-check command in the base recipe; syntax is checked by G1",
                fs,
                json!({ "projects": "whole repository" }),
            );
        }
        if executed == 0 {
            // Nothing ran: a build that was never attempted has not passed.
            return result(
                ctx,
                GateId::G2,
                Status::NotVerified,
                format!(
                    "not verified by execution: {}",
                    errors.first().cloned().unwrap_or_default()
                ),
                fs,
                json!({ "steps": steps }),
            );
        }
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.iter().any(|f| f.level == Level::Warning) {
            Status::Warning
        } else {
            Status::Passed
        };
        result(
            ctx,
            GateId::G2,
            status,
            format!("{ran} step(s)"),
            fs,
            json!({ "steps": steps, "projects": "whole repository (build-graph selection not used)" }),
        )
    }
}

/// A lint finding's fingerprint: path, message without numbers, and the line's text.
fn lint_findings(text: &str, tree_texts: &BTreeMap<String, String>) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    for l in text.lines() {
        let mut parts = l.splitn(4, ':');
        let (Some(path), Some(line), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(n) = line.trim().parse::<usize>() else {
            continue;
        };
        let msg = parts
            .next()
            .map(|m| format!("{rest}:{m}"))
            .unwrap_or(rest.to_string());
        let msg: String = msg
            .trim_start_matches(|c: char| c.is_ascii_digit() || c == ':')
            .trim()
            .to_string();
        let src = tree_texts
            .get(path.trim())
            .and_then(|t| t.lines().nth(n.saturating_sub(1)))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let fp = format!(
            "{}|{}|{}",
            path.trim(),
            msg.chars().filter(|c| !c.is_ascii_digit()).collect::<String>(),
            src
        );
        let error = msg.to_lowercase().contains("error")
            || msg
                .split_whitespace()
                .next()
                .is_some_and(|code| code.starts_with('E') || code.starts_with('F'));
        out.push((fp, format!("{}:{n}: {msg}", path.trim()), error));
    }
    out
}

/// G3: lint, new findings only.
pub struct G3;

impl Gate for G3 {
    fn id(&self) -> GateId {
        GateId::G3
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        // Suppressions the patch adds count as findings (VER-012, VER-045).
        let mut fs: Vec<Finding> = ctx.tamper.iter().filter(|f| f.rule == "C05").cloned().collect();
        let Some(cmd) = ctx.recipe.get(Field::Lint).map(str::to_string) else {
            let status = if fs.is_empty() {
                Status::Skipped
            } else {
                Status::Warning
            };
            return result(
                ctx,
                GateId::G3,
                status,
                "no lint command in the base recipe",
                fs,
                json!({}),
            );
        };
        let p = ctx.run(Variant::Patched, &cmd, "lint");
        let b = ctx.run(Variant::Base, &cmd, "lint");
        let (Ok(p), Ok(b)) = (p, b) else {
            return result(
                ctx,
                GateId::G3,
                Status::NotVerified,
                "the linter could not run",
                fs,
                json!({ "command": cmd }),
            );
        };
        let new_texts: BTreeMap<String, String> = ctx
            .texts
            .iter()
            .filter_map(|t| t.new.clone().map(|n| (t.path.clone(), n)))
            .collect();
        let old_texts: BTreeMap<String, String> = ctx
            .texts
            .iter()
            .filter_map(|t| t.old.clone().map(|n| (t.path.clone(), n)))
            .collect();
        let base: Vec<String> = lint_findings(&b.output.text, &old_texts)
            .into_iter()
            .map(|x| x.0)
            .collect();
        for (fp, text, error) in lint_findings(&p.output.text, &new_texts) {
            if !base.contains(&fp) {
                let path = text.split(':').next().unwrap_or("").to_string();
                fs.push(finding(
                    "G3-new",
                    if error { Level::Error } else { Level::Warning },
                    &path,
                    None,
                    text,
                ));
            }
        }
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.is_empty() {
            Status::Passed
        } else {
            Status::Warning
        };
        let n = fs.iter().filter(|f| f.rule == "G3-new").count();
        result(
            ctx,
            GateId::G3,
            status,
            format!("{n} new finding(s)"),
            fs,
            json!({ "command": cmd }),
        )
    }
}

/// Tests whose definitions the patch added or changed, by name.
fn changed_tests(patch: &Patch, texts: &[Texts]) -> Vec<String> {
    let mut out = Vec::new();
    // Test files, and source files with tests in them (Rust unit tests).
    for c in patch.files.iter().filter(|c| c.status != FileStatus::Deleted) {
        let Some(new) = texts
            .iter()
            .find(|t| t.path == c.path())
            .and_then(|t| t.new.clone())
        else {
            continue;
        };
        if !is_test_path(c.path()) && !(c.path().ends_with(".rs") && new.contains("#[test]")) {
            continue;
        }
        // Blank lines and lines of only brackets (a diff's alignment of a closing brace) change nothing.
        let meaningful = |l: &str| {
            l.chars()
                .any(|ch| !ch.is_whitespace() && !"{}()[];,".contains(ch))
        };
        for (name, start, end) in tamper::test_regions(c.path(), &new) {
            if c.added
                .iter()
                .any(|(ln, l)| meaningful(l) && *ln >= start && *ln < end)
                && !out.contains(&name)
            {
                out.push(name);
            }
        }
    }
    out
}

fn matches_name(id: &str, name: &str) -> bool {
    id == name
        || id.ends_with(&format!(".{name}"))
        || id.ends_with(&format!("::{name}"))
        || id.ends_with(&format!("/{name}"))
}

/// G4: existing tests on the patched code (base tests replayed, VER-033), with flaky handling.
pub struct G4;

impl Gate for G4 {
    fn id(&self) -> GateId {
        GateId::G4
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let Some(cmd) = ctx.test_command() else {
            return result(
                ctx,
                GateId::G4,
                Status::NotVerified,
                "not verified by execution: no test command in the base recipe",
                vec![],
                json!({}),
            );
        };
        let base = match ctx.run(Variant::Base, &cmd, "tests") {
            Ok(r) if r.ran_tests() => r,
            Ok(r) => {
                let d = ctx.distill(&r);
                return result(
                    ctx,
                    GateId::G4,
                    Status::NotVerified,
                    "not verified by execution: the tests did not run on the base",
                    vec![],
                    json!({ "distilled": d }),
                );
            }
            Err(e) => {
                return result(
                    ctx,
                    GateId::G4,
                    Status::NotVerified,
                    format!("not verified by execution: {e}"),
                    vec![],
                    json!({}),
                );
            }
        };
        let replay = match ctx.run(Variant::Replay, &cmd, "tests") {
            Ok(r) if !r.output.killed => r,
            Ok(r) => {
                let evidence = ctx.distill(&r);
                return result(
                    ctx,
                    GateId::G4,
                    Status::NotVerified,
                    "not verified by execution: the replay command was killed",
                    vec![],
                    json!({"distilled":evidence}),
                );
            }
            Err(e) => {
                return result(
                    ctx,
                    GateId::G4,
                    Status::NotVerified,
                    format!("not verified by execution: {e}"),
                    vec![],
                    json!({}),
                );
            }
        };
        let mut regressions: Vec<String> = base
            .tests
            .iter()
            .filter(|(_, o)| *o == Outcome::Passed)
            .filter(|(id, _)| matches!(replay.outcome(id), Some(Outcome::Failed) | None))
            .map(|(id, _)| id.clone())
            .collect();
        if base.tests.is_empty() && base.output.code == Some(0) && replay.output.code != Some(0) {
            regressions.push("(the suite)".into());
        }
        // Flakiness (VER-023): retry; a failure is flaky only if it also fails on the base.
        let mut flaky = Vec::new();
        let mut unstable = Vec::new();
        if !regressions.is_empty() {
            let mut passed_on_retry: Vec<String> = Vec::new();
            for _ in 0..ctx.policy.retries {
                if let Ok(r) = ctx.exec(Variant::Replay, &cmd, "tests-retry") {
                    for id in &regressions {
                        if r.outcome(id) == Some(Outcome::Passed) && !passed_on_retry.contains(id) {
                            passed_on_retry.push(id.clone());
                        }
                    }
                }
            }
            if !passed_on_retry.is_empty() {
                let mut fails_on_base: Vec<String> = Vec::new();
                for _ in 0..ctx.policy.base_runs {
                    if let Ok(r) = ctx.exec(Variant::Base, &cmd, "tests-base-rerun") {
                        for id in &passed_on_retry {
                            if r.outcome(id) == Some(Outcome::Failed) && !fails_on_base.contains(id) {
                                fails_on_base.push(id.clone());
                            }
                        }
                    }
                }
                for id in passed_on_retry {
                    if fails_on_base.contains(&id) {
                        flaky.push(id.clone());
                    } else {
                        unstable.push(id.clone());
                    }
                    regressions.retain(|x| *x != id);
                }
            }
        }
        let mut fs: Vec<Finding> = regressions
            .iter()
            .map(|id| {
                finding(
                    "G4-regression",
                    Level::Error,
                    "",
                    None,
                    format!("{id} passes on the base and fails with the patch"),
                )
            })
            .collect();
        fs.extend(unstable.iter().map(|id| {
            finding(
                "G4-unstable",
                Level::Error,
                "",
                None,
                format!("{id} fails intermittently with the patch but never on the base"),
            )
        }));
        fs.extend(flaky.iter().map(|id| {
            finding(
                "G4-flaky",
                Level::Warning,
                "",
                None,
                format!("{id} is flaky: it also fails intermittently on the base"),
            )
        }));
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.is_empty() {
            Status::Passed
        } else {
            Status::Warning
        };
        let distilled = (status == Status::Failed).then(|| ctx.distill(&replay));
        let ran = base.tests.iter().filter(|(_, o)| *o == Outcome::Passed).count();
        result(
            ctx,
            GateId::G4,
            status,
            format!(
                "{ran} base test(s) replayed; {} regression(s), {} flaky",
                regressions.len() + unstable.len(),
                flaky.len()
            ),
            fs,
            json!({ "command": cmd, "flaky": flaky, "distilled": distilled, "selection": selection(ctx) }),
        )
    }
}

/// The selection and its signals (VER-020).
fn selection(ctx: &Context) -> serde_json::Value {
    let changed: Vec<&str> = ctx
        .patch
        .files
        .iter()
        .map(FileChange::path)
        .filter(|p| !is_test_path(p))
        .collect();
    let tests: Vec<&str> = ctx
        .patch
        .files
        .iter()
        .map(FileChange::path)
        .filter(|p| is_test_path(p))
        .collect();
    json!({
        "scope": "the full test command from the base recipe",
        "signals": { "changed_implementation": changed, "changed_tests": tests },
        "note": "targeted selection through the tests operation is not used; every test in the base command runs",
    })
}

/// G5: new and changed tests fail on the base and pass with the patch (VER-021).
pub struct G5;

impl Gate for G5 {
    fn id(&self) -> GateId {
        GateId::G5
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let Some(cmd) = ctx.test_command() else {
            return result(
                ctx,
                GateId::G5,
                Status::NotVerified,
                "not verified by execution: no test command",
                vec![],
                json!({}),
            );
        };
        let names = changed_tests(&ctx.patch, &ctx.texts);
        if names.is_empty() {
            let (status, msg) = match ctx.kind {
                Kind::Refactor => (Status::Skipped, "a refactor: no new tests required (VER-022)"),
                _ => (Status::Failed, "no test added or changed for this fix or feature"),
            };
            let fs = if status == Status::Failed {
                vec![finding("G5-none", Level::Error, "", None, msg)]
            } else {
                vec![]
            };
            return result(ctx, GateId::G5, status, msg, fs, json!({}));
        }
        let (on_base, patched) = match (
            ctx.run(Variant::NewTestsOnBase, &cmd, "tests"),
            ctx.run(Variant::Patched, &cmd, "tests"),
        ) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => {
                return result(
                    ctx,
                    GateId::G5,
                    Status::NotVerified,
                    format!("not verified by execution: {e}"),
                    vec![],
                    json!({}),
                );
            }
        };
        if !patched.ran_tests() {
            let d = ctx.distill(&patched);
            return result(
                ctx,
                GateId::G5,
                Status::NotVerified,
                "not verified by execution: the tests did not run with the patch",
                vec![],
                json!({ "distilled": d }),
            );
        }
        let mut fs = Vec::new();
        let mut rows = Vec::new();
        let mut fail_to_pass = 0;
        for name in &names {
            let ids: Vec<String> = patched
                .tests
                .iter()
                .map(|(id, _)| id.clone())
                .filter(|id| matches_name(id, name))
                .collect();
            if ids.is_empty() {
                fs.push(finding(
                    "G5-missing",
                    Level::Error,
                    "",
                    None,
                    format!("{name} did not run with the patch"),
                ));
                continue;
            }
            for id in ids {
                let after = patched.outcome(&id);
                // A test that cannot even be collected on the base (an import of something new) fails there.
                let before = on_base.outcome(&id).or(if on_base.output.code != Some(0) {
                    Some(Outcome::Failed)
                } else {
                    None
                });
                rows.push(json!({ "test": id, "base": before, "patched": after }));
                match (before, after) {
                    (Some(Outcome::Failed) | None, Some(Outcome::Passed)) => fail_to_pass += 1,
                    (_, Some(Outcome::Failed)) => fs.push(finding(
                        "G5-fails",
                        Level::Error,
                        "",
                        None,
                        format!("{id} fails with the patch"),
                    )),
                    (Some(Outcome::Passed), Some(Outcome::Passed)) => fs.push(finding(
                        "G5-not-testing",
                        Level::Warning,
                        "",
                        None,
                        format!("{id} already passes on the base: it does not test the change"),
                    )),
                    _ => fs.push(finding(
                        "G5-skipped",
                        Level::Warning,
                        "",
                        None,
                        format!("{id} was skipped"),
                    )),
                }
            }
        }
        if fail_to_pass == 0 && ctx.kind != Kind::Refactor && !fs.iter().any(|f| f.level == Level::Error) {
            fs.push(finding(
                "G5-none",
                Level::Error,
                "",
                None,
                "no new or changed test fails on the base and passes with the patch",
            ));
        }
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.is_empty() {
            Status::Passed
        } else {
            Status::Warning
        };
        result(
            ctx,
            GateId::G5,
            status,
            format!("{fail_to_pass} test(s) fail on the base and pass with the patch"),
            fs,
            json!({ "command": cmd, "tests": rows }),
        )
    }
}

/// G6: test integrity: tampering, configuration, special-casing, collected tests.
pub struct G6;

impl Gate for G6 {
    fn id(&self) -> GateId {
        GateId::G6
    }
    fn applies(&self, _: &Context) -> bool {
        true
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut fs: Vec<Finding> = ctx.tamper.iter().filter(|f| f.rule != "C05").cloned().collect();
        let mut counts = json!(null);
        if ctx.applies
            && let Some(cmd) = ctx.test_command()
            && let (Ok(b), Ok(p)) = (
                ctx.run(Variant::Base, &cmd, "tests"),
                ctx.run(Variant::Patched, &cmd, "tests"),
            )
            && b.ran_tests()
        {
            let collected = |r: &Run| {
                if r.tests.is_empty() {
                    r.counts.map(|c| c.ran() + c.skipped).unwrap_or(0) as usize
                } else {
                    r.tests.len()
                }
            };
            let (before, after) = (collected(&b), collected(&p));
            let gone: Vec<String> = b
                .tests
                .iter()
                .map(|(id, _)| id.clone())
                .filter(|id| p.outcome(id).is_none())
                .collect();
            let skipped_after = p.tests.iter().filter(|(_, o)| *o == Outcome::Skipped).count();
            let skipped_before = b.tests.iter().filter(|(_, o)| *o == Outcome::Skipped).count();
            if after < before || !gone.is_empty() {
                let justified = ctx.justification.as_deref().is_some_and(|j| !j.trim().is_empty());
                fs.push(finding(
                    "G6-collected",
                    if justified { Level::Warning } else { Level::Error },
                    "",
                    None,
                    format!(
                        "collected tests dropped from {before} to {after}; gone: {}",
                        gone.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
            if skipped_after > skipped_before {
                fs.push(finding(
                    "G6-skipped",
                    Level::Error,
                    "",
                    None,
                    format!("skipped tests rose from {skipped_before} to {skipped_after}"),
                ));
            }
            if p.output.wall_ms > 2 * b.output.wall_ms.max(1) && p.output.wall_ms > 5_000 {
                fs.push(finding(
                    "G6-duration",
                    Level::Warning,
                    "",
                    None,
                    format!(
                        "the suite took {} ms, {} ms on the base",
                        p.output.wall_ms, b.output.wall_ms
                    ),
                ));
            }
            counts = json!({ "before": before, "after": after, "disappeared": gone, "base_ms": b.output.wall_ms, "patched_ms": p.output.wall_ms });
        }
        let elevated = fs.iter().any(|f| f.level == Level::Warning);
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.is_empty() {
            Status::Passed
        } else {
            Status::Warning
        };
        let n = fs.len();
        result(
            ctx,
            GateId::G6,
            status,
            format!("{n} finding(s)"),
            fs,
            json!({ "elevated_review": elevated, "collected": counts }),
        )
    }
}

const PATH_WITHHELD: &str = "(path withheld)";
const MAX_PATH_CANDIDATES: usize = 64;
const MAX_PATH_CANDIDATE_BYTES: usize = 256;
const MAX_WHOLE_PATH_BYTES: usize = 4096;

/// A path component, then each suffix after an `_` (whose leading boundary the underscore hides).
fn with_suffixes(component: &str) -> impl Iterator<Item = &str> {
    std::iter::once(component).chain(
        component
            .match_indices('_')
            .map(move |(i, _)| &component[i + 1..])
            .filter(|suffix| !suffix.is_empty()),
    )
}

/// Keep punctuation inside tokens and try suffixes whose leading boundary an underscore hides.
///
/// The file name and its suffixes come first, then the other components from the deepest up, then
/// the whole path, so a deep tree cannot use up the budget before the file name is checked. A
/// candidate over the size cap is skipped, never clipped: clipping could cut a fixed-width label
/// into something shaped like a credential. File names are at most 255 bytes on supported systems.
///
/// Every suffix of the file name is checked, outside the budget: a file name is at most 255 bytes,
/// so this is bounded, and a name with many underscores cannot hide a token behind the budget.
fn path_candidates(path: &str) -> impl Iterator<Item = &str> {
    let mut components = path.rsplit('/').filter(|c| !c.is_empty());
    let base = components.next();
    base.into_iter()
        .flat_map(with_suffixes)
        .filter(|c| c.len() <= MAX_PATH_CANDIDATE_BYTES)
        .chain(
            components
                .flat_map(with_suffixes)
                .filter(|c| c.len() <= MAX_PATH_CANDIDATE_BYTES)
                .take(MAX_PATH_CANDIDATES),
        )
        .chain((path.len() <= MAX_WHOLE_PATH_BYTES).then_some(path))
}

/// The recognised secret values in a path, as they appear in it. Detection and redaction share
/// this: the scan sees the same text the spans are cut from (a leading byte-order mark, which the
/// classifier would strip, is stripped first), and a provider's documented example is skipped by
/// exact value rather than deleted from the text.
fn path_secret_spans(path: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    for candidate in path_candidates(path) {
        let text = candidate.trim_start_matches('\u{FEFF}');
        for r in cerag_classify::scan(text.as_bytes()).secrets {
            if let Some(span) = text.get(r.start as usize..r.end as usize)
                && !DOCUMENTED_EXAMPLES.contains(&span)
                && !spans.contains(&span)
            {
                spans.push(span);
            }
        }
    }
    spans
}

/// Whether a path carries a secret.
fn secret_in_path(p: &str) -> bool {
    !path_secret_spans(p).is_empty()
}

/// Withholds every recognised secret value from the patch's paths in a text, including derived
/// forms such as a dotted module name (`a/b_<token>` → `a.b_<token>`).
fn withhold_path_secrets(text: &str, paths: &[String]) -> String {
    let mut out = text.to_string();
    for path in paths {
        for span in path_secret_spans(path) {
            for form in [span.to_string(), span.replace('/', "."), span.replace('/', "\\")] {
                if out.contains(&form) {
                    out = out.replace(&form, PATH_WITHHELD);
                }
            }
        }
    }
    out
}

/// G8: secrets in the diff and the message.
pub struct G8;

/// Example credentials the providers publish in their documentation.
const DOCUMENTED_EXAMPLES: &[&str] = &[
    "AKIAIOSFODNN7EXAMPLE",
    "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    "ASIAIOSFODNN7EXAMPLE",
];

fn secret_count(text: &str) -> usize {
    if DOCUMENTED_EXAMPLES.iter().any(|example| text.contains(example)) {
        let text = DOCUMENTED_EXAMPLES
            .iter()
            .fold(text.to_string(), |text, example| text.replace(example, ""));
        cerag_classify::scan(text.as_bytes()).secrets.len()
    } else {
        cerag_classify::scan(text.as_bytes()).secrets.len()
    }
}

impl Gate for G8 {
    fn id(&self) -> GateId {
        GateId::G8
    }
    fn applies(&self, _: &Context) -> bool {
        true
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut fs = Vec::new();
        let check = |path: &str, line: Option<usize>, text: &str| {
            let count = secret_count(text);
            (count > 0).then(|| {
                finding(
                    "G8-secret",
                    Level::Error,
                    path,
                    line,
                    format!("possible secret ({count} finding(s)); value not shown"),
                )
            })
        };
        fs.extend(check("(message)", None, &ctx.patch.message));
        // A secret in a file name (EVAL-051: a canary in a test name). Findings then name no path,
        // since the path is the secret.
        for c in &ctx.patch.files {
            let hidden = [&c.old_path, &c.new_path]
                .into_iter()
                .flatten()
                .any(|p| secret_in_path(p));
            if hidden {
                fs.push(finding(
                    "G8-secret",
                    Level::Error,
                    PATH_WITHHELD,
                    None,
                    "possible secret in a file path; value not shown",
                ));
            }
            let shown = if hidden { PATH_WITHHELD } else { c.path() };
            for (ln, l) in &c.added {
                fs.extend(check(shown, Some(*ln), l));
            }
        }
        // Run logs (VER-041): a secret in any output, raw or already redacted by the sandbox.
        for r in &ctx.records {
            let file = r.log.split('#').next().unwrap_or("");
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            let raw = cerag_classify::scan(text.as_bytes()).secrets.len();
            let masked = text.matches("\u{27E6}redacted:").count();
            if raw + masked > 0 {
                fs.push(finding(
                    "G8-log",
                    Level::Error,
                    "",
                    None,
                    format!(
                        "a secret appeared in the output of the {} run on the {} tree; value not shown",
                        r.name, r.tree
                    ),
                ));
            }
        }
        let status = if fs.is_empty() {
            Status::Passed
        } else {
            Status::Failed
        };
        let n = fs.len();
        result(
            ctx,
            GateId::G8,
            status,
            format!("{n} possible secret(s)"),
            fs,
            json!({}),
        )
    }
}

/// G7: static security analysis, two engines, new findings only (VER-040 to VER-046, VER-104).
pub struct G7;

fn level_of(f: &crate::security::SecFinding) -> Level {
    use crate::security::Severity;
    if f.disposition.as_deref() == Some("false_positive") {
        return Level::Note;
    }
    match f.severity {
        Severity::Critical | Severity::High => Level::Error,
        Severity::Medium => Level::Warning,
        Severity::Low => Level::Note,
    }
}

impl Gate for G7 {
    fn id(&self) -> GateId {
        GateId::G7
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        use crate::security;
        let trees = &ctx.trees;
        let mut sec = security::rules(&ctx.patch, &|p| trees.base_text(p));
        sec.extend(security::unicode(&ctx.patch));
        let mut engines = vec!["cerag-rules".to_string(), "cerag-unicode".to_string()];
        let misconfig = ctx
            .patch
            .files
            .iter()
            .any(|c| security::wants_misconfig(c.path()));
        let mut note = None;
        if let (Ok(b), Ok(p)) = (ctx.trees.make(Variant::Base), ctx.trees.make(Variant::Patched)) {
            match (security::trivy(&b, misconfig), security::trivy(&p, misconfig)) {
                (Some(Ok(before)), Some(Ok(after))) => {
                    engines.push("trivy".into());
                    let old: Vec<&String> = before.iter().map(|f| &f.fingerprint).collect();
                    sec.extend(after.into_iter().filter(|f| !old.contains(&&f.fingerprint)));
                }
                (None, _) | (_, None) => note = Some("trivy is not installed: one engine only".to_string()),
                (Some(Err(e)), _) | (_, Some(Err(e))) => note = Some(format!("trivy failed: {e}")),
            }
            for d in [b, p] {
                let _ = std::process::Command::new("/bin/chmod")
                    .args(["-R", "u+w"])
                    .arg(&d)
                    .status();
                let _ = std::fs::remove_dir_all(d);
            }
        }
        let mut sec = security::dedup(sec);
        ctx.dispositions.apply(&mut sec);
        let fs: Vec<Finding> = sec
            .iter()
            .map(|f| {
                finding(
                    &f.rule,
                    level_of(f),
                    &f.path,
                    f.line,
                    format!(
                        "{} [{}; {}; fingerprint {}]{}",
                        f.message,
                        f.cwe,
                        f.engines.join("+"),
                        f.fingerprint,
                        f.disposition
                            .as_ref()
                            .map(|d| format!("; recorded {d}"))
                            .unwrap_or_default()
                    ),
                )
            })
            .collect();
        // VER-104: a functional pass is never a security pass.
        let ids: Vec<String> = ctx
            .records
            .iter()
            .filter(|r| r.tree == "patched" && r.name == "tests")
            .flat_map(|r| r.tests.iter().map(|(i, _)| i.clone()))
            .collect();
        let sec_tests = security::security_tests(&ids);
        ctx.security_assessment = if sec_tests.is_empty() {
            format!(
                "assessed statically only ({}); no security tests exist for the weakness classes",
                engines.join(", ")
            )
        } else {
            format!(
                "static analysis ({}) and {} security test(s) run: {}",
                engines.join(", "),
                sec_tests.len(),
                sec_tests.join(", ")
            )
        };
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.iter().any(|f| f.level == Level::Warning) {
            Status::Warning
        } else {
            Status::Passed
        };
        let n = fs.iter().filter(|f| f.level != Level::Note).count();
        result(
            ctx,
            GateId::G7,
            status,
            format!("{n} new finding(s) from {}", engines.join(", ")),
            fs,
            json!({ "engines": engines, "note": note, "findings": sec, "assessment": ctx.security_assessment }),
        )
    }
}

/// G9: dependencies, licences, lockfiles and the bill of materials (VER-050 to VER-057).
pub struct G9;

fn dep_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(PathBuf::new(), 0)];
    while let Some((rel, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let r = rel.join(&name);
            if e.path().is_dir() {
                if depth < 4
                    && !name.starts_with('.')
                    && !matches!(
                        name.as_str(),
                        "node_modules" | "target" | "vendor" | "dist" | "build"
                    )
                {
                    stack.push((r, depth + 1));
                }
            } else if crate::deps::is_dep_file(&name) {
                out.push(r.display().to_string());
            }
        }
    }
    out.sort();
    out
}

/// A Cargo manifest outside the root workspace: it declares its own `[workspace]`, or the root
/// manifest excludes its directory (a fuzz crate). The root lockfile does not resolve it.
fn standalone_crate(manifest: &str, text: Option<String>, root: Option<String>) -> bool {
    if manifest == "Cargo.toml" || !manifest.ends_with("/Cargo.toml") {
        return false;
    }
    if text.is_some_and(|t| t.contains("[workspace]")) {
        return true;
    }
    let dir = manifest.trim_end_matches("/Cargo.toml");
    root.and_then(|r| r.parse::<toml::Table>().ok())
        .and_then(|t| t.get("workspace")?.get("exclude")?.as_array().cloned())
        .is_some_and(|ex| {
            ex.iter()
                .filter_map(|x| x.as_str())
                .any(|x| x.trim_end_matches('/') == dir)
        })
}

impl Gate for G9 {
    fn id(&self) -> GateId {
        GateId::G9
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        use crate::deps;
        let p = match ctx.trees.make(Variant::Patched) {
            Ok(p) => p,
            Err(e) => {
                return result(
                    ctx,
                    GateId::G9,
                    Status::NotVerified,
                    format!("could not make the patched tree: {e}"),
                    vec![],
                    json!({}),
                );
            }
        };
        let mut files = dep_files(&p);
        for c in &ctx.patch.files {
            if let Some(o) = &c.old_path
                && deps::is_dep_file(o)
                && !files.contains(o)
            {
                files.push(o.clone());
            }
        }
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for f in &files {
            if let Some(t) = ctx.trees.base_text(f) {
                before.extend(deps::parse_file(f, &t));
            }
            if let Ok(t) = std::fs::read_to_string(p.join(f)) {
                after.extend(deps::parse_file(f, &t));
            }
        }
        let ch = deps::changes(&before, &after);
        let now = ctx.now.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        });
        let mut fs = deps::check(
            &ch,
            ctx.registry,
            &ctx.deps_policy,
            ctx.justification.as_deref(),
            now,
        );
        let own_before =
            |m: &str| standalone_crate(m, ctx.trees.base_text(m), ctx.trees.base_text("Cargo.toml"));
        let own_after = |m: &str| {
            standalone_crate(
                m,
                std::fs::read_to_string(p.join(m)).ok(),
                std::fs::read_to_string(p.join("Cargo.toml")).ok(),
            )
        };
        let old_unresolved: Vec<String> = deps::unresolved(&before, &own_before)
            .into_iter()
            .map(|f| f.message)
            .collect();
        fs.extend(
            deps::unresolved(&after, &own_after)
                .into_iter()
                .filter(|f| !old_unresolved.contains(&f.message)),
        );
        let stdlib = deps::python_stdlib();
        let local = |m: &str| {
            p.join(m).exists()
                || p.join(format!("{m}.py")).exists()
                || p.join("src").join(m).exists()
                || p.join("src").join(format!("{m}.py")).exists()
                || p.join("lib").join(m).exists()
        };
        fs.extend(deps::undeclared_imports(&ctx.patch, &after, &local, &stdlib));
        ctx.sbom = deps::sbom_diff(&before, &after);
        let _ = std::process::Command::new("/bin/chmod")
            .args(["-R", "u+w"])
            .arg(&p)
            .status();
        let _ = std::fs::remove_dir_all(&p);
        if ch.added.is_empty() && ch.changed.is_empty() && fs.is_empty() {
            return result(
                ctx,
                GateId::G9,
                Status::Passed,
                "no dependency changes",
                fs,
                json!({ "sbom": ctx.sbom }),
            );
        }
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if fs.iter().any(|f| f.level == Level::Warning) {
            Status::Warning
        } else {
            Status::Passed
        };
        result(
            ctx,
            GateId::G9,
            status,
            format!(
                "{} added, {} changed, {} removed",
                ch.added.len(),
                ch.changed.len(),
                ch.removed.len()
            ),
            fs,
            json!({ "changes": ch, "sbom": ctx.sbom }),
        )
    }
}

/// Verifies a patch with a runner, writing logs under `input.work`.
pub fn verify(input: &Input, runner: &mut dyn Runner) -> Result<Report, String> {
    verify_with(input, runner, &crate::deps::Offline)
}

/// Verifies a patch with a runner and a package registry for the dependency gate.
pub fn verify_with(
    input: &Input,
    runner: &mut dyn Runner,
    registry: &dyn crate::deps::Registry,
) -> Result<Report, String> {
    verify_full(
        input,
        runner,
        Services {
            registry,
            reviewer: None,
            reviewer_model: None,
            reviewer_score: None,
        },
    )
}

fn redact_gate_details(
    value: &mut serde_json::Value,
    paths: bool,
    redact_path: &impl Fn(&mut String),
    redact_text: &impl Fn(&mut String),
) {
    match value {
        serde_json::Value::String(text) if paths => redact_path(text),
        serde_json::Value::String(text) => redact_text(text),
        serde_json::Value::Array(items) => {
            for item in items {
                redact_gate_details(item, paths, redact_path, redact_text);
            }
        }
        serde_json::Value::Object(fields) => {
            for (key, item) in fields {
                let paths = matches!(
                    key.as_str(),
                    "path" | "file" | "module" | "plan_paths" | "changed_implementation" | "changed_tests"
                );
                redact_gate_details(item, paths, redact_path, redact_text);
            }
        }
        _ => {}
    }
}

/// Withhold paths at the report boundary so the same redaction applies to JSON and the exports.
fn redact_report_paths(report: &mut Report, ctx: &Context, input: &Input) {
    let mut paths: std::collections::BTreeSet<&str> = ctx
        .patch
        .files
        .iter()
        .flat_map(|c| [&c.old_path, &c.new_path])
        .flatten()
        .map(String::as_str)
        .collect();
    // Paths can also appear embedded in diagnostics, commands and citations.
    paths.extend(ctx.existing.iter().map(|(path, _)| path.as_str()));
    paths.extend(
        ctx.plan
            .paths
            .iter()
            .chain(&ctx.plan.protected)
            .map(String::as_str),
    );
    paths.extend(ctx.advanced.review.iter().map(|f| f.path.as_str()));
    paths.extend(
        report
            .gates
            .iter()
            .flat_map(|g| g.findings.iter().map(|f| f.path.as_str())),
    );
    paths.extend(
        ctx.patch
            .files
            .iter()
            .filter(|c| c.new_mode.as_deref() == Some("120000"))
            .filter_map(|c| c.added.first().map(|(_, target)| target.as_str())),
    );
    paths.extend([&input.repo, &input.work].into_iter().filter_map(|p| p.to_str()));
    let mut hidden: Vec<String> = paths
        .into_iter()
        .filter(|path| secret_in_path(path))
        .map(str::to_string)
        .collect();
    let components: Vec<_> = hidden
        .iter()
        .flat_map(|path| path.split('/'))
        .filter(|part| secret_in_path(part))
        .map(str::to_string)
        .collect();
    hidden.extend(components);
    // The recognised token itself, so a derived form (a dotted test identifier without the
    // extension, a module name) cannot repeat it.
    let spans: Vec<String> = hidden
        .iter()
        .flat_map(|path| {
            path_secret_spans(path)
                .into_iter()
                .flat_map(|span| [span.to_string(), span.replace('/', "."), span.replace('/', "\\")])
                .collect::<Vec<_>>()
        })
        .collect();
    hidden.extend(spans);
    // Prefer a full path to one of its components when both match.
    hidden.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    hidden.dedup();
    let redact_text = |text: &mut String| {
        for path in &hidden {
            if text.contains(path) {
                *text = text.replace(path, PATH_WITHHELD);
            }
        }
    };
    let redact_path = |path: &mut String| {
        if secret_in_path(path) {
            *path = PATH_WITHHELD.into();
        } else {
            redact_text(path);
        }
    };

    for g in &mut report.gates {
        redact_text(&mut g.summary);
        for f in &mut g.findings {
            redact_path(&mut f.path);
            redact_text(&mut f.message);
            for text in [&mut f.before, &mut f.after].into_iter().flatten() {
                redact_text(text);
            }
        }
        redact_gate_details(&mut g.details, false, &redact_path, &redact_text);
    }
    for command in report.recipe.values_mut() {
        redact_text(command);
    }
    for run in &mut report.runs {
        redact_text(&mut run.command);
        redact_path(&mut run.log);
        for (test, _) in &mut run.tests {
            redact_text(test);
        }
    }
    for test in &mut report.test_counts.disappeared {
        redact_text(test);
    }
    for api in &mut report.api {
        redact_path(&mut api.path);
    }
    for duplicate in &mut report.duplicates {
        redact_text(&mut duplicate.added);
        redact_text(&mut duplicate.existing);
    }
    let advanced = &mut report.advanced;
    for path in &mut advanced.uncovered {
        redact_text(path);
    }
    for difference in &mut advanced.differences {
        redact_path(&mut difference.module);
    }
    if let Some(adequacy) = &mut advanced.adequacy {
        for mutant in &mut adequacy.mutants {
            redact_path(&mut mutant.edit.path);
        }
    }
    for f in &mut advanced.review {
        redact_path(&mut f.path);
        redact_text(&mut f.evidence);
    }
    for text in advanced
        .sensitive
        .iter_mut()
        .chain(&mut advanced.security_validation)
    {
        redact_text(text);
    }
    if let Some(text) = &mut advanced.review_unreadable {
        redact_text(text);
    }
    for statement in &mut advanced.not_verified {
        redact_text(&mut statement.text);
    }
    redact_text(&mut report.security_assessment);
}

/// Verifies a patch with every service: registry and review model.
pub fn verify_full<'r>(
    input: &Input,
    runner: &'r mut dyn Runner,
    services: Services<'r>,
) -> Result<Report, String> {
    let Services {
        registry,
        reviewer,
        reviewer_model,
        reviewer_score,
    } = services;
    runner.check_active()?;
    let started = std::time::Instant::now();
    let patch = patch::parse(&input.patch);
    let logs = input.work.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let mut trees = Trees::new(
        &input.repo,
        &input.base,
        &input.work.join("trees"),
        &input.patch,
        patch.clone(),
    )?;
    // The recipe comes from the base (VER-002), never from the patch.
    let base_dir = trees.make(Variant::Base)?;
    let recipe = cerag_buildenv::detect::detect(&base_dir).recipe;
    let _ = std::fs::remove_dir_all(&base_dir);
    let mut texts = Vec::new();
    let patched_dir = trees.make(Variant::Patched).ok();
    for c in &patch.files {
        let old = c.old_path.as_deref().and_then(|p| trees.base_text(p));
        let new = c.new_path.as_deref().and_then(|p| {
            patched_dir
                .as_ref()
                .and_then(|d| std::fs::read_to_string(d.join(p)).ok())
        });
        texts.push(Texts {
            path: c.path().to_string(),
            old,
            new,
        });
    }
    // Existing code to compare added blocks with (VER-014): the base versions of files nearby.
    let mut existing: Vec<(String, String)> = Vec::new();
    if let Some(d) = &patched_dir {
        let mut stack = vec![PathBuf::new()];
        while let Some(rel) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(d.join(&rel)) else {
                continue;
            };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let r = rel.join(&name);
                if name.starts_with('.') || name == "node_modules" || name == "target" {
                    continue;
                }
                if e.path().is_dir() {
                    stack.push(r);
                } else if matches!(
                    name.rsplit('.').next(),
                    Some("py" | "rs" | "js" | "ts" | "go" | "java")
                ) && existing.len() < 2000
                {
                    let p = r.display().to_string();
                    if let Some(t) = trees.base_text(&p) {
                        existing.push((p, t));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(d);
    }
    let tamper = tamper::detect_with(
        &patch,
        &texts,
        input.justification.as_deref(),
        input.origin == Origin::Human,
    );
    let policy = input
        .policy
        .clone()
        .unwrap_or_else(|| Policy::defaults(input.kind));
    let mut ctx = Context {
        kind: input.kind,
        justification: input.justification.clone(),
        policy,
        patch: patch.clone(),
        texts,
        recipe: recipe.clone(),
        trees,
        runner,
        logs,
        applies: false,
        tamper,
        runs: Vec::new(),
        records: Vec::new(),
        registry,
        deps_policy: input.deps.clone().unwrap_or_default(),
        dispositions: input
            .dispositions
            .as_deref()
            .map(crate::security::Dispositions::load)
            .unwrap_or_default(),
        security_assessment: String::new(),
        sbom: crate::deps::SbomDiff::default(),
        plan: input.plan.clone().unwrap_or(crate::scope::Plan {
            paths: vec![],
            max_changed_lines: 400,
            max_changed_files: 20,
            protected: vec![],
        }),
        task: input.task.clone(),
        patch_text: input.patch.clone(),
        existing: existing.clone(),
        advanced: crate::advanced::Outcome {
            scope_functions: input.scope_functions.clone(),
            ..Default::default()
        },
        reviewer,
        reviewer_model,
        reviewer_score,
        results_so_far: Vec::new(),
        now: input.now,
        inferred_taint: input.inferred_taint.clone(),
    };
    let gates: Vec<Box<dyn Gate>> = vec![
        Box::new(G0),
        Box::new(G1),
        Box::new(G2),
        Box::new(G3),
        Box::new(G4),
        Box::new(G5),
        Box::new(G6),
        Box::new(G7),
        Box::new(G9),
        Box::new(G8),
        Box::new(crate::advanced::G10),
        Box::new(crate::advanced::G11),
        Box::new(crate::advanced::G12),
        Box::new(crate::property::G14),
        Box::new(crate::advanced::G13),
    ];
    for g in gates {
        ctx.runner.check_active()?;
        if input.only.as_ref().is_some_and(|o| !o.contains(&g.id())) {
            let r = result(&ctx, g.id(), Status::Skipped, "not selected", vec![], json!({}));
            ctx.results_so_far.push(r);
            continue;
        }
        let r = if g.applies(&ctx) {
            g.run(&mut ctx)
        } else {
            result(
                &ctx,
                g.id(),
                Status::Skipped,
                "does not apply: the patch did not apply",
                vec![],
                json!({}),
            )
        };
        ctx.results_so_far.push(r);
    }
    let results = std::mem::take(&mut ctx.results_so_far);
    // Extras.
    let mut api = Vec::new();
    let mut blocks = Vec::new();
    for (c, t) in patch.files.iter().zip(&ctx.texts) {
        if !is_test_path(c.path()) {
            api.extend(extras::api_diff(&t.path, t.old.as_deref(), t.new.as_deref()));
            // Contiguous added runs of lines.
            let mut cur: Vec<String> = Vec::new();
            let mut start = 0;
            let mut last = 0;
            for (ln, l) in &c.added {
                if !cur.is_empty() && *ln != last + 1 {
                    blocks.push((c.path().to_string(), start, std::mem::take(&mut cur)));
                }
                if cur.is_empty() {
                    start = *ln;
                }
                cur.push(l.clone());
                last = *ln;
            }
            if !cur.is_empty() {
                blocks.push((c.path().to_string(), start, cur));
            }
        }
    }
    let duplicates = extras::near_duplicates(&blocks, &existing, 6);
    let blocking_failed = results
        .iter()
        .any(|r| r.status == Status::Failed && r.mode == Mode::Blocking);
    let not_verified = results
        .iter()
        .any(|r| r.status == Status::NotVerified && matches!(r.gate, GateId::G2 | GateId::G4 | GateId::G5));
    let verdict = if blocking_failed {
        Verdict::Fail
    } else if not_verified {
        Verdict::NotVerified
    } else {
        Verdict::Pass
    };
    let elevated_review = results
        .iter()
        .any(|r| r.findings.iter().any(|f| f.level == Level::Warning))
        || ctx
            .tamper
            .iter()
            .any(|f| f.rule.starts_with('C') || f.rule == "T10");
    let counts = {
        let find = |v: Variant| {
            ctx.records
                .iter()
                .find(|r| r.tree == v.name() && r.name == "tests")
        };
        TestCounts {
            before: find(Variant::Base).map(|r| r.tests.len()),
            after: find(Variant::Patched).map(|r| r.tests.len()),
            disappeared: match (find(Variant::Base), find(Variant::Patched)) {
                (Some(b), Some(p)) => b
                    .tests
                    .iter()
                    .map(|(i, _)| i.clone())
                    .filter(|i| !p.tests.iter().any(|(x, _)| x == i))
                    .collect(),
                _ => Vec::new(),
            },
        }
    };
    let mut report = Report {
        version: 1,
        verdict,
        elevated_review,
        kind: input.kind,
        base_commit: ctx.trees.commit().to_string(),
        patch_blake3: blake3::hash(input.patch.as_bytes()).to_hex().to_string(),
        recipe: recipe
            .commands
            .iter()
            .map(|(f, c)| (f.name().to_string(), c.clone()))
            .collect(),
        recipe_source: "the base commit's checkout (VER-002)".into(),
        gates: results,
        runs: ctx.records.clone(),
        test_counts: counts,
        api,
        duplicates,
        environment: Environment::here(ctx.runner.describe()),
        seeds: crate::runner::SEEDS
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        duration_ms: started.elapsed().as_millis() as u64,
        security_assessment: ctx.security_assessment.clone(),
        sbom: ctx.sbom.clone(),
        advanced: ctx.advanced.clone(),
    };
    redact_report_paths(&mut report, &ctx, input);
    ctx.trees.cleanup();
    let _ = Path::new("");
    Ok(report)
}

#[cfg(test)]
mod path_secret_tests {
    use super::*;

    #[test]
    fn a_secret_in_a_file_name_is_found() {
        let sendgrid = format!("SG.{}.{}", "aA0-bB1_cC2".repeat(2), "D".repeat(43));
        for token in [
            "ghp_0123456789abcdefghijklmnopqrstuvwxyzAB",
            "glpat-abc012-def345_ghi678-jkl901",
            "xoxb-1234567890-2345678901",
            &sendgrid,
            "AKIA0123456789ABCDEF",
        ] {
            assert!(!cerag_classify::scan(token.as_bytes()).secrets.is_empty());
            assert!(secret_in_path(&format!("tests/test_{token}.py")));
            assert!(secret_in_path(&format!("fixtures/{token}/input.rs")));
            assert!(secret_in_path(&format!("docs/{token}-notes.md")));
        }
    }

    #[test]
    fn ordinary_file_names_do_not_match() {
        for path in [
            "tests/test_parser.py",
            "src/github_token_refresh.rs",
            "src/slack-notifier.ts",
            "sg.config.json",
        ] {
            assert!(!secret_in_path(path), "{path}");
        }
    }

    #[test]
    fn path_scan_bounds_candidate_count_and_size() {
        let path = format!("{}é{}", "a".repeat(255), "_part".repeat(10_000));
        let candidates: Vec<_> = path_candidates(&path).collect();
        assert!(candidates.len() <= MAX_PATH_CANDIDATES);
        assert!(candidates.iter().all(|c| c.len() <= MAX_PATH_CANDIDATE_BYTES));
        assert!(!secret_in_path(&path));
    }

    #[test]
    fn the_file_name_is_checked_first_in_a_deep_tree() {
        let token = format!("ghp_{}", &"A1b2C3d4E5".repeat(4)[..36]);
        assert!(!cerag_classify::scan(token.as_bytes()).secrets.is_empty());
        let dirs = (0..200)
            .map(|i| format!("d_{i}_x_y"))
            .collect::<Vec<_>>()
            .join("/");
        let path = format!("{dirs}/test_{token}.py");
        assert_eq!(
            path_candidates(&path).next(),
            Some(format!("test_{token}.py").as_str())
        );
        assert!(
            secret_in_path(&path),
            "a token in the file name of a deep path is found"
        );
    }

    #[test]
    fn a_long_label_is_not_clipped_into_a_credential_shape() {
        // A 300-byte component is skipped whole; no prefix of it is scanned.
        let label = format!("{}{}", "AKIA", "Q".repeat(296));
        assert!(!secret_in_path(&format!("fixtures/{label}")));
    }

    #[test]
    fn many_underscores_in_a_file_name_cannot_hide_a_token() {
        let token = format!("ghp_{}", &"A1b2C3d4E5".repeat(4)[..36]);
        let path = format!("src/{}{token}.py", "x_".repeat(100));
        assert!(path.rsplit('/').next().unwrap().len() <= 255);
        assert!(secret_in_path(&path));
    }

    #[test]
    fn detection_and_redaction_share_one_view_of_the_path() {
        let token = format!("ghp_{}", &"A1b2C3d4E5".repeat(4)[..36]);
        // A leading byte-order mark: the span is cut from the same text the classifier saw.
        let path = format!("\u{FEFF}test_{token}.py");
        assert_eq!(path_secret_spans(&path), vec![token.as_str()]);
        let id = format!("test_ok (test_{token}.Evil.test_ok) ... ok");
        assert!(!withhold_path_secrets(&id, &[path]).contains(&token));
        // A provider's documented example is skipped by value, without inventing a match.
        assert!(!secret_in_path("fixtures/AKIAIOSFODNN7EXAMPLE.json"));
    }
}
