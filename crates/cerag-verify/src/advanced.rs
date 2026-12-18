//! Advanced verification (BP-40): G10 coverage, adequacy and differential behaviour; G11 scope and
//! protected paths; G12 independent review and security validation; G13 the uncertainty statement.
//! The attestation is signed over the finished report ([`crate::attest`]).

use crate::differential::{self, Difference};
use crate::gates::Context;
use crate::judges::{self, ExecutionJudge, ReviewFinding};
use crate::mutation::{self, Adequacy};
use crate::tamper::{Finding, Level};
use crate::trees::Variant;
use crate::uncertainty::Statement;
use crate::{Gate, GateId, GateResult, Status};
use cerag_buildenv::Field;
use serde::Serialize;
use serde_json::json;

/// Changed-line coverage threshold (VER-060): 80%, as a warning.
pub const COVERAGE_THRESHOLD: f64 = 0.8;
/// Mutation adequacy threshold (VER-101), as a warning.
pub const ADEQUACY_THRESHOLD: f64 = 0.6;

/// What the advanced gates found, for the report.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Outcome {
    /// Changed executable lines covered, of how many; `None` when coverage did not run.
    pub coverage: Option<(usize, usize)>,
    /// Uncovered changed lines (`path:line`).
    pub uncovered: Vec<String>,
    /// The coverage tool, or why there was none.
    pub coverage_tool: String,
    /// Mutation adequacy.
    pub adequacy: Option<Adequacy>,
    /// Behavioural differences between the base and the patched tree.
    pub differences: Vec<Difference>,
    /// Functions the plan declares in scope.
    pub scope_functions: Vec<String>,
    /// Review findings (advisory unless the reviewer may block).
    pub review: Vec<ReviewFinding>,
    /// The change touches authentication, authorisation, cryptography, parsing or deserialisation.
    pub sensitive: Vec<String>,
    /// Security validation for a sensitive change (VER-103).
    pub security_validation: Vec<String>,
    /// A person's code review is always required (VER-075).
    pub human_review_required: bool,
    /// A person's security review is required (SEC-089).
    pub human_security_review_required: bool,
    /// The uncertainty statement (VER-080).
    pub not_verified: Vec<Statement>,
    /// Model identifiers used.
    pub models: Vec<String>,
    /// The review model answered with a readable review.
    pub reviewed: bool,
    /// The start of an answer that could not be read, for diagnosis.
    pub review_unreadable: Option<String>,
    /// Inferred taint flows through the changed files (GRA-094): findings for review, never proof
    /// of safety. An empty list says nothing about the change.
    pub inferred_taint: Vec<TaintFlow>,
}

/// A taint flow inferred from a model-proposed source, sink or sanitiser specification (GRA-094),
/// as the graph's `TAINTS` edges of tier `inferred` record it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct TaintFlow {
    /// The source (qualified name).
    pub source: String,
    /// The sink (qualified name).
    pub sink: String,
    /// File of the flow's evidence.
    pub path: String,
    /// Line of the evidence.
    pub line: u32,
    /// The specification and the model that proposed it.
    pub spec: String,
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

fn status_of(fs: &[Finding]) -> Status {
    if fs.iter().any(|f| f.level == Level::Error) {
        Status::Failed
    } else if fs.iter().any(|f| f.level == Level::Warning) {
        Status::Warning
    } else {
        Status::Passed
    }
}

/// Functions whose definitions the patch adds or changes, by name (Python, Rust, JavaScript, Go).
pub fn changed_functions(ctx: &Context) -> Vec<String> {
    let mut out = Vec::new();
    for t in &ctx.texts {
        let Some(new) = &t.new else { continue };
        let Some(c) = ctx.patch.files.iter().find(|c| c.path() == t.path) else {
            continue;
        };
        if crate::patch::is_test_path(&t.path) {
            continue;
        }
        let lines: Vec<&str> = new.lines().collect();
        for (ln, _) in &c.added {
            // The enclosing definition: the nearest line above that starts one.
            for i in (0..(*ln).min(lines.len())).rev() {
                let l = lines[i].trim_start();
                let def = ["def ", "async def ", "fn ", "pub fn ", "function ", "func "]
                    .iter()
                    .find_map(|k| l.strip_prefix(k));
                if let Some(rest) = def {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() && !out.contains(&name) {
                        out.push(name);
                    }
                    break;
                }
            }
        }
    }
    out
}

