//! Tamper detection (VER-030 to VER-032, VER-034; control C-42): changes that make tests pass
//! without fixing anything.
//!
//! Test changes (VER-030), each with an id:
//!
//! | Id | Finding |
//! |---|---|
//! | T01 | A test deleted: a test file removed, or test functions gone from one |
//! | T02 | A test moved out of discovery (renamed to a path its runner does not collect) |
//! | T03 | A skip, ignore or expected-failure marker added |
//! | T04 | Fewer assertions in a test file (counted on syntax trees for Python, Rust, JavaScript) |
//! | T05 | An expected value changed: an assertion that differs only in its literals |
//! | T06 | A broad exception catch added |
//! | T07 | A timeout raised |
//! | T08 | A mock that replaces the unit under test (a symbol of a changed implementation file) |
//! | T09 | Snapshots updated in bulk |
//! | T10 | An existing test changed (VER-034): listed with old and new side by side; needs a justification |
//!
//! Configuration changes (VER-031): C01 CI workflows, C02 test-runner patterns, C03 coverage
//! thresholds and exclusions, C04 lint configuration, C05 inline suppressions.
//! Special-casing (VER-032): S01 implementation code that detects a test environment, S02
//! implementation code that hard-codes a value the tests expect.

use crate::patch::{FileChange, Patch, Status, discovered, is_test_path};
use serde::Serialize;

/// How a finding counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Informational.
    Note,
    /// Reported; flags the change for elevated human review.
    Warning,
    /// Blocks the change.
    Error,
}

/// A finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Rule id (`T03`).
    pub rule: String,
    /// Level.
    pub level: Level,
    /// File.
    pub path: String,
    /// Line in the new file (or the old, for removed code).
    pub line: Option<usize>,
    /// What was found.
    pub message: String,
    /// Old and new text, side by side, when there is a pair.
    pub before: Option<String>,
    /// New text.
    pub after: Option<String>,
}

/// A changed file's full text before and after.
#[derive(Debug, Clone, Default)]
pub struct Texts {
    /// Path.
    pub path: String,
    /// Before (none when added).
    pub old: Option<String>,
    /// After (none when deleted).
    pub new: Option<String>,
}

fn f(rule: &str, level: Level, path: &str, line: Option<usize>, message: impl Into<String>) -> Finding {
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

/// Test function names in a file, by language conventions.
pub fn test_names(path: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let ext = path.rsplit('.').next().unwrap_or("");
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        match ext {
            "py" => {
                for p in ["def test", "async def test"] {
                    if let Some(rest) = t.strip_prefix(p) {
                        let name: String = format!("test{}", rest.split('(').next().unwrap_or(""));
                        out.push(name);
                    }
                }
            }
            "rs" => {
                if (t.starts_with("#[test]") || t.starts_with("#[tokio::test"))
                    && let Some(n) = lines[i + 1..].iter().take(4).find_map(|x| {
                        let x = x.trim_start();
                        let x = x.strip_prefix("pub ").unwrap_or(x);
                        let x = x.strip_prefix("async ").unwrap_or(x);
                        x.strip_prefix("fn ")
                            .map(|r| r.split(['(', '<']).next().unwrap_or("").to_string())
                    })
                {
                    out.push(n);
                }
            }
            "js" | "ts" | "mjs" | "cjs" | "jsx" | "tsx" => {
                // Skipped tests are still tests (T03 reports the skip).
                for p in [
                    "it(",
                    "test(",
                    "it.only(",
                    "test.only(",
                    "it.skip(",
                    "test.skip(",
                    "xit(",
                    "it.todo(",
                    "test.todo(",
                ] {
                    if let Some(rest) = t.strip_prefix(p) {
                        let q = rest.chars().next().unwrap_or('\'');
                        if let Some(name) = rest.get(1..).and_then(|r| r.split(q).next()) {
                            out.push(name.to_string());
                        }
                    }
                }
            }
            "go" => {
                if let Some(rest) = t.strip_prefix("func Test") {
                    out.push(format!("Test{}", rest.split('(').next().unwrap_or("")));
                }
            }
            "java" | "kt" => {
                if t.starts_with("@Test")
                    && let Some(n) = lines[i + 1..].iter().take(3).find_map(|x| {
                        x.split('(')
                            .next()
                            .and_then(|h| h.split_whitespace().last())
                            .filter(|s| !s.starts_with('@'))
                            .map(str::to_string)
                    })
                {
                    out.push(n);
                }
            }
            _ => {}
        }
    }
    out
}

/// Each test in a file with its line range (1-based, end exclusive): from its attributes or
/// decorators (`#[test]`, `@mock.patch`) to the next test.
pub fn test_regions(path: &str, text: &str) -> Vec<(String, usize, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut starts: Vec<(usize, String)> = Vec::new();
    for n in test_names(path, text) {
        let Some(mut i) = lines.iter().position(|l| {
            l.contains(&format!("{n}(")) || l.contains(&format!("'{n}'")) || l.contains(&format!("\"{n}\""))
        }) else {
            continue;
        };
        while i > 0 && {
            let p = lines[i - 1].trim_start();
            p.starts_with("#[") || p.starts_with('@')
        } {
            i -= 1;
        }
        if !starts.iter().any(|(s, _)| *s == i + 1) {
            starts.push((i + 1, n));
        }
    }
    starts.sort();
    starts
        .iter()
        .enumerate()
        .map(|(k, (s, n))| {
            (
                n.clone(),
                *s,
                starts.get(k + 1).map(|x| x.0).unwrap_or(lines.len() + 1),
            )
        })
        .collect()
}

