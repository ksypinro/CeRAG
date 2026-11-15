//! Test discovery and `TESTS` edges (BP-16) on a small multi-language project, with precision and recall
//! of test-case discovery against the labels below. BP-21 measures on the pilot repositories.

mod common;

use cerag_cas::MemoryStore;
use cerag_link::model::Rule;
use cerag_link::{EdgeKind, LinkTable, Tier};
use std::collections::BTreeSet;

fn files() -> Vec<(String, String)> {
    let f = |p: &str, s: &str| (p.to_string(), s.to_string());
    vec![
        f(
            "pkg/store.py",
            "class Store:\n    def save(self, x):\n        return x\n\ndef parse_config(s):\n    return s\n\ndef test_helper_in_source():\n    pass\n",
        ),
        f(
            "tests/test_store.py",
            "from pkg.store import Store, parse_config\n\ndef make():\n    return Store()\n\ndef test_save():\n    s = Store()\n    s.save(1)\n\ndef test_parse_config():\n    assert parse_config('a')\n\nclass TestStore:\n    def test_round_trip(self):\n        make().save(2)\n    def helper(self):\n        pass\n",
        ),
        f(
            "tests/test_legacy.py",
            "import unittest\nfrom pkg.store import Store\n\nclass LegacyTest(unittest.TestCase):\n    def test_store(self):\n        Store()\n",
        ),
        f(
            "store/store.go",
            "package store\n\nfunc Open() int { return 1 }\n\nfunc TestNotATest() {}\n",
        ),
        f(
            "store/store_test.go",
            "package store\n\nimport \"testing\"\n\nfunc TestOpen(t *testing.T) { Open() }\n\nfunc BenchmarkOpen(b *testing.B) { Open() }\n\nfunc helper() {}\n",
        ),
        f(
            "src/lib.rs",
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn adds() { assert_eq!(add(1, 2), 3); }\n    fn not_a_test() {}\n}\n",
        ),
        f(
            "tests/it.rs",
            "#[test]\nfn integration() { mycrate::add(1, 2); }\n\nfn support() {}\n",
        ),
        f(
            "src/main/java/com/acme/Cart.java",
            "package com.acme;\n\npublic class Cart {\n    public int total() { return 0; }\n}\n",
        ),
        f(
            "src/test/java/com/acme/CartTest.java",
            "package com.acme;\n\nimport org.junit.jupiter.api.Test;\n\npublic class CartTest {\n    @Test\n    void total() { new Cart().total(); }\n\n    @org.junit.jupiter.params.ParameterizedTest\n    void totalWithItems() { new Cart().total(); }\n\n    private Cart fixture() { return new Cart(); }\n}\n",
        ),
        f(
            "app/Basket.kt",
            "package app\n\nclass Basket {\n    fun size(): Int = 0\n}\n",
        ),
        f(
            "app/BasketTest.kt",
            "package app\n\nimport org.junit.Test\n\nclass BasketTest {\n    @Test\n    fun size() { Basket().size() }\n\n    fun util() {}\n}\n",
        ),
        f(
            "App/Ledger.cs",
            "namespace App {\n    public class Ledger {\n        public int Sum() { return 0; }\n    }\n}\n",
        ),
        f(
            "App.Tests/LedgerTests.cs",
            "using Xunit;\nusing App;\nnamespace App.Tests {\n    public class LedgerTests {\n        [Fact]\n        public void Sum() { new Ledger().Sum(); }\n        [Theory]\n        public void SumMany() { new Ledger().Sum(); }\n        [Test]\n        public void NUnitCase() { }\n        public void Helper() { }\n    }\n}\n",
        ),
        f(
            "web/cart.ts",
            "export function total(items: number[]): number { return items.length; }\n",
        ),
        f(
            "web/cart.test.ts",
            "import { total } from './cart';\n\ndescribe('cart', () => {\n  it('totals', () => {\n    expect(total([1])).toBe(1);\n  });\n});\n",
        ),
        f("lib/math.cc", "int square(int x) { return x * x; }\n"),
        f("lib/math.h", "int square(int x);\n"),
        f(
            "lib/math_test.cc",
            "#include \"math.h\"\n#include <gtest/gtest.h>\n\nTEST(Math, Square) {\n  EXPECT_EQ(square(2), 4);\n}\n",
        ),
    ]
}