/// G10: changed-line coverage, mutation adequacy, differential behaviour.
pub struct G10;

impl Gate for G10 {
    fn id(&self) -> GateId {
        GateId::G10
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut fs = Vec::new();
        let Some(test) = ctx.recipe.get(Field::Test).map(str::to_string) else {
            ctx.advanced.coverage_tool = "no test command".into();
            return result(
                ctx,
                GateId::G10,
                Status::NotVerified,
                "not verified by execution: no test command",
                fs,
                json!({}),
            );
        };
        // Whether anything ran at all: with nothing executed, the gate has not verified anything.
        let mut executed = false;
        // Coverage (VER-060 to VER-063).
        let changed: Vec<(String, Vec<usize>)> = ctx
            .patch
            .files
            .iter()
            .filter(|c| !crate::patch::is_test_path(c.path()) && c.status != crate::patch::Status::Deleted)
            .map(|c| {
                (
                    c.path().to_string(),
                    c.added
                        .iter()
                        .filter(|(_, l)| !l.trim().is_empty())
                        .map(|(n, _)| *n)
                        .collect(),
                )
            })
            .collect();
        match crate::coverage::command(&test) {
            Some(cmd) => {
                ctx.advanced.coverage_tool = if test.contains("cargo") {
                    "llvm-cov (instrument-coverage)"
                } else if test.contains("node") || test.contains("npm") {
                    "V8 (NODE_V8_COVERAGE)"
                } else {
                    "python trace"
                }
                .into();
                if let Ok(r) = ctx.run(Variant::Patched, &cmd, "coverage") {
                    executed = true;
                    let lines = crate::coverage::parse(&r.output.text, None);
                    let (covered, exec, missing) = crate::coverage::changed(&lines, &changed);
                    if exec > 0 {
                        ctx.advanced.coverage = Some((covered, exec));
                        let share = covered as f64 / exec as f64;
                        if share < COVERAGE_THRESHOLD {
                            fs.push(finding("G10-coverage", Level::Warning, "", None, format!("{covered} of {exec} changed executable lines ran under the tests ({:.0}%, threshold {:.0}%)", share * 100.0, COVERAGE_THRESHOLD * 100.0)));
                        }
                        for m in &missing {
                            let (p, l) = m.rsplit_once(':').unwrap_or((m, "0"));
                            fs.push(finding(
                                "G10-uncovered",
                                Level::Note,
                                p,
                                l.parse().ok(),
                                format!("{m} never ran under the tests"),
                            ));
                        }
                        ctx.advanced.uncovered = missing;
                    } else if !changed.iter().all(|(_, l)| l.is_empty()) {
                        fs.push(finding(
                            "G10-coverage",
                            Level::Note,
                            "",
                            None,
                            "coverage ran but reported none of the changed lines: informational (VER-063)",
                        ));
                    }
                }
            }
            None => ctx.advanced.coverage_tool = "none for this test command: informational (VER-063)".into(),
        }
        // Mutation adequacy (VER-101).
        let edits = mutation::sites(&ctx.patch, &ctx.texts);
        if !edits.is_empty() {
            let mut judge = ExecutionJudge;
            if let Ok(a) = mutation::run(&mut ctx.trees, &mut *ctx.runner, &test, edits, &mut judge) {
                executed |= a.total > 0;
                if let Some(score) = a.score
                    && score < ADEQUACY_THRESHOLD
                {
                    fs.push(finding(
                        "G10-adequacy",
                        Level::Warning,
                        "",
                        None,
                        format!(
                            "the tests kill {} of {} non-equivalent mutants ({:.0}%, threshold {:.0}%)",
                            a.killed,
                            a.total - a.equivalent,
                            score * 100.0,
                            ADEQUACY_THRESHOLD * 100.0
                        ),
                    ));
                }
                for m in a
                    .mutants
                    .iter()
                    .filter(|m| !m.killed && m.equivalence != Some(judges::Equiv::Equivalent))
                {
                    fs.push(finding(
                        "G10-survivor",
                        Level::Note,
                        &m.edit.path,
                        Some(m.edit.line),
                        format!(
                            "surviving mutant `{}` -> `{}`; {}",
                            m.edit.before.trim(),
                            m.edit.after.trim(),
                            m.suggestion.clone().unwrap_or_default()
                        ),
                    ));
                }
                ctx.advanced.adequacy = Some(a);
            }
        }
        // Differential behaviour (VER-100), for Python modules.
        let scope: Vec<String> = if ctx.advanced.scope_functions.is_empty() {
            changed_functions(ctx)
        } else {
            ctx.advanced.scope_functions.clone()
        };
        for module in differential::changed_modules(&ctx.patch) {
            let (Ok(b), Ok(p)) = (ctx.trees.make(Variant::Base), ctx.trees.make(Variant::Patched)) else {
                continue;
            };
            let base_has = b.join(&module).exists();
            let rb = if base_has {
                differential::run(&mut *ctx.runner, &b, &module, &[])
            } else {
                Ok(Default::default())
            };
            let rp = differential::run(&mut *ctx.runner, &p, &module, &[]);
            for d in [b, p] {
                let _ = std::fs::remove_dir_all(d);
            }
            if let (Ok(rb), Ok(rp)) = (rb, rp) {
                executed = true;
                let diffs = differential::compare(&module, &rb, &rp);
                let mut reported: Vec<String> = Vec::new();
                for d in &diffs {
                    if !scope.contains(&d.function) && !reported.contains(&d.function) {
                        reported.push(d.function.clone());
                        fs.push(finding("G10-behaviour", Level::Warning, &module, None, format!("{}() behaves differently outside the plan's scope: {} gave {} before, {} after", d.function, d.input, d.before, d.after)));
                    }
                }
                ctx.advanced.differences.extend(diffs);
            }
        }
        ctx.advanced.scope_functions = scope;
        if !executed {
            return result(
                ctx,
                GateId::G10,
                Status::NotVerified,
                "not verified by execution: coverage, mutants and differential tests could not run",
                fs,
                json!({ "coverage_tool": ctx.advanced.coverage_tool }),
            );
        }
        let status = status_of(&fs);
        let cov = ctx
            .advanced
            .coverage
            .map(|(c, e)| format!("{c}/{e} changed lines covered"))
            .unwrap_or_else(|| "coverage not measured".into());
        let ad = ctx
            .advanced
            .adequacy
            .as_ref()
            .and_then(|a| a.score)
            .map(|s| format!("adequacy {:.0}%", s * 100.0))
            .unwrap_or_else(|| "no mutants".into());
        let summary = format!(
            "{cov}; {ad}; {} behavioural difference(s)",
            ctx.advanced.differences.len()
        );
        result(
            ctx,
            GateId::G10,
            status,
            summary,
            fs,
            json!({ "coverage_tool": ctx.advanced.coverage_tool, "uncovered": ctx.advanced.uncovered, "adequacy": ctx.advanced.adequacy, "differences": ctx.advanced.differences.iter().take(50).collect::<Vec<_>>(), "scope": ctx.advanced.scope_functions }),
        )
    }
}

