//! Secret detection and redaction (C-05, ING-080, SEC-034).

use cerag_classify::class::{self, ClassSet};
use cerag_classify::{ContentView, RenderOptions, Withheld, scan};
use cerag_testkit::secrets::{corpus, decoys};

#[test]
fn every_seeded_secret_is_found_and_redacted_with_line_structure_kept() {
    for seed in 1..=20u64 {
        for s in corpus(seed) {
            let r = scan(s.body.as_bytes());
            assert!(r.complete);
            assert!(
                r.secrets
                    .iter()
                    .any(|f| f.rule == s.rule && s.body[f.start as usize..f.end as usize].contains(&s.value)),
                "seed {seed}: {} not caught in {}: {:?}",
                s.rule,
                s.file,
                r.secrets
            );
            let view = ContentView::new(&s.body, &r, ClassSet(class::HAS_SECRETS)).unwrap();
            let out = view.render(&RenderOptions::default());
            assert!(!out.contains(&s.value), "seed {seed}: {} leaked: {out}", s.rule);
            assert!(
                out.contains(&format!("redacted:{}", s.rule)) || out.contains("redacted:"),
                "{out}"
            );
            assert_eq!(
                out.matches('\n').count(),
                s.body.matches('\n').count(),
                "line structure changed: {out}"
            );
            // Findings never carry the value.
            let stored = serde_json::to_string(&r).unwrap();
            assert!(!stored.contains(&s.value), "scan result stores the secret");
        }
    }
}

#[test]
fn decoys_are_not_flagged() {
    for d in decoys() {
        let r = scan(d.as_bytes());
        assert!(r.secrets.is_empty(), "false positive on {d:?}: {:?}", r.secrets);
    }
}

#[test]
fn only_the_value_is_redacted() {
    let s = &corpus(7)[0];
    let r = scan(s.body.as_bytes());
    let out = ContentView::new(&s.body, &r, ClassSet(0))
        .unwrap()
        .render(&RenderOptions::default());
    assert!(out.starts_with("AWS_ACCESS_KEY_ID = \""), "{out}");
    assert!(out.ends_with("\"\n"), "{out}");
}

#[test]
fn views_fail_closed() {
    let body = "fn main() {}\n";
    let r = scan(body.as_bytes());
    assert!(matches!(
        ContentView::new(body, &r, ClassSet(class::SENSITIVE)),
        Err(Withheld::Sensitive)
    ));
    assert!(matches!(
        ContentView::new(body, &r, ClassSet(class::BINARY)),
        Err(Withheld::Binary)
    ));
    assert!(matches!(
        ContentView::new(body, &r, ClassSet(class::UNSCANNED)),
        Err(Withheld::Unscanned)
    ));
    assert!(matches!(
        ContentView::new(body, &r, ClassSet(class::IGNORED)),
        Err(Withheld::Ignored)
    ));
    assert!(matches!(
        ContentView::new("fn main() {}\n\n", &r, ClassSet(0)),
        Err(Withheld::Mismatch)
    ));
    let mut incomplete = r.clone();
    incomplete.complete = false;
    assert!(matches!(
        ContentView::new(body, &incomplete, ClassSet(0)),
        Err(Withheld::Unscanned)
    ));
    let mut bad = r.clone();
    bad.secrets.push(cerag_classify::SecretRange {
        start: 5,
        end: 500,
        line: 1,
        col: 6,
        rule: "x".into(),
    });
    assert!(matches!(
        ContentView::new(body, &bad, ClassSet(0)),
        Err(Withheld::Mismatch)
    ));
}

#[test]
fn long_lines_are_truncated_with_a_marker() {
    let body = format!("short\n{}\nend\n", "y ".repeat(3000));
    let r = scan(body.as_bytes());
    let out = ContentView::new(&body, &r, ClassSet(0))
        .unwrap()
        .render(&RenderOptions::default());
    let lines: Vec<&str> = out.split('\n').collect();
    assert_eq!(lines.len(), 4);
    assert!(
        lines[1].ends_with("\u{27E6}line truncated: 6000 chars\u{27E7}"),
        "{}",
        &lines[1][lines[1].len() - 40..]
    );
    let view = ContentView::new(&body, &r, ClassSet(0)).unwrap();
    assert_eq!(view.render_lines(3, 3, &RenderOptions::default()), "end");
}
