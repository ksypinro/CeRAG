//! End-to-end tests for `cerag config check`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cerag-cli-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, body) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    dir
}

fn run(dir: &Path, extra: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(["config", "check"])
        .arg(dir)
        .args(extra)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn valid_config_with_explain() {
    let dir = fixture(
        "valid",
        &[
            (
                ".cerag.yaml",
                "classification:\n  generated: [\"api/gen/**\"]\n  ignore: [\"big/**\"]\n",
            ),
            ("src/main.rs", "fn main() {}\n"),
            ("api/gen/client.ts", "// generated\n"),
            ("big/data.bin", "x"),
            ("vendor/lib/a.go", "package a\n"),
            ("config/.env", "SECRET=1\n"),
        ],
    );
    let (code, out) = run(&dir, &["--explain"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(": valid"), "{out}");
    assert!(
        out.contains(
            "6 scanned: 1 source, 1 generated, 1 vendored, 0 test, 1 sensitive, 1 ignored, 0 binary"
        ),
        "{out}"
    );
    assert!(
        out.contains("api/gen/client.ts  <- classification.generated[0] `api/gen/**`"),
        "{out}"
    );
    assert!(out.contains("vendor/lib/a.go  <- vendored.directory"), "{out}");
    assert!(out.contains("config/.env  <- sensitive.env"), "{out}");
    assert!(out.contains("secrets  0 findings in 0 files"), "{out}");
}

#[test]
fn secrets_are_reported_by_position_never_by_value() {
    let token = format!(
        "ghp_{}",
        "Zq8Rk2Lm5Np7Tv3Xw9Yb4Cd6Fh1Gj0Hs2KaP"
            .chars()
            .rev()
            .collect::<String>()
    );
    let dir = fixture(
        "secrets",
        &[
            ("deploy.sh", &format!("#!/bin/sh\nTOKEN={token}\n")),
            ("a.js", "let x\u{202E} = 1;\n"),
        ],
    );
    let (code, out) = run(&dir, &["--explain"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("secrets  1 findings in 1 files"), "{out}");
    assert!(out.contains("deploy.sh:2:7  github-token"), "{out}");
    assert!(!out.contains(&token), "secret printed: {out}");
}

#[test]
fn missing_config_uses_defaults() {
    let dir = fixture("defaults", &[("README.md", "hi\n")]);
    let (code, out) = run(&dir, &[]);
    assert_eq!(code, 0);
    assert!(out.contains("using defaults"), "{out}");
    assert!(out.contains("autonomy A0"), "{out}");
}

#[test]
fn invalid_config_fails_with_every_issue() {
    let dir = fixture(
        "invalid",
        &[(
            ".cerag.yaml",
            "change:\n  autonomy: A3\nbudgets:\n  T2: { tool_calls: 500 }\n",
        )],
    );
    let (code, out) = run(&dir, &[]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("change.autonomy: A3 needs `change.enabled: true`"),
        "{out}"
    );
    assert!(
        out.contains("budgets.T2.tool_calls: 500 exceeds the contract maximum of 25"),
        "{out}"
    );
}

#[test]
fn schema_command_prints_the_committed_schema() {
    let out = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(["config", "schema"])
        .output()
        .unwrap();
    let committed = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/schema/cerag-config.schema.json"),
    )
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), committed);
}