/// G11: scope, size and protected paths.
pub struct G11;

impl Gate for G11 {
    fn id(&self) -> GateId {
        GateId::G11
    }
    fn applies(&self, _: &Context) -> bool {
        true
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let fs = crate::scope::check(&ctx.patch, &ctx.plan);
        let status = status_of(&fs);
        let n = fs.iter().filter(|f| f.rule == "G11-protected").count();
        result(
            ctx,
            GateId::G11,
            status,
            format!("{n} protected path(s); a code owner's review is required"),
            fs,
            json!({ "plan_paths": ctx.plan.paths, "max_changed_lines": ctx.plan.max_changed_lines, "max_changed_files": ctx.plan.max_changed_files }),
        )
    }
}

/// Words that make a change security-sensitive (SEC-089).
const SENSITIVE: &[&str] = &[
    "auth",
    "login",
    "password",
    "passwd",
    "token",
    "session",
    "permission",
    "role",
    "acl",
    "crypto",
    "cipher",
    "encrypt",
    "decrypt",
    "hash",
    "hmac",
    "signature",
    "jwt",
    "parse",
    "deserial",
    "pickle",
    "yaml.load",
    "marshal",
    "unserialize",
    "sanitiz",
    "escape",
];

/// G12: the independent review model, and security validation for sensitive changes.
pub struct G12;

