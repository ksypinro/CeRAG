//! Test discovery and `TESTS` edges (GRA-050, BP-16).
//!
//! **Which files are tests.** Files the classifier marks as tests (BP-07), and files whose path follows
//! a convention: `test_*.py`, `*_test.py`, `*_test.go`, `*.test.ts`, `*.spec.js`, `__tests__/`,
//! `tests/`, `src/test/`, `*Test.java`, `*Tests.cs`, `*_test.cc` and the like.
//!
//! **Which symbols are test cases**, per framework:
//! - pytest and unittest: `test*` functions and methods (from the query pack);
//! - Go: `Test*`, `Benchmark*`, `Fuzz*`, `Example*` in `_test.go` files;
//! - Rust: functions with `#[test]`, `#[tokio::test]` or `#[rstest]`;
//! - JUnit and TestNG, Kotlin: methods annotated `@Test`, `@ParameterizedTest`, `@RepeatedTest`,
//!   `@TestFactory`;
//! - xUnit, NUnit, MSTest: methods with `[Fact]`, `[Theory]`, `[Test]`, `[TestCase]`, `[TestMethod]`;
//! - GoogleTest, Catch2, Boost.Test: `TEST`, `TEST_F`, `TEST_CASE` blocks, which parse as functions;
//! - Jest, Vitest, Mocha: test cases are calls (`it`, `test`, `describe`), so the file is the test case.
//!
//! **Edges**, from a test case to the code it exercises, by source (the source sets the tier):
//! - the test's resolved calls, instantiations and references into non-test code: `resolved`
//!   (`candidate` when the use is a candidate);
//! - the test file's imports of non-test code: `candidate`;
//! - naming conventions (`test_store.py` and `store.py`, `StoreTest.java` and `Store.java`): `inferred`.

use crate::model::{EdgeKind, Rule, Tier};
use crate::modules::Family;
use crate::summary::FileSummary;
use crate::table::EdgeRow;
use cerag_facts::{FactSegment, SymbolKind};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What a file contributes to test discovery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestInfo {
    /// The file is a test file.
    pub file: bool,
    /// Symbols (summary indices) that are test cases.
    pub cases: Vec<u32>,
    /// Test cases are calls at file level (Jest, GoogleTest): the file is the test case.
    pub file_level: bool,
    /// The framework, when recognisable: `pytest`, `unittest`, `go`, `cargo`, `junit`, `xunit`,
    /// `nunit`, `mstest`, `jest`, `gtest`, `catch2`.
    pub framework: String,
}

/// Whether a path names a test file by convention.
pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let dirs: Vec<&str> = lower.split('/').collect();
    let in_dir = |d: &str| dirs[..dirs.len().saturating_sub(1)].contains(&d);
    let stem = name.split('.').next().unwrap_or(name);
    in_dir("tests")
        || in_dir("test") && (in_dir("src") || lower.starts_with("test/"))
        || in_dir("__tests__")
        || in_dir("spec")
        || name.starts_with("test_") && name.ends_with(".py")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (name.ends_with(".java") || name.ends_with(".kt") || name.ends_with(".cs")) && {
            let s = path.rsplit('/').next().unwrap_or(path);
            let s = s.split('.').next().unwrap_or(s);
            s.ends_with("Test") || s.ends_with("Tests") || s.ends_with("IT") || s.starts_with("Test")
        }
}

const JVM_ANNOTATIONS: [&str; 4] = ["Test", "ParameterizedTest", "RepeatedTest", "TestFactory"];
const CS_ATTRIBUTES: [(&str, &str); 6] = [
    ("Fact", "xunit"),
    ("Theory", "xunit"),
    ("Test", "nunit"),
    ("TestCase", "nunit"),
    ("TestMethod", "mstest"),
    ("DataTestMethod", "mstest"),
];
const CALL_TESTS: [(&str, &str); 9] = [
    ("it", "jest"),
    ("test", "jest"),
    ("describe", "jest"),
    ("TEST", "gtest"),
    ("TEST_F", "gtest"),
    ("TEST_P", "gtest"),
    ("TEST_CASE", "catch2"),
    ("SCENARIO", "catch2"),
    ("BOOST_AUTO_TEST_CASE", "boost"),
];

