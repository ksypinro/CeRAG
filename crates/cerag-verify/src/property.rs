//! G14: property-based, fuzz and formal checks where the project already has them (VER-102, VER-109,
//! BP-56).
//!
//! [`detect`] finds harnesses in the patched tree that cover the change: a harness counts when it was
//! changed itself, or when it sits with or imports the changed code.
//!
//! | Kind | Tool | Found by | Command |
//! |---|---|---|---|
//! | property | Hypothesis | `@given` in a Python test importing a changed module | pytest with `--hypothesis-seed=0`, else unittest |
//! | property | proptest, quickcheck | `proptest!` / `#[quickcheck]` in a crate with changes | `cargo test` of that crate |
//! | property | fast-check | `fc.assert` in a test importing a changed module | `node --test`, or the project's `npx` runner |
//! | fuzz | Go native fuzzing | `func FuzzX(f *testing.F)` in a changed package | `go test -fuzz=^FuzzX$ -fuzztime=30s` |
//! | fuzz | cargo-fuzz | `fuzz/fuzz_targets/*.rs` with a changed crate as a dependency | `cargo +nightly fuzz run T -- -max_total_time=60` |
//! | fuzz | Atheris | `atheris.Setup` in a script importing a changed module | `python3 SCRIPT -max_total_time=60` |
//! | formal | Kani | `#[kani::proof]` in a crate with changes | `cargo kani --harness H` |
//! | formal | Dafny | a changed `.dfy` file | `dafny verify FILE` |
//! | formal | Lean | a changed `.lean` file under a Lake project | `lake build` |
//! | formal | TLA+ | a changed `.tla` file with its `.cfg` | `tlc -config CFG FILE` |
//! | formal | CrossHair | `icontract` / `deal` contracts in a changed Python module | `crosshair check FILE` |
//!
//! Every check runs in the sandbox on the patched tree, time-boxed by its tool's own limit and the
//! sandbox's. A failure is run again on the base: failing on both is a pre-existing warning; failing
//! only with the patch is an error, so G14 fails. A missing tool is not a pass: the gate reports
//! "not verified by execution" for that check (VER-025).

use crate::gates::Context;
use crate::tamper::{Finding, Level};
use crate::trees::Variant;
use crate::{GateId, GateResult, Status};
use serde::Serialize;
use serde_json::json;
use std::path::Path;

/// Harnesses run per verification, at most.
pub const MAX_HARNESSES: usize = 8;
/// Files read while looking for harnesses, at most.
const MAX_FILES: usize = 20_000;
/// Largest file read, in bytes.
const MAX_BYTES: u64 = 1 << 20;

/// What a harness checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Property-based tests.
    Property,
    /// Fuzzing.
    Fuzz,
    /// A formal check: a proof, model check or contract verification.
    Formal,
}

/// A harness that covers the change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Harness {
    /// Kind.
    pub kind: Kind,
    /// Tool.
    pub tool: &'static str,
    /// The harness file.
    pub file: String,
    /// The target within it (a fuzz target, a proof harness), if any.
    pub target: Option<String>,
    /// The command, run from the tree's root.
    pub command: String,
    /// The changed paths that make it relevant.
    pub covers: Vec<String>,
}

/// How a check ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It passed.
    Passed,
    /// It found a counterexample, a crash or a failed proof.
    Failed,
    /// Its tool is not installed where checks run.
    Missing,
}

fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "target" | ".venv" | "venv" | "__pycache__" | "dist" | "build" | ".tox"
    )
}

/// Source files under `root`, relative, with forward slashes; at most [`MAX_FILES`].
fn files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !skip_dir(&name) {
                    stack.push(e.path());
                }
            } else if ft.is_file()
                && let Ok(rel) = e.path().strip_prefix(root)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

fn read(root: &Path, rel: &str) -> Option<String> {
    let p = root.join(rel);
    if std::fs::metadata(&p).ok()?.len() > MAX_BYTES {
        return None;
    }
    std::fs::read_to_string(p).ok()
}

fn dir_of(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |(d, _)| d)
}

fn stem(p: &str) -> &str {
    let base = p.rsplit('/').next().unwrap_or(p);
    base.rsplit_once('.').map_or(base, |(s, _)| s)
}

