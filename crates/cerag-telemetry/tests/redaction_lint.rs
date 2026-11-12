//! Runs the log redaction lint over every Rust file in the workspace (NFR-042).

use cerag_telemetry::redaction::scan_source;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let p = entry.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            rust_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_content_in_logs_or_spans() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files);
    rust_files(&root.join("fuzz"), &mut files);
    assert!(files.len() > 30, "found only {} files", files.len());
    let mut problems = Vec::new();
    for f in files {
        if f.ends_with("cerag-telemetry/src/redaction.rs") {
            continue; // holds the seeded examples for its own tests
        }
        let src = std::fs::read_to_string(&f).unwrap();
        for v in scan_source(&src) {
            problems.push(format!(
                "{}:{}: `{}` looks like content",
                f.display(),
                v.line,
                v.name
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "log redaction lint (see docs/telemetry.md):\n{}",
        problems.join("\n")
    );
}