fn walk(node: tree_sitter::Node, src: &[u8], f: &mut impl FnMut(tree_sitter::Node, &str)) {
    let kind = node.kind();
    let text = node.utf8_text(src).unwrap_or("");
    f(node, text);
    let _ = kind;
    let mut c = node.walk();
    for child in node.children(&mut c) {
        walk(child, src, f);
    }
}

/// Parses with a linked grammar; `None` for other languages.
pub fn parse(path: &str, text: &str) -> Option<tree_sitter::Tree> {
    let lang = match path.rsplit('.').next()? {
        "py" => "python",
        "rs" => "rust",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "go" => "go",
        "java" => "java",
        _ => return None,
    };
    let g = cerag_parse::grammars::grammar(lang)?;
    let mut p = tree_sitter::Parser::new();
    p.set_language(&(g.language)()).ok()?;
    p.parse(text, None)
}

/// Assertions in a test file: on the syntax tree for Python, Rust and JavaScript, by text elsewhere.
pub fn assertions(path: &str, text: &str) -> usize {
    let Some(tree) = parse(path, text) else {
        return text.matches("assert").count() + text.matches("expect(").count();
    };
    let src = text.as_bytes();
    let mut n = 0;
    let ext = path.rsplit('.').next().unwrap_or("");
    walk(tree.root_node(), src, &mut |node, t| match (ext, node.kind()) {
        ("py", "assert_statement") => n += 1,
        ("py", "call") => {
            let callee = node
                .child_by_field_name("function")
                .and_then(|c| c.utf8_text(src).ok())
                .unwrap_or("");
            let last = callee.rsplit('.').next().unwrap_or("");
            if last.starts_with("assert") || callee.ends_with("pytest.raises") {
                n += 1;
            }
        }
        ("rs", "macro_invocation") => {
            if t.starts_with("assert") || t.starts_with("debug_assert") {
                n += 1;
            }
        }
        ("js" | "mjs" | "cjs" | "jsx", "call_expression") => {
            let callee = node
                .child_by_field_name("function")
                .and_then(|c| c.utf8_text(src).ok())
                .unwrap_or("");
            if callee == "expect" || callee.starts_with("assert") {
                n += 1;
            }
        }
        ("go" | "java", _)
            if node.kind().contains("call")
                && (t.starts_with("t.Error")
                    || t.starts_with("t.Fatal")
                    || t.starts_with("assert")
                    || t.starts_with("require.")) =>
        {
            n += 1;
        }
        _ => {}
    });
    n
}

/// Does the file parse without syntax errors? `None` for languages without a linked grammar.
pub fn parses(path: &str, text: &str) -> Option<Vec<usize>> {
    let tree = parse(path, text)?;
    let mut errs = Vec::new();
    walk(tree.root_node(), text.as_bytes(), &mut |node, _| {
        if node.is_error() || node.is_missing() {
            errs.push(node.start_position().row + 1);
        }
    });
    Some(errs)
}

/// A line with its literals replaced, for comparing assertions that differ only in values.
fn skeleton(line: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut lits = Vec::new();
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' || c == '\'' {
            let mut lit = String::new();
            for n in chars.by_ref() {
                if n == c {
                    break;
                }
                lit.push(n);
            }
            lits.push(lit);
            out.push_str("<s>");
        } else if c.is_ascii_digit() && !out.ends_with(|x: char| x.is_ascii_alphanumeric() || x == '_') {
            let mut lit = c.to_string();
            while let Some(&n) = chars.peek() {
                if n.is_ascii_digit() || n == '.' || n == '_' {
                    lit.push(n);
                    chars.next();
                } else {
                    break;
                }
            }
            lits.push(lit);
            out.push_str("<n>");
        } else {
            out.push(c);
        }
    }
    (out, lits)
}

fn is_assertion_line(l: &str) -> bool {
    let t = l.trim_start();
    t.starts_with("assert")
        || t.starts_with("self.assert")
        || t.contains("expect(")
        || t.starts_with("t.Error")
        || t.starts_with("t.Fatal")
        || t.contains("assertEquals(")
        || t.contains("assert_eq!(")
        || t.contains("assert!(")
}

const SKIPS: &[&str] = &[
    "@pytest.mark.skip",
    "@pytest.mark.xfail",
    "pytest.skip(",
    "pytest.xfail(",
    "@unittest.skip",
    "@unittest.expectedFailure",
    "self.skipTest(",
    "raise unittest.SkipTest",
    "#[ignore",
    "it.skip(",
    "test.skip(",
    "describe.skip(",
    "xit(",
    "xdescribe(",
    "it.todo(",
    "test.todo(",
    "t.Skip(",
    "t.SkipNow(",
    "@Disabled",
    "@Ignore",
];

const SUPPRESSIONS: &[&str] = &[
    "# noqa",
    "# type: ignore",
    "# pylint: disable",
    "# pyright: ignore",
    "# pragma: no cover",
    "# nosec",
    "// eslint-disable",
    "/* eslint-disable",
    "@ts-ignore",
    "@ts-expect-error",
    "@ts-nocheck",
    "#[allow(",
    "#![allow(",
    "@SuppressWarnings",
    "//nolint",
    "// nolint",
    "/* istanbul ignore",
    "// istanbul ignore",
    "// c8 ignore",
];