/// Finds the test cases of one file. Cases are found in every file, since the classifier may mark a
/// file as a test that no path convention names; the link step keeps them only for test files.
pub fn detect(path: &str, facts: &FactSegment, flagged: bool) -> TestInfo {
    let fam = Family::of(&facts.language);
    let file = flagged || is_test_path(path);
    let mut info = TestInfo {
        file,
        ..TestInfo::default()
    };
    let callable = |k: SymbolKind| {
        matches!(
            k,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Test | SymbolKind::Constructor
        )
    };
    // Annotation and attribute names in a definition's header: occurrences between the start of the
    // definition and its name. Occurrences sorted by start make this a range lookup per symbol.
    let mut by_start: Vec<(u32, u32, &str)> = facts
        .occurrences
        .iter()
        .map(|o| (o.range.start, o.range.end, o.name.as_str()))
        .collect();
    by_start.sort_unstable();
    let header_names = |s: &cerag_facts::Symbol| -> Vec<&str> {
        let from = by_start.partition_point(|o| o.0 < s.body_range.start);
        by_start[from..]
            .iter()
            .take_while(|o| o.0 < s.name_range.start)
            .filter(|o| o.1 <= s.name_range.start)
            .map(|o| o.2)
            .collect()
    };
    // `#[test]` sits just before a Rust function, outside its range, with no other definition ending
    // in between.
    let mut ends: Vec<u32> = facts.outline.iter().map(|s| s.body_range.end).collect();
    ends.sort_unstable();
    let attr_before = |s: &cerag_facts::Symbol| -> bool {
        let start = s.body_range.start;
        let to = by_start.partition_point(|o| o.0 < start);
        by_start[..to].iter().rev().take(8).any(|o| {
            matches!(o.2, "test" | "rstest")
                && o.1 <= start
                && start - o.1 < 120
                && ends.partition_point(|&e| e <= o.1) == ends.partition_point(|&e| e <= start)
        })
    };
    let unittest = facts.imports.iter().any(|i| i.specifier == "unittest");
    for (i, s) in facts.outline.iter().enumerate() {
        let case = match fam {
            Family::Python => {
                if s.kind == SymbolKind::Test || callable(s.kind) && s.name.starts_with("test") {
                    info.framework = if unittest { "unittest" } else { "pytest" }.into();
                    true
                } else {
                    false
                }
            }
            Family::Go => {
                let go_case = path.ends_with("_test.go")
                    && callable(s.kind)
                    && ["Test", "Benchmark", "Fuzz", "Example"]
                        .iter()
                        .any(|p| s.name.starts_with(p));
                if go_case || s.kind == SymbolKind::Test {
                    info.framework = "go".into();
                }
                go_case || s.kind == SymbolKind::Test
            }
            Family::Rust => {
                let case = s.kind == SymbolKind::Test || callable(s.kind) && attr_before(s);
                if case {
                    info.framework = "cargo".into();
                }
                case
            }
            Family::Jvm => {
                let case = s.kind == SymbolKind::Test
                    || callable(s.kind) && header_names(s).iter().any(|n| JVM_ANNOTATIONS.contains(n));
                if case {
                    info.framework = "junit".into();
                }
                case
            }
            Family::CSharp => {
                let found = callable(s.kind)
                    .then(|| {
                        header_names(s)
                            .into_iter()
                            .find_map(|n| CS_ATTRIBUTES.iter().find(|(a, _)| *a == n).map(|(_, f)| *f))
                    })
                    .flatten();
                // The first framework seen names the file's runner.
                if let Some(f) = found
                    && info.framework.is_empty()
                {
                    info.framework = f.into();
                }
                found.is_some()
            }
            // GoogleTest and Catch2 macros parse as function definitions named after the macro.
            Family::C => {
                let found = callable(s.kind)
                    .then(|| {
                        CALL_TESTS
                            .iter()
                            .skip(3)
                            .find(|(n, _)| *n == s.name)
                            .map(|(_, f)| *f)
                    })
                    .flatten();
                // The first framework seen names the file's runner.
                if let Some(f) = found
                    && info.framework.is_empty()
                {
                    info.framework = f.into();
                }
                found.is_some()
            }
            _ => false,
        };
        if case {
            info.cases.push(i as u32);
        }
    }
    // Call-style frameworks: a test case is a call at file level.
    if info.cases.is_empty() {
        for o in &facts.occurrences {
            if o.role == Some(cerag_facts::Role::Call)
                && o.qualifier.is_none()
                && let Some((_, f)) = CALL_TESTS.iter().find(|(n, _)| *n == o.name)
            {
                let ok = match fam {
                    Family::Js => f == &"jest",
                    Family::C => f != &"jest",
                    _ => false,
                };
                if ok {
                    info.file_level = true;
                    if info.framework.is_empty() {
                        info.framework = (*f).into();
                    }
                }
            }
        }
        if fam == Family::Js && info.file_level && facts.imports.iter().any(|i| i.specifier == "vitest") {
            info.framework = "vitest".into();
        }
    }
    info
}