/// Labelled test cases: (path, name), with the file name for file-level frameworks. Test classes are
/// containers, not cases.
const CASES: [(&str, &str); 16] = [
    ("App.Tests/LedgerTests.cs", "NUnitCase"),
    ("tests/test_store.py", "test_save"),
    ("tests/test_store.py", "test_parse_config"),
    ("tests/test_store.py", "test_round_trip"),
    ("tests/test_legacy.py", "test_store"),
    ("store/store_test.go", "TestOpen"),
    ("store/store_test.go", "BenchmarkOpen"),
    ("src/lib.rs", "adds"),
    ("tests/it.rs", "integration"),
    ("src/test/java/com/acme/CartTest.java", "total"),
    ("src/test/java/com/acme/CartTest.java", "totalWithItems"),
    ("app/BasketTest.kt", "size"),
    ("App.Tests/LedgerTests.cs", "Sum"),
    ("App.Tests/LedgerTests.cs", "SumMany"),
    ("web/cart.test.ts", "cart.test.ts"),
    ("lib/math_test.cc", "TEST"),
];

fn found(t: &LinkTable) -> BTreeSet<(String, String)> {
    t.tests
        .cases
        .iter()
        .map(|&n| (t.node_path(n).to_string(), t.nodes.name[n as usize].clone()))
        .collect()
}

fn tests_of(t: &LinkTable, path: &str, name: &str) -> Vec<(String, String, Tier, Rule)> {
    let mut out = Vec::new();
    for n in t.find_name(name) {
        if t.node_path(n) != path {
            continue;
        }
        for e in t.in_edges(n).filter(|e| e.kind == EdgeKind::Tests) {
            out.push((
                t.node_path(e.src).to_string(),
                t.nodes.name[e.src as usize].clone(),
                e.tier,
                e.rule,
            ));
        }
    }
    out.sort();
    out
}

#[test]
fn test_cases_are_found_per_framework() {
    let store = MemoryStore::default();
    let mut fs = files();
    // `src/lib.rs` holds unit tests in a `tests` module; the classifier does not mark it, so only its
    // `#[test]` functions count, and only because the file is linked as a test through its module.
    fs.retain(|(p, _)| p != "src/lib.rs");
    let r = common::link_files(&store, &fs);
    let t = &r.table;
    let got = found(t);
    let want: BTreeSet<(String, String)> = CASES
        .iter()
        .filter(|(p, _)| *p != "src/lib.rs")
        .map(|(p, n)| (p.to_string(), n.to_string()))
        .collect();
    let tp = got.intersection(&want).count() as f64;
    let precision = tp / got.len().max(1) as f64;
    let recall = tp / want.len() as f64;
    eprintln!("test discovery on fixtures: precision {precision:.3}, recall {recall:.3}");
    eprintln!("missed: {:?}", want.difference(&got).collect::<Vec<_>>());
    eprintln!("extra: {:?}", got.difference(&want).collect::<Vec<_>>());
    assert!(precision >= 0.95, "precision {precision}");
    assert!(recall >= 0.95, "recall {recall}");
    // Frameworks.
    let fw = |p: &str| {
        t.tests
            .framework(t.files.iter().position(|f| f == p).unwrap() as u32)
            .map(String::from)
    };
    assert_eq!(fw("tests/test_store.py").as_deref(), Some("pytest"));
    assert_eq!(fw("tests/test_legacy.py").as_deref(), Some("unittest"));
    assert_eq!(fw("store/store_test.go").as_deref(), Some("go"));
    assert_eq!(
        fw("src/test/java/com/acme/CartTest.java").as_deref(),
        Some("junit")
    );
    assert_eq!(fw("App.Tests/LedgerTests.cs").as_deref(), Some("xunit"));
    assert_eq!(fw("web/cart.test.ts").as_deref(), Some("jest"));
    assert_eq!(fw("lib/math_test.cc").as_deref(), Some("gtest"));
    assert_eq!(fw("pkg/store.py"), None, "a source file is not a test file");
    assert_eq!(t.stats.test_cases as usize, got.len());
}

#[test]
fn classifier_flag_marks_test_files() {
    // A file the classifier marks as a test counts even when no path convention names it.
    let store = MemoryStore::default();
    let mut r = common::link_files(&store, &files());
    let t = &mut r.table;
    let lib = t.files.iter().position(|f| f == "src/lib.rs").unwrap() as u32;
    assert!(!t.tests.is_test_file(lib));
    let inputs = common::inputs_flagged(&store, &files(), &["src/lib.rs"]);
    let r = cerag_link::link(&store, &inputs, &Default::default(), &Default::default()).unwrap();
    let t = &r.table;
    assert!(t.tests.is_test_file(lib));
    assert!(found(t).contains(&("src/lib.rs".into(), "adds".into())));
    assert!(!found(t).contains(&("src/lib.rs".into(), "not_a_test".into())));
}