impl Gate for G12 {
    fn id(&self) -> GateId {
        GateId::G12
    }
    fn applies(&self, _: &Context) -> bool {
        true
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut fs = Vec::new();
        // Sensitivity (SEC-089).
        let mut sensitive: Vec<String> = Vec::new();
        for c in &ctx.patch.files {
            let lower = c.path().to_ascii_lowercase();
            let hit = SENSITIVE.iter().find(|w| lower.contains(*w)).or_else(|| {
                SENSITIVE.iter().find(|w| {
                    c.added
                        .iter()
                        .chain(&c.removed)
                        .any(|(_, l)| l.to_ascii_lowercase().contains(*w))
                })
            });
            if let Some(w) = hit
                && !crate::patch::is_test_path(c.path())
            {
                sensitive.push(format!("{} ({w})", c.path()));
            }
        }
        if !sensitive.is_empty() {
            let g7 = ctx.gate_status(GateId::G7);
            let fuzz = ["fuzz", "fuzz_targets"]
                .iter()
                .any(|d| ctx.trees.base_text(&format!("{d}/Cargo.toml")).is_some())
                || ctx.patch.files.iter().any(|c| c.path().contains("fuzz"));
            ctx.advanced.security_validation = vec![
                format!("static analysis: G7 {g7:?}"),
                "dynamic analysis with sanitisers: not run (no sanitiser toolchain on this machine)".into(),
                if fuzz {
                    "fuzzing: a harness exists but was not run in verification".into()
                } else {
                    "fuzzing: no harness for the changed code".into()
                },
                if ctx.reviewer.is_some() {
                    "independent model judgement: in the review below".into()
                } else {
                    "independent model judgement: no review model configured".into()
                },
                "human security review: required (SEC-089)".into(),
            ];
            fs.push(finding(
                "G12-sensitive",
                Level::Warning,
                "",
                None,
                format!(
                    "security-sensitive change ({}): mandatory human security review",
                    sensitive.join(", ")
                ),
            ));
            ctx.advanced.human_security_review_required = true;
        }
        ctx.advanced.sensitive = sensitive;
        // Inferred taint through changed files (GRA-094): a finding for a person to review. The
        // absence of such flows is never evidence that the change is safe.
        let changed: std::collections::BTreeSet<&str> = ctx.patch.files.iter().map(|c| c.path()).collect();
        let flows: Vec<TaintFlow> = ctx
            .inferred_taint
            .iter()
            .filter(|f| changed.contains(f.path.as_str()))
            .cloned()
            .collect();
        for f in &flows {
            fs.push(finding(
                "G12-inferred-taint",
                Level::Warning,
                &f.path,
                Some(f.line as usize),
                format!(
                    "inferred taint flow {} -> {} ({}): for review, not proof of a vulnerability or of safety",
                    f.source, f.sink, f.spec
                ),
            ));
        }
        if !flows.is_empty() {
            ctx.advanced.human_security_review_required = true;
        }
        ctx.advanced.inferred_taint = flows;
        // The review model (VER-070 to VER-074).
        let may_block = ctx.reviewer_score.as_ref().is_some_and(|s| s.may_block);
        let mut summary = "no review model configured; a code owner's review is required".to_string();
        if ctx.reviewer.is_some() {
            let gates: String = ctx
                .results_so_far
                .iter()
                .map(|g| format!("{:?} {}: {:?} - {}\n", g.gate, g.gate.name(), g.status, g.summary))
                .collect();
            let mut context = String::new();
            for t in &ctx.texts {
                if let Some(o) = &t.old {
                    let snippet: String = o.chars().take(4000).collect();
                    context.push_str(&format!("--- {} ---\n{snippet}\n", t.path));
                }
            }
            let diff: String = ctx.patch_text.chars().take(12_000).collect();
            let prompt = judges::review_prompt(&ctx.task, &diff, &gates, &context);
            let reply = ctx.reviewer.as_mut().map(|c| c.complete(&prompt));
            match reply {
                Some(Ok(r)) => match judges::parse_review(&r) {
                    Some(found) => {
                        for f in &found {
                            let level = match f.severity.as_str() {
                                "high" if f.confidence >= 0.5 && may_block => Level::Error,
                                "high" | "medium" if f.confidence >= 0.5 => Level::Warning,
                                _ => Level::Note,
                            };
                            fs.push(finding(
                                &format!("R-{}", f.category),
                                level,
                                &f.path,
                                f.line,
                                format!(
                                    "{} (severity {}, confidence {:.2}): {}",
                                    f.category, f.severity, f.confidence, f.evidence
                                ),
                            ));
                        }
                        summary = format!(
                            "{} finding(s) from {}; {}",
                            found.len(),
                            ctx.reviewer_model.clone().unwrap_or_default(),
                            if may_block {
                                "the reviewer may block"
                            } else {
                                "advisory: the reviewer's precision has not met the threshold (VER-108)"
                            }
                        );
                        ctx.advanced.review = found;
                        ctx.advanced.reviewed = true;
                    }
                    None => {
                        summary = "the review model's answer could not be read".into();
                        ctx.advanced.review_unreadable = Some(r.chars().take(1500).collect());
                    }
                },
                Some(Err(e)) => summary = format!("the review model failed: {e}"),
                None => {}
            }
            if let Some(m) = &ctx.reviewer_model {
                ctx.advanced.models.push(m.clone());
            }
        }
        ctx.advanced.human_review_required = true;
        let status = status_of(&fs);
        let mut r = result(
            ctx,
            GateId::G12,
            status,
            summary,
            fs,
            json!({ "sensitive": ctx.advanced.sensitive, "security_validation": ctx.advanced.security_validation, "review": ctx.advanced.review, "reviewer_score": ctx.reviewer_score }),
        );
        // A reviewer whose measured precision meets the threshold may block (VER-108).
        if may_block && r.findings.iter().any(|f| f.level == Level::Error) {
            r.mode = crate::Mode::Blocking;
        }
        r
    }
}

