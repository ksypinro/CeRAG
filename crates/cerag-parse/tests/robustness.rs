//! Error tolerance (ING-020), determinism (ING-026) and hostile input (SEC-051).

use cerag_parse::{ExtractOptions, Registry, extract_text};
use std::time::{Duration, Instant};

fn names(lang: &str, src: &str) -> (Vec<String>, u32) {
    let l = Registry::builtin().get(lang).unwrap();
    let f = extract_text(l, src.as_bytes(), &ExtractOptions::default()).unwrap();
    (
        f.outline.iter().map(|s| s.name.clone()).collect(),
        f.parse_status.error_count,
    )
}

/// Names, not qualified names: when recovery cuts a class short, members after the error may lose
/// their qualifier, but they are still found.
#[test]
fn broken_files_still_yield_symbols_for_well_formed_regions() {
    let cases = [
        (
            "python",
            "def before():\n    return 1\n\ndef broken(:\n    x = = 2\n\ndef after():\n    return 3\n",
            ["before", "after"],
        ),
        (
            "javascript",
            "function before() { return 1 }\nfunction broken( { let = ; }\nfunction after() { return 3 }\n",
            ["before", "after"],
        ),
        (
            "go",
            "package p\n\nfunc Before() int { return 1 }\n\nfunc Broken( {\n\nfunc After() int { return 3 }\n",
            ["Before", "After"],
        ),
        (
            "rust",
            "fn before() -> u8 { 1 }\nfn broken( -> { let = ; }\nfn after() -> u8 { 3 }\n",
            ["before", "after"],
        ),
        (
            "java",
            "class A {\n  void before() {}\n  void broken( { int = ; }\n  void after() {}\n}\n",
            ["before", "after"],
        ),
        (
            "typescript",
            "function before(): number { return 1 }\nfunction broken(: { }\nfunction after(): number { return 3 }\n",
            ["before", "after"],
        ),
        (
            "csharp",
            "class A {\n  void Before() {}\n  void Broken( { int = ; }\n  void After() {}\n}\n",
            ["Before", "After"],
        ),
        (
            "cpp",
            "int before() { return 1; }\nint broken( { int = ; }\nint after() { return 3; }\n",
            ["before", "after"],
        ),
        (
            "c",
            "int before(void) { return 1; }\nint broken( { int = ; }\nint after(void) { return 3; }\n",
            ["before", "after"],
        ),
        (
            "kotlin",
            "fun before(): Int = 1\nfun broken( { val = }\nfun after(): Int = 3\n",
            ["before", "after"],
        ),
    ];
    for (lang, src, expect) in cases {
        let (got, errors) = names(lang, src);
        assert!(errors > 0, "{lang}: no parse errors recorded");
        for e in expect {
            assert!(got.iter().any(|g| g == e), "{lang}: `{e}` missing from {got:?}");
        }
    }
}

#[test]
fn extraction_is_deterministic_across_runs_and_threads() {
    let suite = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let reg = Registry::builtin();
    for case in std::fs::read_dir(&suite).unwrap().filter_map(Result::ok) {
        let f = std::fs::read_dir(case.path().join("input"))
            .unwrap()
            .filter_map(Result::ok)
            .next()
            .unwrap();
        let name = f.file_name().to_string_lossy().into_owned();
        let bytes = std::fs::read(f.path()).unwrap();
        let lang = reg
            .detect(&name, Some(&bytes), &cerag_parse::Overrides::default())
            .map(|l| l.name.clone());
        let job = cerag_parse::Job {
            path: name.clone(),
            language: lang,
            bytes,
            occurrences: true,
            timeout_ms: 5_000,
        };
        cerag_testkit::assert_deterministic(&name, || {
            postcard::to_stdvec(&cerag_parse::worker::run_job(&job).unwrap()).unwrap()
        });
    }
}

#[test]
fn hostile_inputs_are_bounded() {
    let deep = format!("x = {}1{}\n", "[".repeat(50_000), "]".repeat(50_000));
    let long_line = format!("s = \"{}\"\n", "a".repeat(4 << 20));
    let many_defs: String = (0..20_000).map(|i| format!("def f{i}(): pass\n")).collect();
    let garbage: String = (0..200_000)
        .map(|i| ["(", "def", ":", "\n", "[", "'", "\"\"\""][i % 7])
        .collect();
    let l = Registry::builtin().get("python").unwrap();
    for (name, src) in [
        ("deep nesting", deep),
        ("4 MiB line", long_line),
        ("20k defs", many_defs),
        ("garbage", garbage),
    ] {
        let t = Instant::now();
        let f = extract_text(
            l,
            src.as_bytes(),
            &ExtractOptions {
                timeout: Duration::from_secs(2),
                ..ExtractOptions::default()
            },
        )
        .unwrap();
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "{name} took {:?}",
            t.elapsed()
        );
        if name == "deep nesting" {
            assert!(
                f.parse_status.depth_truncated
                    || f.parse_status.incomplete.is_some()
                    || f.parse_status.error_count > 0
                    || f.outline.is_empty()
            );
        }
        if name == "20k defs" && f.parse_status.incomplete.is_none() {
            assert_eq!(f.outline.len(), 20_000);
        }
    }
    let tiny = ExtractOptions {
        timeout: Duration::from_millis(1),
        ..ExtractOptions::default()
    };
    let big: String = (0..200_000).map(|i| format!("def f{i}(): pass\n")).collect();
    let f = extract_text(l, big.as_bytes(), &tiny).unwrap();
    assert!(
        f.parse_status.incomplete.is_some(),
        "the time budget did not stop the parse"
    );
}