#[test]
fn tests_edges_by_call_import_and_naming() {
    let store = MemoryStore::default();
    let r = common::link_files(&store, &files());
    let t = &r.table;
    let save = tests_of(t, "pkg/store.py", "save");
    assert!(
        save.iter().any(|(p, n, tier, rule)| p == "tests/test_store.py"
            && n == "test_save"
            && *tier >= Tier::Candidate
            && *rule == Rule::TestCall),
        "{save:?}"
    );
    let cfg = tests_of(t, "pkg/store.py", "parse_config");
    assert!(
        cfg.iter().any(|(_, n, tier, rule)| n == "test_parse_config"
            && *tier == Tier::Resolved
            && *rule == Rule::TestCall),
        "{cfg:?}"
    );
    // The import of `Store` from the test file.
    let store_cls = tests_of(t, "pkg/store.py", "Store");
    assert!(
        store_cls
            .iter()
            .any(|(p, _, _, r)| p == "tests/test_store.py" && *r != Rule::TestNaming),
        "{store_cls:?}"
    );
    assert!(
        store_cls.iter().any(|(p, _, _, _)| p == "tests/test_legacy.py"),
        "{store_cls:?}"
    );
    // Go: same package, so the call resolves.
    let open = tests_of(t, "store/store.go", "Open");
    assert!(
        open.iter()
            .any(|(_, n, _, r)| n == "TestOpen" && *r == Rule::TestCall),
        "{open:?}"
    );
    // Java: the mirrored tree by naming, and the call.
    let cart = tests_of(t, "src/main/java/com/acme/Cart.java", "Cart.java");
    assert!(
        cart.iter().any(|(p, _, tier, r)| p.ends_with("CartTest.java")
            && *tier == Tier::Inferred
            && *r == Rule::TestNaming),
        "{cart:?}"
    );
    let total = tests_of(t, "src/main/java/com/acme/Cart.java", "total");
    assert!(
        total
            .iter()
            .any(|(_, n, _, r)| n == "total" && *r == Rule::TestCall),
        "{total:?}"
    );
    // Jest: the file is the case.
    let ts = tests_of(t, "web/cart.ts", "total");
    assert!(
        ts.iter()
            .any(|(p, n, _, _)| p == "web/cart.test.ts" && n == "cart.test.ts"),
        "{ts:?}"
    );
    // GoogleTest: naming finds the source file.
    let cc = tests_of(t, "lib/math.cc", "math.cc");
    assert!(cc.iter().any(|(p, _, _, _)| p == "lib/math_test.cc"), "{cc:?}");
    // Helpers inside test files are not test cases, and their uses are not attributed to tests.
    let make = tests_of(t, "tests/test_store.py", "make");
    assert!(make.is_empty(), "test files are not tested: {make:?}");
    // No edge leaves a non-test file.
    for e in (0..t.edges.src.len() as u32)
        .map(|e| t.edge(e))
        .filter(|e| e.kind == EdgeKind::Tests)
    {
        assert!(t.tests.is_test_file(t.nodes.file[e.src as usize]));
        assert!(!t.tests.is_test_file(t.nodes.file[e.dst as usize]));
    }
    assert!(t.stats.tests_edges > 0);
}

#[test]
fn ownership_is_stored_per_file() {
    let store = MemoryStore::default();
    let mut fs = files();
    fs.push((".github/CODEOWNERS".into(), "* @org/all\n/pkg/ @org/py\n".into()));
    fs.push(("web/OWNERS".into(), "web-team@example.com\n".into()));
    let r = common::link_files(&store, &fs);
    let t = &r.table;
    let of = |p: &str| {
        let i = t.files.iter().position(|f| f == p).unwrap() as u32;
        t.owners_of(i).map(|(r, o)| (r.source.clone(), o.join(" ")))
    };
    assert_eq!(
        of("pkg/store.py"),
        Some((".github/CODEOWNERS".into(), "@org/py".into()))
    );
    assert_eq!(
        of("web/cart.ts"),
        Some((".github/CODEOWNERS".into(), "@org/all".into()))
    );
}