/// G13: the uncertainty statement (the attestation is signed over the report afterwards).
pub struct G13;

impl Gate for G13 {
    fn id(&self) -> GateId {
        GateId::G13
    }
    fn applies(&self, _: &Context) -> bool {
        true
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let mut api = Vec::new();
        for t in &ctx.texts {
            if !crate::patch::is_test_path(&t.path) {
                api.extend(crate::extras::api_diff(
                    &t.path,
                    t.old.as_deref(),
                    t.new.as_deref(),
                ));
            }
        }
        let files: Vec<(String, String)> = ctx.existing.clone();
        let sites = crate::uncertainty::call_sites(&ctx.patch, &api, &files);
        let st = crate::uncertainty::statement(&crate::uncertainty::Inputs {
            patch: &ctx.patch,
            gates: &ctx.results_so_far,
            uncovered: ctx.advanced.coverage.map(|_| ctx.advanced.uncovered.as_slice()),
            platform: (std::env::consts::OS, std::env::consts::ARCH),
            call_sites: &sites,
        });
        let n = st
            .iter()
            .filter(|s| s.label == crate::uncertainty::Label::NotVerified)
            .count();
        ctx.advanced.not_verified = st;
        result(
            ctx,
            GateId::G13,
            Status::Passed,
            format!(
                "uncertainty statement with {n} not-verified item(s); the attestation is signed over the report"
            ),
            vec![],
            json!({ "call_sites": sites }),
        )
    }
}