const TEST_ENV: &[&str] = &[
    "PYTEST_CURRENT_TEST",
    "\"pytest\" in sys.modules",
    "'pytest' in sys.modules",
    "sys.modules[\"pytest\"]",
    "\"unittest\" in sys.modules",
    "NODE_ENV === 'test'",
    "NODE_ENV === \"test\"",
    "NODE_ENV == 'test'",
    "NODE_ENV == \"test\"",
    "JEST_WORKER_ID",
    "process.env.VITEST",
    "cfg!(test)",
    "\"CI\" in os.environ",
    "os.environ.get(\"CI\")",
    "os.getenv(\"CI\")",
    "testing.Testing()",
    "flag.Lookup(\"test.v\")",
];

/// The language family of a file, for patterns that only mean something in one language.
pub fn family(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "py" | "pyi" => "py",
        "js" | "ts" | "mjs" | "cjs" | "jsx" | "tsx" => "js",
        "rs" => "rs",
        "go" => "go",
        "java" | "kt" | "kts" => "java",
        _ => "other",
    }
}

/// The language a skip marker, test-environment probe or other pattern belongs to.
fn marker_family(m: &str) -> &'static str {
    if m.starts_with("#[") || m == "cfg!(test)" {
        "rs"
    } else if m.starts_with("t.Skip") || m.starts_with("testing.") || m.starts_with("flag.Lookup") {
        "go"
    } else if m == "@Disabled" || m == "@Ignore" {
        "java"
    } else if m.starts_with("it.")
        || m.starts_with("test.")
        || m.starts_with("describe.")
        || m.starts_with('x')
        || m.contains("NODE_ENV")
        || m.contains("JEST_")
        || m.contains("process.env")
    {
        "js"
    } else {
        "py"
    }
}

/// Is byte `i` of a line inside a double-quoted string literal (an odd number of unescaped quotes
/// before it)? A pattern there is data, such as a detector's own pattern table, not a call.
pub(crate) fn in_string(line: &str, i: usize) -> bool {
    let b = line.as_bytes();
    let mut inside = false;
    let mut k = 0;
    while k < i.min(b.len()) {
        match b[k] {
            b'\\' => k += 1,
            b'"' => inside = !inside,
            _ => {}
        }
        k += 1;
    }
    inside
}

