//! Graph accuracy against a SCIP index (BP-21): correct and wrong targets, import statements, recall
//! and impact, on a two-file project with a hand-built index.

mod common;

use cerag_cas::MemoryStore;
use cerag_link::accuracy::{Options, compare};
use cerag_link::scip::{Document, Encoding, Index, Occurrence, role};

const A: &str = "def helper():\n    return 1\n\n\ndef other():\n    return 2\n";
const B: &str = "from a import helper\n\n\ndef run():\n    return helper()\n";

fn occ(line: u32, start: u32, len: u32, symbol: &str, roles: i32) -> Occurrence {
    Occurrence {
        line,
        start,
        end_line: line,
        end: start + len,
        symbol: symbol.into(),
        roles,
    }
}

fn index(call_target: &str, extra: Vec<Occurrence>) -> Index {
    let a = Document {
        path: "a.py".into(),
        language: "python".into(),
        encoding: Encoding::Utf8,
        occurrences: vec![
            occ(0, 4, 6, "t python p 1 a/helper().", role::DEFINITION),
            occ(4, 4, 5, "t python p 1 a/other().", role::DEFINITION),
        ],
        ..Document::default()
    };
    let mut b_occ = vec![
        occ(0, 14, 6, "t python p 1 a/helper().", role::IMPORT),
        occ(3, 4, 3, "t python p 1 b/run().", role::DEFINITION),
        occ(4, 11, 6, call_target, 0),
    ];
    b_occ.extend(extra);
    let b = Document {
        path: "b.py".into(),
        language: "python".into(),
        encoding: Encoding::Utf8,
        occurrences: b_occ,
        ..Document::default()
    };
    Index {
        tool: "hand-built".into(),
        project_root: String::new(),
        documents: vec![a, b],
    }
}

#[test]
fn edges_are_judged_against_the_compiler() {
    let files = vec![
        ("a.py".to_string(), A.to_string()),
        ("b.py".to_string(), B.to_string()),
    ];
    let store = MemoryStore::default();
    let t = common::link_files(&store, &files).table;
    let text = |p: &str| files.iter().find(|f| f.0 == p).map(|f| f.1.clone());
    let opts = Options {
        examples: 5,
        ..Options::default()
    };
    // The compiler agrees: the call and the import both reach `helper`.
    let r = compare(&t, &index("t python p 1 a/helper().", vec![]), text, &opts);
    let py = &r.languages["python"];
    assert_eq!(py.files, 2);
    let calls = py.resolved_by_kind["CALLS"];
    assert_eq!((calls.correct, calls.judged()), (1, 1), "{py:#?}");
    let imports = py.resolved_by_kind["IMPORTS"];
    assert!(imports.correct >= 1 && imports.wrong_target == 0, "{py:#?}");
    assert_eq!(py.recall_code.gold, 2);
    assert_eq!(py.recall_code.resolved, 2, "{:#?}", r.examples);
    // The compiler says the call reaches `other`: CERAG's edge is wrong.
    let r = compare(&t, &index("t python p 1 a/other().", vec![]), text, &opts);
    let calls = r.languages["python"].resolved_by_kind["CALLS"];
    assert_eq!((calls.correct, calls.wrong_target), (0, 1));
    assert!(
        r.examples["wrong_target CALLS"][0].starts_with("b.py:5:11 helper -> a.py:1"),
        "{:?}",
        r.examples
    );
    // A reference the compiler sees and CERAG does not is a miss; to a library, it is not counted.
    let extra = vec![
        occ(1, 11, 1, "t python p 1 a/other().", 0),
        occ(4, 4, 6, "t python stdlib 3 builtins/len().", 0),
    ];
    let r = compare(&t, &index("t python p 1 a/helper().", extra), text, &opts);
    let py = &r.languages["python"];
    assert_eq!((py.recall_code.gold, py.recall_code.resolved), (3, 2));
    assert!(r.examples.contains_key("missed method"));
    // Impact: `helper` and `other` are used in b.py; the graph finds `helper` only, and the word
    // `other` does not occur in b.py, so the lexical baseline misses it too.
    assert_eq!(r.impact.symbols, 2);
    assert_eq!(
        (r.impact.resolved.tp, r.impact.resolved.fp, r.impact.resolved.fn_),
        (1, 0, 1)
    );
    assert_eq!(r.impact.lexical.recall(), Some(0.5));
    assert_eq!((r.impact.sites, r.impact.missed_sites_resolved), (3, 1));
}