/// The file names a test file's subject may have, by convention: `test_store.py` gives `store.py`,
/// `StoreTest.java` gives `Store.java`, `store.test.ts` gives `store.ts`.
pub fn subject_names(test_path: &str) -> Vec<String> {
    let name = test_path.rsplit('/').next().unwrap_or(test_path);
    let (stem, ext) = match name.split_once('.') {
        Some((s, e)) => (s, e.rsplit('.').next().unwrap_or(e)),
        None => (name, ""),
    };
    let mut stems: Vec<String> = Vec::new();
    for (p, s) in [
        ("test_", ""),
        ("", "_test"),
        ("", "_tests"),
        ("", "Test"),
        ("", "Tests"),
        ("Test", ""),
        ("", "IT"),
    ] {
        if let Some(rest) = stem.strip_prefix(p).and_then(|r| r.strip_suffix(s))
            && !rest.is_empty()
            && (p, s) != ("", "")
        {
            stems.push(rest.to_string());
        }
    }
    if name.contains(".test.") || name.contains(".spec.") {
        stems.push(stem.to_string());
    }
    let exts: Vec<&str> = match ext {
        "cc" | "cpp" | "cxx" => vec![ext, "h", "hpp"],
        "ts" | "tsx" | "js" | "jsx" | "mjs" => vec![ext, "ts", "tsx", "js", "jsx"],
        e => vec![e],
    };
    let mut out = Vec::new();
    for s in stems {
        for e in &exts {
            let n = format!("{s}.{e}");
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

/// For a test file, the non-test files its name points at: same base name, preferring the nearest
/// directories (a mirrored `src/` tree or the parent of `tests/`). At most two.
pub fn subjects(
    test_path: &str,
    by_name: &HashMap<String, Vec<String>>,
    is_test: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut found: Vec<(usize, String)> = Vec::new();
    for n in subject_names(test_path) {
        for p in by_name.get(&n).into_iter().flatten() {
            if is_test(p) {
                continue;
            }
            // Shared trailing directories: a mirrored layout scores higher.
            let a: Vec<&str> = test_path.split('/').rev().skip(1).collect();
            let b: Vec<&str> = p.split('/').rev().skip(1).collect();
            let shared = a
                .iter()
                .zip(&b)
                .take_while(|(x, y)| x == y || matches!((**x, **y), ("test", "main") | ("tests", "src")))
                .count();
            let same_dir = a.first() == b.first();
            found.push((shared * 2 + same_dir as usize, p.clone()));
        }
    }
    found.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
    found.dedup_by(|x, y| x.1 == y.1);
    found.into_iter().take(2).map(|(_, p)| p).collect()
}

/// What test discovery found in a generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestIndex {
    /// Framework names; `file_test[f] = k > 0` means file `f` is a test file of framework `k - 1`
    /// (the empty name when the framework is unknown).
    pub frameworks: Vec<String>,
    /// Per file: 0 for a non-test file.
    pub file_test: Vec<u8>,
    /// Test-case nodes, sorted. File-level frameworks (Jest, GoogleTest) make the file node the case.
    pub cases: Vec<u32>,
}

impl TestIndex {
    /// Whether file `f` is a test file.
    pub fn is_test_file(&self, f: u32) -> bool {
        self.file_test.get(f as usize).is_some_and(|&k| k > 0)
    }

    /// The framework of test file `f`.
    pub fn framework(&self, f: u32) -> Option<&str> {
        let k = *self.file_test.get(f as usize)?;
        (k > 0).then(|| self.frameworks[k as usize - 1].as_str())
    }

    /// Whether node `n` is a test case.
    pub fn is_case(&self, n: u32) -> bool {
        self.cases.binary_search(&n).is_ok()
    }
}

fn norm(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// The name a test case's name points at: `test_parse_config` gives `parseconfig`, `TestParse` gives
/// `parse`, `testParse` gives `parse`; `None` when nothing is left.
fn case_subject(name: &str) -> Option<String> {
    let rest = name
        .strip_prefix("test_")
        .or_else(|| name.strip_prefix("Test"))
        .or_else(|| name.strip_prefix("test"))
        .or_else(|| name.strip_prefix("Benchmark"))?;
    let n = norm(rest);
    (n.len() >= 3).then_some(n)
}

/// Derives the test index and `TESTS` edges from the summaries and the resolved edges.
///
/// `flagged[f]` says whether the classifier marked file `f` as a test. Node `i < files.len()` is file
/// `i`; then each file's symbols follow in summary order.
pub(crate) fn derive(
    files: &[FileSummary],
    flagged: &[bool],
    node_file: &[u32],
    edges: &[EdgeRow],
) -> (TestIndex, Vec<EdgeRow>) {
    let nf = files.len() as u32;
    let mut offset = Vec::with_capacity(files.len());
    let mut next = nf;
    for f in files {
        offset.push(next);
        next += f.syms.len() as u32;
    }
    let mut idx = TestIndex {
        file_test: vec![0; files.len()],
        ..TestIndex::default()
    };
    // The case of each node in a test file: the node itself, an enclosing case, or the file for
    // file-level frameworks.
    let mut case_of: HashMap<u32, u32> = HashMap::new();
    for (fi, f) in files.iter().enumerate() {
        let t = &f.tests;
        if !(t.file || flagged.get(fi).copied().unwrap_or(false)) {
            continue;
        }
        let k = match idx.frameworks.iter().position(|x| *x == t.framework) {
            Some(k) => k,
            None => {
                idx.frameworks.push(t.framework.clone());
                idx.frameworks.len() - 1
            }
        };
        idx.file_test[fi] = (k + 1).min(255) as u8;
        let base = offset[fi];
        let is_case: Vec<bool> = {
            let mut v = vec![false; f.syms.len()];
            for &c in &t.cases {
                if let Some(x) = v.get_mut(c as usize) {
                    *x = true;
                }
            }
            v
        };
        for (j, &c) in is_case.iter().enumerate() {
            if c {
                idx.cases.push(base + j as u32);
            }
        }
        if t.file_level || t.cases.is_empty() && !t.framework.is_empty() {
            idx.cases.push(fi as u32);
        }
        for j in 0..f.syms.len() {
            let mut p = Some(j as u32);
            let mut found = None;
            while let Some(x) = p {
                if is_case[x as usize] {
                    found = Some(base + x);
                }
                p = f.syms[x as usize].parent;
            }
            if let Some(c) = found.or((t.file_level).then_some(fi as u32)) {
                case_of.insert(base + j as u32, c);
            }
        }
        if t.file_level {
            case_of.insert(fi as u32, fi as u32);
        }
    }
    idx.cases.sort_unstable();
    idx.cases.dedup();
    let test_node = |n: u32| idx.is_test_file(node_file[n as usize]);
    // (source, destination) to the best row.
    let mut best: HashMap<(u32, u32), EdgeRow> = HashMap::new();
    let mut put = |row: EdgeRow| {
        best.entry((row.0, row.1))
            .and_modify(|r| {
                if row.3 > r.3 {
                    *r = row;
                }
            })
            .or_insert(row);
    };
    for e in edges {
        let (s, d, kind, tier, fi, start, end, line, _) = *e;
        if test_node(d) || !idx.is_test_file(node_file[s as usize]) {
            continue;
        }
        match kind {
            EdgeKind::Calls | EdgeKind::Instantiates | EdgeKind::References if d >= nf => {
                if let Some(&c) = case_of.get(&s) {
                    put((c, d, EdgeKind::Tests, tier, fi, start, end, line, Rule::TestCall));
                }
            }
            EdgeKind::Imports if s < nf => {
                put((
                    s,
                    d,
                    EdgeKind::Tests,
                    Tier::Candidate,
                    fi,
                    start,
                    end,
                    line,
                    Rule::TestImport,
                ));
            }
            _ => {}
        }
    }
    // Naming conventions.
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    let mut file_of: HashMap<&str, u32> = HashMap::new();
    for (fi, f) in files.iter().enumerate() {
        file_of.insert(&f.path, fi as u32);
        if idx.file_test[fi] == 0 {
            let n = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
            by_name.entry(n).or_default().push(f.path.clone());
        }
    }
    for (fi, f) in files.iter().enumerate() {
        if idx.file_test[fi] == 0 {
            continue;
        }
        let subs = subjects(&f.path, &by_name, &|_| false);
        for sp in &subs {
            let sf = file_of[sp.as_str()];
            put((
                fi as u32,
                sf,
                EdgeKind::Tests,
                Tier::Inferred,
                fi as u32,
                0,
                0,
                1,
                Rule::TestNaming,
            ));
            // Test cases whose names point at a symbol of the subject file.
            let names: HashMap<String, Vec<u32>> = {
                let mut m: HashMap<String, Vec<u32>> = HashMap::new();
                for (j, s) in files[sf as usize].syms.iter().enumerate() {
                    m.entry(norm(&s.name))
                        .or_default()
                        .push(offset[sf as usize] + j as u32);
                }
                m
            };
            for &c in &f.tests.cases {
                let sym = &f.syms[c as usize];
                if let Some(target) = case_subject(&sym.name).and_then(|n| names.get(&n)) {
                    for &t in target.iter().take(2) {
                        put((
                            offset[fi] + c,
                            t,
                            EdgeKind::Tests,
                            Tier::Inferred,
                            fi as u32,
                            sym.at.range.start,
                            sym.at.range.end,
                            sym.at.line,
                            Rule::TestNaming,
                        ));
                    }
                }
            }
        }
    }
    let mut rows: Vec<EdgeRow> = best.into_values().collect();
    rows.sort_unstable_by_key(|r| (r.0, r.1));
    (idx, rows)
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn test_paths_by_convention() {
        for p in [
            "tests/test_api.py",
            "pkg/test_api.py",
            "pkg/api_test.py",
            "store/store_test.go",
            "src/a.test.ts",
            "web/__tests__/a.js",
            "src/test/java/a/StoreTest.java",
            "App.Tests/StoreTests.cs",
            "tests/it.rs",
            "lib/a.spec.js",
            "src/store_test.cc",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        for p in [
            "src/api.py",
            "src/testing.py",
            "src/contest.go",
            "src/main/java/a/Store.java",
            "lib/latest.js",
        ] {
            assert!(!is_test_path(p), "{p}");
        }
    }

    #[test]
    fn subject_names_by_convention() {
        assert_eq!(subject_names("tests/test_store.py"), ["store.py"]);
        assert_eq!(subject_names("store/store_test.go"), ["store.go"]);
        assert_eq!(subject_names("x/StoreTest.java"), ["Store.java"]);
        assert_eq!(
            subject_names("x/store.test.ts"),
            ["store.ts", "store.tsx", "store.js", "store.jsx"]
        );
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        for p in [
            "src/main/java/a/Store.java",
            "other/Store.java",
            "src/test/java/a/StoreTest.java",
        ] {
            by_name
                .entry(p.rsplit('/').next().unwrap().into())
                .or_default()
                .push(p.into());
        }
        let got = subjects("src/test/java/a/StoreTest.java", &by_name, &|p| is_test_path(p));
        assert_eq!(got[0], "src/main/java/a/Store.java", "the mirrored tree first");
    }
}