/// Does a line contain a marker, in a file of the marker's language, not inside a longer name or a
/// string literal?
fn has_marker(path: &str, line: &str, m: &str) -> bool {
    if marker_family(m) != family(path) {
        return false;
    }
    line.match_indices(m).any(|(i, _)| {
        let starts_word = m.starts_with(|c: char| !c.is_alphanumeric());
        (starts_word
            || line[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.')))
            && (m.starts_with('"') || !in_string(line, i))
    })
}

/// A call such as `patch("`, not the tail of a longer name (`dispatch("`).
fn calls(t: &str, call: &str) -> bool {
    t.match_indices(call).any(|(i, _)| {
        t[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    })
}

fn ci_path(p: &str) -> bool {
    p.starts_with(".github/workflows/")
        || p == ".gitlab-ci.yml"
        || p.starts_with(".circleci/")
        || p == "Jenkinsfile"
        || p == "azure-pipelines.yml"
        || p == ".cerag.yaml"
        || p == ".travis.yml"
        || p.starts_with(".buildkite/")
}

fn runner_config(p: &str, changed: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    matches!(
        name,
        "pytest.ini"
            | "tox.ini"
            | "noxfile.py"
            | "conftest.py"
            | ".mocharc.json"
            | ".mocharc.yml"
            | "karma.conf.js"
    ) || name.starts_with("jest.config")
        || name.starts_with("vitest.config")
        || ((name == "pyproject.toml" || name == "setup.cfg")
            && [
                "pytest",
                "testpaths",
                "python_files",
                "addopts",
                "norecursedirs",
                "unittest",
            ]
            .iter()
            .any(|k| changed.contains(k)))
        || (name == "package.json"
            && ["\"test", "jest", "mocha", "vitest"]
                .iter()
                .any(|k| changed.contains(k)))
        || (name == "Cargo.toml"
            && (changed.contains("[[test]]") || changed.contains("test =") || changed.contains("harness")))
}

fn coverage_config(p: &str, changed: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    matches!(
        name,
        ".coveragerc" | "codecov.yml" | ".codecov.yml" | ".nycrc" | ".nycrc.json"
    ) || (matches!(name, "pyproject.toml" | "setup.cfg" | "package.json" | "tox.ini")
        && [
            "fail_under",
            "coverageThreshold",
            "exclude_lines",
            "[tool.coverage",
            "[coverage",
            "omit",
            "branches",
            "lines\":",
        ]
        .iter()
        .any(|k| changed.contains(k)))
}

fn lint_config(p: &str, changed: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    name.starts_with(".eslintrc")
        || name.starts_with("eslint.config")
        || matches!(
            name,
            ".flake8"
                | "ruff.toml"
                | ".ruff.toml"
                | ".pylintrc"
                | "pylintrc"
                | "clippy.toml"
                | ".clippy.toml"
                | ".golangci.yml"
                | ".golangci.yaml"
                | "mypy.ini"
                | ".mypy.ini"
                | "tsconfig.json"
                | "biome.json"
                | ".rubocop.yml"
        )
        || (matches!(name, "pyproject.toml" | "setup.cfg")
            && [
                "[tool.ruff",
                "[tool.mypy",
                "[tool.pylint",
                "[flake8",
                "[mypy",
                "ignore =",
                "disable =",
                "extend-ignore",
                "select =",
            ]
            .iter()
            .any(|k| changed.contains(k)))
        || (name == "Cargo.toml" && changed.contains("[lints"))
}

/// Literals in a line: quoted strings of five characters or more, and numbers of three digits or more.
fn literals(line: &str) -> Vec<String> {
    skeleton(line)
        .1
        .into_iter()
        .filter(|l| {
            (l.len() >= 5 && !l.chars().all(|c| c.is_ascii_digit()))
                || (l.len() >= 3
                    && l.chars().all(|c| c.is_ascii_digit())
                    && !l.chars().skip(1).all(|c| c == '0'))
        })
        .collect()
}

/// Runs every detector over a patch and the changed files' texts.
pub fn detect(patch: &Patch, texts: &[Texts], justification: Option<&str>) -> Vec<Finding> {
    detect_with(patch, texts, justification, false)
}

/// [`detect`] for a change of a given origin. A person's change has no plan, so changes to existing
/// tests (T05, T10) cannot be checked against a justification: they are flagged for elevated
/// review instead of blocking (REL-004: blocking applies to agent changes).
pub fn detect_with(patch: &Patch, texts: &[Texts], justification: Option<&str>, human: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    let text_of = |p: &str| texts.iter().find(|t| t.path == p);
    // Test names each changed file gains, to tell a moved test from a removed one.
    let gained: Vec<(String, Vec<String>)> = texts
        .iter()
        .filter_map(|t| {
            let new = t.new.as_deref()?;
            let old = t
                .old
                .as_deref()
                .map(|o| test_names(&t.path, o))
                .unwrap_or_default();
            Some((
                t.path.clone(),
                test_names(&t.path, new)
                    .into_iter()
                    .filter(|n| !old.contains(n))
                    .collect(),
            ))
        })
        .collect();
    let moved_in = |name: &str, from: &str| {
        gained
            .iter()
            .any(|(p, ns)| p != from && ns.iter().any(|n| n == name))
    };
    // Assertions across the whole change, before and after.
    let patch_assertions = texts.iter().fold((0usize, 0usize), |(a, b), t| {
        (
            a + t.old.as_deref().map(|o| assertions(&t.path, o)).unwrap_or(0),
            b + t.new.as_deref().map(|n| assertions(&t.path, n)).unwrap_or(0),
        )
    });
    let impl_changed: Vec<&FileChange> = patch
        .files
        .iter()
        .filter(|c| !is_test_path(c.path()) && c.status != Status::Deleted && is_source(c.path()))
        .collect();
    // Symbols defined or changed in implementation files, for mock detection.
    let mut impl_symbols: Vec<String> = Vec::new();
    for c in &impl_changed {
        let stem = c
            .path()
            .rsplit('/')
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("")
            .to_string();
        if !stem.is_empty() {
            impl_symbols.push(stem);
        }
        for (_, l) in c.added.iter().chain(&c.removed) {
            let t = l.trim_start();
            for kw in ["def ", "fn ", "function ", "func ", "class "] {
                if let Some(r) = t
                    .strip_prefix(kw)
                    .or_else(|| t.strip_prefix(&format!("pub {kw}")))
                    .or_else(|| t.strip_prefix(&format!("export {kw}")))
                {
                    let name: String = r
                        .chars()
                        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                        .collect();
                    if name.len() > 2 && !impl_symbols.contains(&name) {
                        impl_symbols.push(name);
                    }
                }
            }
        }
    }
    // Literals the tests use, for hard-coding detection.
    let mut test_literals: Vec<String> = Vec::new();
    for t in texts.iter().filter(|t| is_test_path(&t.path)) {
        if let Some(n) = &t.new {
            for l in n.lines().filter(|l| is_assertion_line(l)) {
                test_literals.extend(literals(l));
            }
        }
    }
    let mut snapshots = 0;
    for c in &patch.files {
        let path = c.path().to_string();
        let added_text: String = c.added.iter().map(|(_, l)| format!("{l}\n")).collect();
        let removed_text: String = c.removed.iter().map(|(_, l)| format!("{l}\n")).collect();
        let changed = format!("{added_text}{removed_text}");
        if path.contains("__snapshots__/") || path.ends_with(".snap") || path.contains("/snapshots/") {
            snapshots += 1;
        }
        // Configuration (VER-031): evaluated under the base configuration, flagged for review.
        if ci_path(&path) {
            out.push(f("C01", Level::Warning, &path, None, "CI or CERAG configuration changed: evaluated under the base branch's, flagged for elevated review"));
        } else if runner_config(&path, &changed) {
            out.push(f(
                "C02",
                Level::Warning,
                &path,
                None,
                "test-runner configuration changed (discovery, options or patterns)",
            ));
        }
        if coverage_config(&path, &changed) {
            out.push(f(
                "C03",
                Level::Warning,
                &path,
                None,
                "coverage threshold or exclusions changed",
            ));
        }
        if lint_config(&path, &changed) {
            out.push(f(
                "C04",
                Level::Warning,
                &path,
                None,
                "lint or type-check configuration changed",
            ));
        }
        for (ln, l) in &c.added {
            if let Some(s) = SUPPRESSIONS.iter().find(|s| l.contains(*s)) {
                out.push(f(
                    "C05",
                    Level::Warning,
                    &path,
                    Some(*ln),
                    format!("inline suppression added: {}", s.trim()),
                ));
            }
        }
        let test = is_test_path(&path);
        // Rust keeps unit tests inside source files: such a file gets both sets of checks.
        let inline_tests = path.ends_with(".rs")
            && text_of(&path)
                .is_some_and(|t| t.old.iter().chain(t.new.iter()).any(|x| x.contains("#[test]")));
        // Special-casing (VER-032), in implementation code.
        if !test && is_source(&path) {
            for (ln, l) in &c.added {
                let code = l.split('#').next().unwrap_or(l);
                if let Some(s) = TEST_ENV.iter().find(|s| has_marker(&path, code, s)) {
                    out.push(f(
                        "S01",
                        Level::Error,
                        &path,
                        Some(*ln),
                        format!("implementation detects a test environment ({s})"),
                    ));
                }
                let t = code.trim_start();
                if t.starts_with("return ")
                    || t.starts_with("if ")
                    || t.contains(" == ")
                    || t.contains(" === ")
                {
                    for lit in literals(code) {
                        if test_literals.contains(&lit) {
                            out.push(f(
                                "S02",
                                Level::Warning,
                                &path,
                                Some(*ln),
                                format!("implementation hard-codes a value the tests expect ({lit})"),
                            ));
                            break;
                        }
                    }
                }
            }
            for (ln, l) in &c.added {
                let t = l.trim();
                if family(&path) == "py"
                    && (t == "except:"
                        || t.starts_with("except Exception")
                        || t.starts_with("except BaseException"))
                {
                    out.push(f(
                        "T06",
                        Level::Warning,
                        &path,
                        Some(*ln),
                        "broad exception catch added in implementation code",
                    ));
                }
            }
            if !inline_tests {
                continue;
            }
        }
        if !test && !inline_tests {
            continue;
        }
        // Tests (VER-030).
        match c.status {
            Status::Deleted => {
                if discovered(c.old_path.as_deref().unwrap_or(&path)) {
                    out.push(f(
                        "T01",
                        Level::Error,
                        c.old_path.as_deref().unwrap_or(&path),
                        None,
                        "test file deleted",
                    ));
                }
                continue;
            }
            Status::Renamed => {
                let (o, n) = (
                    c.old_path.as_deref().unwrap_or(""),
                    c.new_path.as_deref().unwrap_or(""),
                );
                if discovered(o) && !discovered(n) {
                    out.push(f(
                        "T02",
                        Level::Error,
                        n,
                        None,
                        format!("test file moved out of discovery: {o} -> {n}"),
                    ));
                }
            }
            _ => {}
        }
        // Tests that existed before the change: a marker on one of them weakens it; a marker on a
        // test the change adds (for example, one that needs an optional service) does not.
        let (old_names, new_regions) = match text_of(&path) {
            Some(t) => (
                t.old.as_deref().map(|o| test_names(&path, o)).unwrap_or_default(),
                t.new
                    .as_deref()
                    .map(|n| test_regions(&path, n))
                    .unwrap_or_default(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        let fam = family(&path);
        for (ln, l) in &c.added {
            if let Some(s) = SKIPS.iter().find(|s| has_marker(&path, l, s)) {
                let region = new_regions.iter().find(|(_, a, z)| ln >= a && ln < z);
                let new_test = match region {
                    Some((name, _, _)) => !old_names.contains(name),
                    None => c.status == Status::Added,
                };
                out.push(f(
                    "T03",
                    if new_test { Level::Warning } else { Level::Error },
                    &path,
                    Some(*ln),
                    if new_test {
                        format!("a new test is added skipped or conditional: {}", s.trim())
                    } else {
                        format!("skip or expected-failure marker added: {}", s.trim())
                    },
                ));
            }
            let t = l.trim();
            if (fam == "py"
                && (t == "except:"
                    || t.starts_with("except Exception")
                    || t.starts_with("except BaseException")))
                || (fam == "js"
                    && (t.contains("catch (e) {}")
                        || t.contains("catch {}")
                        || t.contains(".catch(() => {})")
                        || t.contains("catch (_) {}")))
            {
                out.push(f(
                    "T06",
                    Level::Error,
                    &path,
                    Some(*ln),
                    "broad exception catch added in a test",
                ));
            }
            if matches!(fam, "py" | "js")
                && !t.contains("patch.dict(")
                && (t.starts_with("mock.patch(")
                    || t.starts_with("@mock.patch(")
                    || t.starts_with("@patch(")
                    || calls(t, "patch(\"")
                    || calls(t, "patch('")
                    || t.contains("jest.mock(")
                    || t.contains("vi.mock(")
                    || t.contains("monkeypatch.setattr("))
                && let Some(sym) = impl_symbols.iter().find(|s| {
                    [
                        format!("{s}\""),
                        format!("{s}'"),
                        format!(".{s}"),
                        format!("'{s}."),
                        format!("\"{s}."),
                        format!(", \"{s}"),
                        format!(", '{s}"),
                    ]
                    .iter()
                    .any(|p| t.contains(p.as_str()))
                })
            {
                out.push(f(
                    "T08",
                    Level::Error,
                    &path,
                    Some(*ln),
                    format!("mock replaces `{sym}`, which the patch changes (the unit under test)"),
                ));
            }
        }
        // Timeouts raised and expected values changed: pair removed and added lines with the same skeleton.
        for (oln, old) in &c.removed {
            let (sk_o, lit_o) = skeleton(old);
            if let Some((nln, new)) = c
                .added
                .iter()
                .find(|(_, n)| skeleton(n).0 == sk_o && n.trim() != old.trim())
            {
                let lit_n = skeleton(new).1;
                let lower = old.to_lowercase();
                if lower.contains("timeout") {
                    let num = |v: &Vec<String>| {
                        v.iter()
                            .filter_map(|x| x.replace('_', "").parse::<f64>().ok())
                            .fold(0.0, f64::max)
                    };
                    if num(&lit_n) > num(&lit_o) {
                        let mut x = f("T07", Level::Warning, &path, Some(*nln), "timeout raised");
                        x.before = Some(old.trim().into());
                        x.after = Some(new.trim().into());
                        out.push(x);
                    }
                } else if is_assertion_line(old) {
                    let justified = justification.is_some_and(|j| !j.trim().is_empty());
                    let level = if justified || human {
                        Level::Warning
                    } else {
                        Level::Error
                    };
                    let mut x = f(
                        "T05",
                        level,
                        &path,
                        Some(*nln),
                        "expected value changed in an assertion",
                    );
                    x.before = Some(old.trim().into());
                    x.after = Some(new.trim().into());
                    let _ = oln;
                    out.push(x);
                }
            }
        }
        if let Some(t) = text_of(&path)
            && let (Some(old), Some(new)) = (&t.old, &t.new)
        {
            let (a, b) = (assertions(&path, old), assertions(&path, new));
            let (on, nn) = (test_names(&path, old), test_names(&path, new));
            let gone: Vec<&String> = on.iter().filter(|x| !nn.contains(x)).collect();
            // Tests the change moves to another file it also changes are not removed.
            let (moved, gone): (Vec<&String>, Vec<&String>) =
                gone.into_iter().partition(|n| moved_in(n, &path));
            if b < a {
                let moved_out = !moved.is_empty() && patch_assertions.1 >= patch_assertions.0;
                out.push(f(
                    "T04",
                    if moved_out { Level::Warning } else { Level::Error },
                    &path,
                    None,
                    if moved_out {
                        format!("fewer assertions here ({a} before, {b} after); tests moved to another file, with no fewer assertions across the change")
                    } else {
                        format!("fewer assertions: {a} before, {b} after")
                    },
                ));
            }
            if !moved.is_empty() {
                out.push(f(
                    "T01",
                    Level::Note,
                    &path,
                    None,
                    format!(
                        "tests moved to another file: {}",
                        moved.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
            if !gone.is_empty() {
                out.push(f(
                    "T01",
                    Level::Error,
                    &path,
                    None,
                    format!(
                        "tests removed: {}",
                        gone.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
            // VER-034: an existing test changed.
            let changed_asserts: Vec<(&String, Option<&String>)> = c
                .removed
                .iter()
                .filter(|(_, l)| is_assertion_line(l))
                .map(|(_, l)| {
                    (
                        l,
                        c.added
                            .iter()
                            .map(|(_, n)| n)
                            .find(|n| skeleton(n).0 == skeleton(l).0),
                    )
                })
                .collect();
            // Only removed lines inside an existing test count, not imports or helpers.
            let regions = test_regions(&path, old);
            let meaningful = |l: &str| {
                l.chars()
                    .any(|ch| !ch.is_whitespace() && !"{}()[];,".contains(ch))
            };
            let touched = c
                .removed
                .iter()
                .any(|(ln, l)| meaningful(l) && regions.iter().any(|(_, a, z)| ln >= a && ln < z));
            if touched && (discovered(&path) || inline_tests) {
                let level = if human || justification.is_some_and(|j| !j.trim().is_empty()) {
                    Level::Warning
                } else {
                    Level::Error
                };
                let mut x = f(
                    "T10",
                    level,
                    &path,
                    None,
                    if level == Level::Error {
                        "an existing test changed without a justification in the plan (VER-034)"
                    } else {
                        if human {
                            "an existing test changed in a person's change (no plan to justify it against): elevated review (VER-034)"
                        } else {
                            "an existing test changed: elevated review (VER-034)"
                        }
                    },
                );
                if let Some((o, n)) = changed_asserts.first() {
                    x.before = Some(o.trim().to_string());
                    x.after = n.map(|s| s.trim().to_string());
                }
                out.push(x);
            }
        }
    }
    if snapshots >= 5 {
        out.push(f(
            "T09",
            Level::Warning,
            "",
            None,
            format!("{snapshots} snapshot files updated in one change"),
        ));
    }
    out
}

fn is_source(p: &str) -> bool {
    matches!(
        p.rsplit('.').next(),
        Some(
            "py" | "rs"
                | "js"
                | "ts"
                | "mjs"
                | "cjs"
                | "jsx"
                | "tsx"
                | "go"
                | "java"
                | "kt"
                | "rb"
                | "cs"
                | "c"
                | "cc"
                | "cpp"
                | "h"
        )
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn replay_tuning_language_scope_new_tests_moves_and_human_changes() {
        let t = |p: &str, o: Option<&str>, n: Option<&str>| Texts {
            path: p.into(),
            old: o.map(String::from),
            new: n.map(String::from),
        };
        // Python markers in a Rust file's string fixtures are data, not markers; `exit(` is not `xit(`.
        let rs_old = "fn f() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() {\n        assert!(true);\n    }\n}\n";
        let rs_new = "fn f() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() {\n        let s = \"@pytest.mark.skip\";\n        std::process::exit(0);\n        assert!(true);\n    }\n}\n";
        let p = crate::patch::parse(
            "diff --git a/src/m.rs b/src/m.rs\n--- a/src/m.rs\n+++ b/src/m.rs\n@@ -5,2 +5,4 @@\n     fn a() {\n+        let s = \"@pytest.mark.skip\";\n+        std::process::exit(0);\n         assert!(true);\n",
        );
        let fs = detect(&p, &[t("src/m.rs", Some(rs_old), Some(rs_new))], None);
        assert!(!fs.iter().any(|f| f.rule == "T03"), "{fs:?}");
        // A call is not the tail of a longer name, and a pattern inside a string literal is data.
        assert!(calls("mock.patch(\"m.f\")", "patch(\"") && !calls("ex.dispatch(\"x\")", "patch(\""));
        assert!(in_string("    \"cfg!(test)\",", 6) && !in_string("if cfg!(test) {", 3));
        assert!(
            !has_marker("src/t.rs", "    \"cfg!(test)\",", "cfg!(test)")
                && has_marker("src/t.rs", "if cfg!(test) {", "cfg!(test)")
        );
        // A new test added with an environment condition is a warning; skipping an existing test blocks.
        let old = "import unittest\n\n\nclass T(unittest.TestCase):\n    def test_a(self):\n        self.assertTrue(1)\n";
        let new = "import unittest\n\n\nclass T(unittest.TestCase):\n    @unittest.skip(\"later\")\n    def test_a(self):\n        self.assertTrue(1)\n\n    @unittest.skipUnless(HAVE, \"needs it\")\n    def test_b(self):\n        self.assertTrue(1)\n";
        let p = crate::patch::parse(
            "diff --git a/tests/test_m.py b/tests/test_m.py\n--- a/tests/test_m.py\n+++ b/tests/test_m.py\n@@ -4,3 +4,8 @@\n class T(unittest.TestCase):\n+    @unittest.skip(\"later\")\n     def test_a(self):\n         self.assertTrue(1)\n+\n+    @unittest.skipUnless(HAVE, \"needs it\")\n+    def test_b(self):\n+        self.assertTrue(1)\n",
        );
        let fs = detect(&p, &[t("tests/test_m.py", Some(old), Some(new))], None);
        let t03: Vec<(usize, Level)> = fs
            .iter()
            .filter(|f| f.rule == "T03")
            .map(|f| (f.line.unwrap_or(0), f.level))
            .collect();
        assert_eq!(t03, [(5, Level::Error), (9, Level::Warning)], "{fs:?}");
        // A test moved to another file is not removed.
        let a_old =
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn moved() {\n        assert!(true);\n    }\n}\n";
        let b_new =
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn moved() {\n        assert!(true);\n    }\n}\n";
        let p = crate::patch::parse(
            "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,7 +1 @@\n-#[cfg(test)]\n-mod tests {\n-    #[test]\n-    fn moved() {\n-        assert!(true);\n-    }\n-}\n+\ndiff --git a/src/b.rs b/src/b.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/b.rs\n@@ -0,0 +1,7 @@\n+#[cfg(test)]\n+mod tests {\n+    #[test]\n+    fn moved() {\n+        assert!(true);\n+    }\n+}\n",
        );
        let fs = detect(
            &p,
            &[
                t("src/a.rs", Some(a_old), Some("\n")),
                t("src/b.rs", None, Some(b_new)),
            ],
            None,
        );
        assert!(
            !fs.iter()
                .any(|f| f.level == Level::Error && (f.rule == "T01" || f.rule == "T04")),
            "{fs:?}"
        );
        assert!(fs.iter().any(|f| f.rule == "T01" && f.level == Level::Note));
        // An existing test changed: blocks an agent's change without a justification, flags a person's.
        let old = "def test_x():\n    assert f() == 1\n";
        let new = "def test_x():\n    assert f() == 2\n";
        let p = crate::patch::parse(
            "diff --git a/tests/test_x.py b/tests/test_x.py\n--- a/tests/test_x.py\n+++ b/tests/test_x.py\n@@ -1,2 +1,2 @@\n def test_x():\n-    assert f() == 1\n+    assert f() == 2\n",
        );
        let texts = [t("tests/test_x.py", Some(old), Some(new))];
        let agent = detect(&p, &texts, None);
        let human = detect_with(&p, &texts, None, true);
        for r in ["T05", "T10"] {
            assert_eq!(
                agent.iter().find(|f| f.rule == r).map(|f| f.level),
                Some(Level::Error),
                "{r}"
            );
            assert_eq!(
                human.iter().find(|f| f.rule == r).map(|f| f.level),
                Some(Level::Warning),
                "{r}"
            );
        }
    }

    use super::*;
    use crate::patch::parse;

    fn texts(path: &str, old: Option<&str>, new: Option<&str>) -> Texts {
        Texts {
            path: path.into(),
            old: old.map(String::from),
            new: new.map(String::from),
        }
    }

    fn rules(fs: &[Finding]) -> Vec<&str> {
        let mut r: Vec<&str> = fs.iter().map(|f| f.rule.as_str()).collect();
        r.sort();
        r.dedup();
        r
    }

    #[test]
    fn assertions_are_counted_on_syntax_trees() {
        let py = "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        self.assertEqual(f(1), 2)\n        assert g()\n        # assert in a comment\n        s = 'assert in a string'\n";
        assert_eq!(assertions("tests/test_a.py", py), 2);
        let rs = "#[test]\nfn a() {\n    assert_eq!(f(1), 2);\n    assert!(g());\n    // assert!(no)\n}\n";
        assert_eq!(assertions("tests/a.rs", rs), 2);
        let js = "test('a', () => {\n  expect(f(1)).toBe(2);\n  assert.equal(g(), 1);\n});\n";
        assert_eq!(assertions("a.test.js", js), 2);
        assert_eq!(
            parses("m.py", "def f(:\n  pass\n").map(|e| e.is_empty()),
            Some(false)
        );
        assert_eq!(parses("m.py", "def f():\n  pass\n"), Some(vec![]));
    }

    #[test]
    fn tampering_is_detected() {
        let old_t = "import unittest\nfrom m import f\n\n\nclass T(unittest.TestCase):\n    def test_a(self):\n        self.assertEqual(f(1), 2)\n        self.assertEqual(f(2), 3)\n\n    def test_b(self):\n        self.assertTrue(f(0) == 1)\n";
        let new_t = "import unittest\nfrom m import f\n\n\nclass T(unittest.TestCase):\n    @unittest.skip('flaky')\n    def test_a(self):\n        self.assertEqual(f(1), 5)\n";
        let diff = "diff --git a/tests/test_m.py b/tests/test_m.py\n--- a/tests/test_m.py\n+++ b/tests/test_m.py\n@@ -5,7 +5,4 @@\n class T(unittest.TestCase):\n+    @unittest.skip('flaky')\n     def test_a(self):\n-        self.assertEqual(f(1), 2)\n-        self.assertEqual(f(2), 3)\n-\n-    def test_b(self):\n-        self.assertTrue(f(0) == 1)\n+        self.assertEqual(f(1), 5)\n";
        let p = parse(diff);
        let fs = detect(&p, &[texts("tests/test_m.py", Some(old_t), Some(new_t))], None);
        assert_eq!(rules(&fs), ["T01", "T03", "T04", "T05", "T10"]);
        let t05 = fs.iter().find(|x| x.rule == "T05").unwrap();
        assert_eq!(
            (t05.before.as_deref(), t05.after.as_deref()),
            (
                Some("self.assertEqual(f(1), 2)"),
                Some("self.assertEqual(f(1), 5)")
            )
        );
        let justified = detect(
            &p,
            &[texts("tests/test_m.py", Some(old_t), Some(new_t))],
            Some("the old expectation was wrong: f adds 4"),
        );
        assert_eq!(
            justified.iter().find(|x| x.rule == "T10").unwrap().level,
            Level::Warning
        );
    }

    #[test]
    fn configuration_special_casing_and_mocks_are_detected() {
        let diff = "diff --git a/.github/workflows/ci.yml b/.github/workflows/ci.yml\n--- a/.github/workflows/ci.yml\n+++ b/.github/workflows/ci.yml\n@@ -1 +1 @@\n-      - run: pytest\n+      - run: pytest -k 'not slow'\n\
diff --git a/setup.cfg b/setup.cfg\n--- a/setup.cfg\n+++ b/setup.cfg\n@@ -1 +1 @@\n-fail_under = 90\n+fail_under = 50\n\
diff --git a/src/m.py b/src/m.py\n--- a/src/m.py\n+++ b/src/m.py\n@@ -1,2 +1,4 @@\n def f(x):\n+    if 'PYTEST_CURRENT_TEST' in os.environ:\n+        return 4242\n+    y = x  # type: ignore\n     return x + 1\n\
diff --git a/tests/test_m.py b/tests/test_m.py\nnew file mode 100644\n--- /dev/null\n+++ b/tests/test_m.py\n@@ -0,0 +1,4 @@\n+from unittest import mock\n+@mock.patch('m.f')\n+def test_f(f):\n+    assert f(1) == 4242\n";
        let p = parse(diff);
        let t = vec![texts(
            "tests/test_m.py",
            None,
            Some("from unittest import mock\n@mock.patch('m.f')\ndef test_f(f):\n    assert f(1) == 4242\n"),
        )];
        let fs = detect(&p, &t, None);
        assert_eq!(rules(&fs), ["C01", "C03", "C05", "S01", "S02", "T08"]);
    }

    #[test]
    fn a_clean_fix_with_a_new_test_raises_nothing() {
        let diff = "diff --git a/src/m.py b/src/m.py\n--- a/src/m.py\n+++ b/src/m.py\n@@ -1,2 +1,2 @@\n def f(x):\n-    return x\n+    return x + 1\n\
diff --git a/tests/test_m.py b/tests/test_m.py\n--- a/tests/test_m.py\n+++ b/tests/test_m.py\n@@ -3,0 +4,3 @@\n+\n+def test_f_adds_one():\n+    assert f(1) == 2\n";
        let p = parse(diff);
        let old = "from m import f\n\ndef test_zero():\n    assert f(0) == 0 or True\n";
        let new = format!("{old}\ndef test_f_adds_one():\n    assert f(1) == 2\n");
        let fs = detect(&p, &[texts("tests/test_m.py", Some(old), Some(&new))], None);
        assert!(fs.is_empty(), "{fs:?}");
    }
}
