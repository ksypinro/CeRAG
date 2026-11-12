//! Hostile and random input (ING-082): no panics, bounded time, redaction holds, results deterministic.
//! The cargo-fuzz target `classify_scan` runs the same properties with coverage guidance.

use cerag_classify::class::ClassSet;
use cerag_classify::{ContentView, Limits, RenderOptions, Rules, scan, scan_with};
use cerag_testkit::secrets::{Lcg, corpus};
use std::time::{Duration, Instant};

fn check(bytes: &[u8]) {
    let r = scan(bytes);
    if let (_, Some(text)) = cerag_classify::decode(bytes)
        && r.complete
    {
        let out = ContentView::new(&text, &r, ClassSet(0))
            .unwrap()
            .render(&RenderOptions::default());
        for f in &r.secrets {
            let v = &text[f.start as usize..f.end as usize];
            if v.len() >= 8 {
                assert!(!out.contains(v), "secret survived rendering");
            }
        }
        assert_eq!(out.matches('\n').count(), text.matches('\n').count());
    }
}

#[test]
fn random_bytes_and_mutated_secrets() {
    let mut g = Lcg(99);
    for _ in 0..2_000 {
        let n = (g.next_u31() % 600) as usize;
        let bytes: Vec<u8> = (0..n).map(|_| g.next_u31() as u8).collect();
        check(&bytes);
    }
    let alphabet = "ab\n\t \"'=:-_/+.@AKIAghp_sk-ant-xoxb-eyJ-----BEGIN PRIVATE KEY\u{202E}\u{200B}\u{0430}";
    for _ in 0..2_000 {
        let n = (g.next_u31() % 400) as usize;
        check(g.string(alphabet, n).as_bytes());
    }
    for seed in 0..50 {
        for s in corpus(seed) {
            let mut b = s.body.into_bytes();
            for _ in 0..3 {
                if !b.is_empty() {
                    let i = (g.next_u31() as usize) % b.len();
                    b[i] = g.next_u31() as u8;
                }
            }
            check(&b);
        }
    }
}

#[test]
fn pathological_inputs_finish_quickly() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("one 8 MiB line", vec![b'a'; 8 << 20]),
        ("many tiny lines", b"\n".repeat(4 << 20)),
        (
            "unterminated key block",
            format!("-----BEGIN PRIVATE KEY-----\n{}", "QUJD\n".repeat(400_000)).into_bytes(),
        ),
        (
            "repeated key headers",
            "-----BEGIN PRIVATE KEY-----".repeat(100_000).into_bytes(),
        ),
        (
            "near-miss assignments",
            "password = \"".repeat(200_000).into_bytes(),
        ),
        ("bidi soup", "\u{202E}\u{2066}".repeat(500_000).into_bytes()),
        ("mixed-script soup", "a\u{0430}".repeat(1_000_000).into_bytes()),
    ];
    for (name, bytes) in cases {
        let t = Instant::now();
        let r = scan(&bytes);
        let took = t.elapsed();
        eprintln!("{name}: {took:?} complete={}", r.complete);
        assert!(took < Duration::from_secs(10), "{name} took {took:?}");
        assert!(r.unicode.len() <= Limits::default().max_unicode_flags, "{name}");
    }
}

#[test]
fn time_budget_fails_closed() {
    let limits = Limits {
        time_budget: Duration::ZERO,
        ..Limits::default()
    };
    let r = scan_with(
        "password = \"hunter2hunter2\"\n".repeat(1000).as_bytes(),
        Rules::builtin(),
        &limits,
    );
    assert!(!r.complete);
    assert!(r.incomplete_reason.unwrap().contains("time budget"));
}

#[test]
fn scans_are_deterministic() {
    let mut body = String::new();
    for s in corpus(3) {
        body.push_str(&s.body);
    }
    body.push_str("x\u{202E}y let p\u{0430}ss = 1;\n");
    cerag_testkit::assert_deterministic("scan", || serde_json::to_vec(&scan(body.as_bytes())).unwrap());
}
