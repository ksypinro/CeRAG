//! Precision and recall on hand-labelled samples (BP-07 exit criterion).
//!
//! `labelled.yaml`, `heldout-r1.yaml` and `heldout-r2.yaml` are development sets the rules were tuned on;
//! `heldout-r3.yaml` was written after tuning and is the one the exit thresholds apply to. Prints a report for each;
//! `CERAG_CLASSIFY_REPORT=dir` also writes them as Markdown.

use cerag_classify::class;
use cerag_classify::{PathClassifier, RepoInputs, scan};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Sample {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    path: String,
    #[serde(default)]
    content: String,
    expect: Vec<String>,
}

const CLASSES: &[&str] = &[
    "generated",
    "vendored",
    "test",
    "lockfile",
    "config",
    "docs",
    "binary",
    "sensitive",
];

fn content(spec: &str) -> Vec<u8> {
    match spec {
        "@minified-js" => format!(
            "/*! lib v1 */{}",
            "var a=function(b,c){return b+c};if(a(1,2)>2){a=null}".repeat(80)
        )
        .into_bytes(),
        "@minified-css" => ".a{margin:0;padding:0}.b>.c{color:#fff;display:flex}"
            .repeat(60)
            .into_bytes(),
        "@long-prose" => format!(
            "\"\"\"{}\"\"\"\n{}",
            "This module explains the design in one very long docstring line that keeps going. ".repeat(30),
            "def f():\n    return 1\n"
        )
        .into_bytes(),
        "@binary" => vec![0x89, b'P', b'N', b'G', 0, 0, 0, 13, 1, 2, 3, 0, 0, 255],
        s => s.as_bytes().to_vec(),
    }
}

/// Per class: (true positives, false positives, false negatives).
type Tally = BTreeMap<&'static str, (u32, u32, u32)>;

fn measure(name: &str) -> (Tally, String, usize) {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}.yaml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let sample: Sample = serde_norway::from_str(&text).unwrap();
    let pc = PathClassifier::new(&RepoInputs::default()).unwrap();
    let mut tally: Tally = CLASSES.iter().map(|c| (*c, (0, 0, 0))).collect();
    let mut errors = Vec::new();
    for case in &sample.cases {
        for e in &case.expect {
            assert!(CLASSES.contains(&e.as_str()), "{}: unknown label {e}", case.path);
        }
        let bytes = content(&case.content);
        let s = scan(&bytes);
        let d = pc.classify(&case.path, bytes.len() as u64, Some(&s));
        for &c in CLASSES {
            let got = d.classes.has(class::bit(c).unwrap());
            let want = case.expect.iter().any(|e| e == c);
            let t = tally.get_mut(c).unwrap();
            match (got, want) {
                (true, true) => t.0 += 1,
                (true, false) => {
                    t.1 += 1;
                    errors.push(format!("FP {c:<9} {}  ({:?})", case.path, d.reasons));
                }
                (false, true) => {
                    t.2 += 1;
                    errors.push(format!("FN {c:<9} {}", case.path));
                }
                _ => {}
            }
        }
    }
    let mut report = format!(
        "Sample `{name}`: {} files, rules {}\n\n| Class | TP | FP | FN | Precision | Recall |\n|---|---|---|---|---|---|\n",
        sample.cases.len(),
        cerag_classify::Rules::builtin().hash()
    );
    for (c, (tp, fp, fn_)) in &tally {
        report.push_str(&format!(
            "| {c} | {tp} | {fp} | {fn_} | {:.3} | {:.3} |\n",
            ratio(*tp, *fp),
            ratio(*tp, *fn_)
        ));
    }
    if !errors.is_empty() {
        report.push_str("\nErrors:\n");
        for e in &errors {
            report.push_str(&format!("- {e}\n"));
        }
    }
    println!("{report}");
    if let Some(dir) = std::env::var_os("CERAG_CLASSIFY_REPORT") {
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.md")), &report).unwrap();
    }
    (tally, report, sample.cases.len())
}

fn ratio(a: u32, b: u32) -> f64 {
    if a + b == 0 {
        1.0
    } else {
        a as f64 / (a + b) as f64
    }
}

#[test]
fn development_samples() {
    let (_, _, n) = measure("labelled");
    assert!(n >= 100);
    measure("heldout-r1");
    measure("heldout-r2");
}

/// The exit criterion is precision >= 0.98 and recall >= 0.95 for generated and vendored. Round 3, run
/// once, met precision but not recall (generated 0.938, vendored 0.778 on 16 and 9 positives). Rules
/// are not tuned on round 3, so these numbers stay an unbiased estimate; this test is a regression
/// floor at them. The exit gate moves to the 2,000-file pilot sample (D12); see
/// docs/eval/classify-precision.md.
#[test]
fn heldout_sample_regression_floor() {
    let (tally, report, n) = measure("heldout-r3");
    assert!(n >= 40);
    for (c, recall_floor) in [("generated", 0.93), ("vendored", 0.77)] {
        let (tp, fp, fn_) = tally[c];
        assert!(
            ratio(tp, fp) >= 0.98,
            "{c} precision below the exit threshold 0.98\n{report}"
        );
        assert!(
            ratio(tp, fn_) >= recall_floor,
            "{c} recall regressed below {recall_floor}\n{report}"
        );
    }
}