fn ext(p: &str) -> &str {
    p.rsplit_once('.').map_or("", |(_, e)| e)
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The Python module names a changed `.py` path may be imported as: `pkg.mod` and `mod`.
fn module_names(path: &str) -> Vec<String> {
    let no_ext = path.trim_end_matches(".py").trim_end_matches("/__init__");
    let dotted = no_ext.replace('/', ".");
    let mut out = vec![dotted.clone()];
    let last = dotted.rsplit('.').next().unwrap_or(&dotted).to_string();
    if !out.contains(&last) {
        out.push(last);
    }
    for prefix in ["src.", "lib."] {
        if let Some(rest) = dotted.strip_prefix(prefix)
            && !out.contains(&rest.to_string())
        {
            out.push(rest.to_string());
        }
    }
    out
}

/// Whether Python (or JavaScript) `text` imports one of the changed modules.
fn imports_changed(text: &str, changed: &[String], js: bool) -> Vec<String> {
    let mut out = Vec::new();
    for c in changed {
        let hit = if js {
            let s = stem(c);
            ["js", "ts", "mjs", "cjs", "jsx", "tsx"].contains(&ext(c))
                && text.lines().any(|l| {
                    (l.contains("import") || l.contains("require("))
                        && (l.contains(&format!("/{s}'"))
                            || l.contains(&format!("/{s}\""))
                            || l.contains(&format!("/{s}.")))
                })
        } else {
            ext(c) == "py"
                && module_names(c).iter().any(|m| {
                    text.lines().any(|l| {
                        let l = l.trim();
                        l.starts_with(&format!("from {m} import"))
                            || l == format!("import {m}")
                            || l.starts_with(&format!("import {m} "))
                            || l.starts_with(&format!("import {m},"))
                    })
                })
        };
        if hit {
            out.push(c.clone());
        }
    }
    out
}

/// The nearest directory at or above `p` holding a `Cargo.toml`, among `all` files.
fn crate_of(p: &str, all: &[String]) -> Option<String> {
    let mut d = dir_of(p).to_string();
    loop {
        let m = if d.is_empty() {
            "Cargo.toml".to_string()
        } else {
            format!("{d}/Cargo.toml")
        };
        if all.binary_search(&m).is_ok() {
            return Some(d);
        }
        if d.is_empty() {
            return None;
        }
        d = dir_of(&d).to_string();
    }
}

fn manifest(dir: &str) -> String {
    if dir.is_empty() {
        "Cargo.toml".into()
    } else {
        format!("{dir}/Cargo.toml")
    }
}

/// Functions declared inside a `proptest!` block or marked `#[quickcheck]`/`#[kani::proof]`.
fn marked_fns(text: &str, marker: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut armed = false;
    for l in text.lines() {
        let t = l.trim();
        if t.contains(marker) {
            armed = true;
            if marker == "proptest!" {
                continue;
            }
        }
        if armed && let Some(rest) = t.strip_prefix("fn ").or_else(|| t.strip_prefix("pub fn ")) {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
            if marker != "proptest!" {
                armed = false;
            }
        }
    }
    out
}

/// Harnesses in `tree` that cover the `changed` paths, at most [`MAX_HARNESSES`].
pub fn detect(tree: &Path, changed: &[String]) -> Vec<Harness> {
    let all = files(tree);
    let changed_code: Vec<String> = changed
        .iter()
        .filter(|c| !crate::patch::is_test_path(c))
        .cloned()
        .collect();
    let changed_crates: Vec<String> = changed
        .iter()
        .filter(|c| ext(c) == "rs")
        .filter_map(|c| crate_of(c, &all))
        .collect();
    let mut out: Vec<Harness> = Vec::new();
    let mut push = |h: Harness| {
        if !out.iter().any(|o| o.command == h.command) {
            out.push(h);
        }
    };
    for f in &all {
        let e = ext(f);
        if !matches!(
            e,
            "py" | "rs" | "go" | "js" | "ts" | "mjs" | "dfy" | "lean" | "tla" | "toml"
        ) {
            continue;
        }
        let self_changed = changed.contains(f);
        // Formal files are relevant only when they changed; reading them is not needed.
        match e {
            "dfy" if self_changed => {
                push(Harness {
                    kind: Kind::Formal,
                    tool: "dafny",
                    file: f.clone(),
                    target: None,
                    command: format!("dafny verify {}", quote(f)),
                    covers: vec![f.clone()],
                });
                continue;
            }
            "lean" if self_changed => {
                if let Some(root) = ["lakefile.lean", "lakefile.toml"]
                    .iter()
                    .find(|l| all.binary_search(&l.to_string()).is_ok())
                {
                    push(Harness {
                        kind: Kind::Formal,
                        tool: "lean",
                        file: (*root).into(),
                        target: None,
                        command: "lake build".into(),
                        covers: vec![f.clone()],
                    });
                }
                continue;
            }
            "tla" if self_changed => {
                let cfg = format!("{}.cfg", f.trim_end_matches(".tla"));
                if all.binary_search(&cfg).is_ok() {
                    push(Harness {
                        kind: Kind::Formal,
                        tool: "tlc",
                        file: f.clone(),
                        target: None,
                        command: format!("tlc -workers 1 -config {} {}", quote(&cfg), quote(f)),
                        covers: vec![f.clone()],
                    });
                }
                continue;
            }
            "dfy" | "lean" | "tla" => continue,
            _ => {}
        }
        if e == "toml" {
            // cargo-fuzz: fuzz targets of a crate the change touches.
            if f.ends_with("fuzz/Cargo.toml")
                && let Some(text) = read(tree, f)
                && text.contains("libfuzzer-sys")
            {
                let fuzz_dir = dir_of(f);
                let deps: Vec<String> = changed_crates
                    .iter()
                    .filter(|c| {
                        read(tree, &manifest(c))
                            .and_then(|m| {
                                m.lines()
                                    .find(|l| l.trim_start().starts_with("name"))
                                    .and_then(|l| l.split('"').nth(1).map(str::to_string))
                            })
                            .is_some_and(|name| {
                                text.contains(&format!("{name} "))
                                    || text.contains(&format!("{name}="))
                                    || text.contains(&format!("\"{name}\""))
                            })
                    })
                    .cloned()
                    .collect();
                let prefix = format!("{fuzz_dir}/fuzz_targets/");
                for t in all.iter().filter(|p| p.starts_with(&prefix) && ext(p) == "rs") {
                    let covers: Vec<String> = if changed.contains(t) {
                        vec![t.clone()]
                    } else {
                        changed
                            .iter()
                            .filter(|c| deps.iter().any(|d| crate_of(c, &all).as_deref() == Some(d)))
                            .cloned()
                            .collect()
                    };
                    if covers.is_empty() {
                        continue;
                    }
                    let name = stem(t).to_string();
                    let cd = if fuzz_dir.is_empty() || fuzz_dir == "fuzz" {
                        String::new()
                    } else {
                        format!("cd {} && ", quote(dir_of(fuzz_dir)))
                    };
                    push(Harness {
                        kind: Kind::Fuzz,
                        tool: "cargo-fuzz",
                        file: t.clone(),
                        target: Some(name.clone()),
                        command: format!(
                            "{cd}cargo +nightly fuzz run {} -- -max_total_time=60 -seed=1",
                            quote(&name)
                        ),
                        covers,
                    });
                }
            }
            continue;
        }
        let Some(text) = read(tree, f) else { continue };
        match e {
            "py" => {
                let hypothesis = (text.contains("from hypothesis import")
                    || text.contains("import hypothesis"))
                    && text.contains("@given");
                let atheris = text.contains("atheris.Setup");
                let contracts = text.contains("import icontract")
                    || text.contains("import deal")
                    || text.contains("@icontract.")
                    || text.contains("@deal.");
                if hypothesis || atheris {
                    let mut covers = imports_changed(&text, &changed_code, false);
                    if self_changed {
                        covers.push(f.clone());
                    }
                    if covers.is_empty() {
                        continue;
                    }
                    if hypothesis {
                        let module = f.trim_end_matches(".py").replace('/', ".");
                        push(Harness {
                            kind: Kind::Property,
                            tool: "hypothesis",
                            file: f.clone(),
                            target: None,
                            command: format!(
                                "if python3 -c 'import pytest' 2>/dev/null; then python3 -m pytest -q -p no:cacheprovider --hypothesis-seed=0 {}; else python3 -m unittest -v {}; fi",
                                quote(f),
                                quote(&module)
                            ),
                            covers,
                        });
                    } else {
                        push(Harness {
                            kind: Kind::Fuzz,
                            tool: "atheris",
                            file: f.clone(),
                            target: None,
                            command: format!("python3 {} -max_total_time=60 -seed=1", quote(f)),
                            covers,
                        });
                    }
                } else if contracts && self_changed && !crate::patch::is_test_path(f) {
                    push(Harness {
                        kind: Kind::Formal,
                        tool: "crosshair",
                        file: f.clone(),
                        target: None,
                        command: format!("crosshair check --per_condition_timeout=5 {}", quote(f)),
                        covers: vec![f.clone()],
                    });
                }
            }
            "rs" => {
                let Some(krate) = crate_of(f, &all) else { continue };
                let crate_changed = changed_crates.contains(&krate);
                if !(crate_changed || self_changed) {
                    continue;
                }
                let covers: Vec<String> = changed
                    .iter()
                    .filter(|c| crate_of(c, &all).as_deref() == Some(&krate))
                    .cloned()
                    .collect();
                let m = manifest(&krate);
                if text.contains("#[kani::proof]") {
                    for h in marked_fns(&text, "#[kani::proof]") {
                        push(Harness {
                            kind: Kind::Formal,
                            tool: "kani",
                            file: f.clone(),
                            target: Some(h.clone()),
                            command: format!(
                                "cargo kani --manifest-path {} --harness {}",
                                quote(&m),
                                quote(&h)
                            ),
                            covers: covers.clone(),
                        });
                    }
                }
                let prop = text.contains("proptest!")
                    || text.contains("#[quickcheck]")
                    || text.contains("quickcheck!");
                if prop {
                    let in_tests = f.starts_with(&format!(
                        "{}tests/",
                        if krate.is_empty() {
                            String::new()
                        } else {
                            format!("{krate}/")
                        }
                    ));
                    let command = if in_tests {
                        format!(
                            "cargo test --offline --manifest-path {} --test {}",
                            quote(&m),
                            quote(stem(f))
                        )
                    } else {
                        let mut names = marked_fns(&text, "proptest!");
                        names.extend(marked_fns(&text, "#[quickcheck]"));
                        if names.is_empty() {
                            continue;
                        }
                        format!(
                            "cargo test --offline --manifest-path {} --lib -- {}",
                            quote(&m),
                            names.iter().map(|n| quote(n)).collect::<Vec<_>>().join(" ")
                        )
                    };
                    push(Harness {
                        kind: Kind::Property,
                        tool: if text.contains("proptest!") {
                            "proptest"
                        } else {
                            "quickcheck"
                        },
                        file: f.clone(),
                        target: None,
                        command,
                        covers,
                    });
                }
            }
            "go" if f.ends_with("_test.go") => {
                let d = dir_of(f);
                let covers: Vec<String> = changed_code
                    .iter()
                    .filter(|c| ext(c) == "go" && dir_of(c) == d)
                    .cloned()
                    .chain(self_changed.then(|| f.clone()))
                    .collect();
                if covers.is_empty() {
                    continue;
                }
                for l in text.lines() {
                    if let Some(rest) = l.strip_prefix("func Fuzz")
                        && rest.contains("*testing.F")
                    {
                        let name: String = format!(
                            "Fuzz{}",
                            rest.chars()
                                .take_while(|c| c.is_alphanumeric() || *c == '_')
                                .collect::<String>()
                        );
                        let pkg = if d.is_empty() {
                            ".".to_string()
                        } else {
                            format!("./{d}")
                        };
                        push(Harness {
                            kind: Kind::Fuzz,
                            tool: "go-fuzz",
                            file: f.clone(),
                            target: Some(name.clone()),
                            command: format!(
                                "go test -run='^$' -fuzz='^{name}$' -fuzztime=30s {}",
                                quote(&pkg)
                            ),
                            covers: covers.clone(),
                        });
                    }
                }
            }
            "js" | "ts" | "mjs" if text.contains("fast-check") && text.contains("fc.assert") => {
                let mut covers = imports_changed(&text, &changed_code, true);
                if self_changed {
                    covers.push(f.clone());
                }
                if covers.is_empty() {
                    continue;
                }
                let command = if text.contains("node:test") {
                    format!("node --test {}", quote(f))
                } else if text.contains("vitest") {
                    format!("npx --no-install vitest run {}", quote(f))
                } else {
                    format!("npx --no-install jest {}", quote(f))
                };
                push(Harness {
                    kind: Kind::Property,
                    tool: "fast-check",
                    file: f.clone(),
                    target: None,
                    command,
                    covers,
                });
            }
            _ => {}
        }
    }
    out.truncate(MAX_HARNESSES);
    out
}

/// How a run ended, from its exit code and output.
pub fn outcome(code: Option<i32>, text: &str) -> Outcome {
    const MISSING: [&str; 9] = [
        "command not found",
        "No module named 'hypothesis'",
        "No module named 'atheris'",
        "No module named crosshair",
        "no such command: `kani`",
        "no such command: `fuzz`",
        "toolchain 'nightly",
        "is not installed",
        "not found in PATH",
    ];
    if code == Some(0) {
        Outcome::Passed
    } else if code == Some(127) || MISSING.iter().any(|m| text.contains(m)) {
        Outcome::Missing
    } else {
        Outcome::Failed
    }
}

/// The line of a failure excerpt that names the counterexample: a falsifying example, a crash input or
/// a failed proof, else the last line.
fn key_line(excerpt: &str) -> &str {
    const KEYS: [&str; 6] = [
        "Falsifying example",
        "minimal failing input",
        "Counterexample",
        "crash-",
        "VERIFICATION:- FAILED",
        "Error:",
    ];
    excerpt
        .lines()
        .find(|l| KEYS.iter().any(|k| l.contains(k)))
        .or_else(|| excerpt.lines().rev().find(|l| !l.trim().is_empty()))
        .map(str::trim)
        .unwrap_or("see the log")
}

/// One check's result, for the report.
#[derive(Debug, Clone, Serialize)]
pub struct Checked {
    /// The harness.
    pub harness: Harness,
    /// With the patch.
    pub patched: Outcome,
    /// On the base, when the patched run failed and the harness exists there.
    pub base: Option<Outcome>,
    /// The lines that explain a failure.
    pub excerpt: Option<String>,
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

fn finding(rule: &str, level: Level, path: &str, message: String) -> Finding {
    Finding {
        rule: rule.into(),
        level,
        path: path.into(),
        line: None,
        message,
        before: None,
        after: None,
    }
}

/// G14: property-based, fuzz and formal checks.
pub struct G14;

impl crate::Gate for G14 {
    fn id(&self) -> GateId {
        GateId::G14
    }
    fn applies(&self, ctx: &Context) -> bool {
        ctx.applies
    }
    fn run(&self, ctx: &mut Context) -> GateResult {
        let changed: Vec<String> = ctx.patch.files.iter().map(|c| c.path().to_string()).collect();
        let found = match ctx.trees.make(Variant::Patched) {
            Ok(tree) => detect(&tree, &changed),
            Err(e) => {
                return result(
                    ctx,
                    GateId::G14,
                    Status::NotVerified,
                    format!("not verified by execution: {e}"),
                    vec![],
                    json!({}),
                );
            }
        };
        if found.is_empty() {
            return result(
                ctx,
                GateId::G14,
                Status::Skipped,
                "no property-based, fuzz or formal harness covers the change",
                vec![],
                json!({ "harnesses": [] }),
            );
        }
        let base_tree = ctx.trees.make(Variant::Base).ok();
        let mut fs = Vec::new();
        let mut checked = Vec::new();
        for h in found {
            let label = format!("g14-{}", h.tool);
            let r = ctx.run(Variant::Patched, &h.command, &label);
            let (patched, excerpt) = match &r {
                Ok(run) => {
                    let o = outcome(run.output.code, &run.output.text);
                    let ex = (o == Outcome::Failed)
                        .then(|| crate::extras::distill(&run.output.text, &run.log, 30, 3000).excerpt);
                    (o, ex)
                }
                Err(_) => (Outcome::Missing, None),
            };
            let mut base = None;
            if patched == Outcome::Failed && base_tree.as_ref().is_some_and(|b| b.join(&h.file).exists()) {
                base = Some(match ctx.run(Variant::Base, &h.command, &label) {
                    Ok(run) => outcome(run.output.code, &run.output.text),
                    Err(_) => Outcome::Missing,
                });
            }
            let what = match h.kind {
                Kind::Property => "property-based test",
                Kind::Fuzz => "fuzzing",
                Kind::Formal => "formal check",
            };
            let target = h.target.as_ref().map(|t| format!(" `{t}`")).unwrap_or_default();
            match (patched, base) {
                (Outcome::Passed, _) => {}
                (Outcome::Missing, _) => fs.push(finding(
                    "G14-missing",
                    Level::Note,
                    &h.file,
                    format!(
                        "{what}{target} ({}) did not run: the tool is not installed where checks run",
                        h.tool
                    ),
                )),
                (Outcome::Failed, Some(Outcome::Failed)) => fs.push(finding(
                    "G14-preexisting",
                    Level::Warning,
                    &h.file,
                    format!(
                        "{what}{target} ({}) fails on the base too: not caused by this change",
                        h.tool
                    ),
                )),
                (Outcome::Failed, _) => fs.push(finding(
                    "G14-failed",
                    Level::Error,
                    &h.file,
                    format!(
                        "{what}{target} ({}) fails with the change: {}",
                        h.tool,
                        key_line(excerpt.as_deref().unwrap_or(""))
                    ),
                )),
            }
            checked.push(Checked {
                harness: h,
                patched,
                base,
                excerpt,
            });
        }
        let ran = checked.iter().filter(|c| c.patched != Outcome::Missing).count();
        let status = if fs.iter().any(|f| f.level == Level::Error) {
            Status::Failed
        } else if ran == 0 {
            Status::NotVerified
        } else if fs.iter().any(|f| f.level == Level::Warning) || ran < checked.len() {
            Status::Warning
        } else {
            Status::Passed
        };
        let summary = format!(
            "{} harness(es): {} passed, {} failed, {} not run",
            checked.len(),
            checked.iter().filter(|c| c.patched == Outcome::Passed).count(),
            checked.iter().filter(|c| c.patched == Outcome::Failed).count(),
            checked.len() - ran
        );
        let summary = if status == Status::NotVerified {
            format!("not verified by execution: {summary}")
        } else {
            summary
        };
        result(
            ctx,
            GateId::G14,
            status,
            summary,
            fs,
            json!({ "checks": checked }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, t) in files {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        d
    }

    #[test]
    fn harnesses_are_found_only_where_they_cover_the_change() {
        let d = tree(&[
            ("mathx.py", "def f(x):\n    return x\n"),
            ("other.py", "def g(x):\n    return x\n"),
            (
                "tests/test_prop.py",
                "from hypothesis import given, strategies as st\nfrom mathx import f\n\n@given(st.integers())\ndef test_f(x):\n    assert f(x) == x\n",
            ),
            (
                "tests/test_other_prop.py",
                "from hypothesis import given\nimport other\n\n@given()\ndef test_g():\n    pass\n",
            ),
            ("Cargo.toml", "[package]\nname = \"core\"\n"),
            (
                "src/lib.rs",
                "pub fn add(a: u8, b: u8) -> u8 { a.wrapping_add(b) }\n#[cfg(kani)]\nmod proofs {\n    #[kani::proof]\n    fn add_commutes() {}\n}\nproptest! {\n    #[test]\n    fn add_zero(a in 0u8..) { }\n}\n",
            ),
            (
                "fuzz/Cargo.toml",
                "[dependencies]\nlibfuzzer-sys = \"0.4\"\ncore = { path = \"..\" }\n",
            ),
            ("fuzz/fuzz_targets/add.rs", "fuzz_target!(|d: &[u8]| {});\n"),
            ("pkg/parse.go", "package pkg\n"),
            (
                "pkg/parse_test.go",
                "package pkg\nfunc FuzzParse(f *testing.F) {}\n",
            ),
            ("spec/Queue.dfy", "method M() {}\n"),
            ("spec/Model.tla", "---- MODULE Model ----\n"),
            ("spec/Model.cfg", "INIT Init\n"),
        ]);
        let found = |changed: &[&str]| -> Vec<(String, Option<String>)> {
            detect(
                d.path(),
                &changed.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .into_iter()
            .map(|h| (h.tool.to_string(), h.target))
            .collect()
        };
        assert_eq!(found(&["mathx.py"]), vec![("hypothesis".into(), None)]);
        let rs = found(&["src/lib.rs"]);
        assert!(
            rs.contains(&("kani".into(), Some("add_commutes".into()))),
            "{rs:?}"
        );
        assert!(rs.contains(&("proptest".into(), None)), "{rs:?}");
        assert!(rs.contains(&("cargo-fuzz".into(), Some("add".into()))), "{rs:?}");
        assert_eq!(
            found(&["pkg/parse.go"]),
            vec![("go-fuzz".into(), Some("FuzzParse".into()))]
        );
        let spec = found(&["spec/Queue.dfy", "spec/Model.tla"]);
        assert_eq!(spec, vec![("tlc".into(), None), ("dafny".into(), None)]);
        assert!(found(&["README.md"]).is_empty());
    }

    #[test]
    fn outcomes_tell_a_missing_tool_from_a_failure() {
        assert_eq!(outcome(Some(0), ""), Outcome::Passed);
        assert_eq!(outcome(Some(127), ""), Outcome::Missing);
        assert_eq!(
            outcome(Some(1), "ModuleNotFoundError: No module named 'hypothesis'"),
            Outcome::Missing
        );
        assert_eq!(
            outcome(Some(101), "error: no such command: `kani`"),
            Outcome::Missing
        );
        assert_eq!(
            outcome(Some(1), "Falsifying example: test_f(x=0)"),
            Outcome::Failed
        );
    }
}
