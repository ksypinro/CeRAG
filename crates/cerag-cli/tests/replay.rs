//! `cerag replay` and `cerag debug` from the real binary (BP-57): a recorded run replays identically
//! on the build and index that produced it, and a change in the index is reported call by call.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn cerag(home: &Path, record: Option<&Path>, args: &[&str]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cerag"));
    cmd.args(args)
        .env("CERAG_HOME", home)
        .env("CERAG_NO_DAEMON", "1")
        .env_remove("CERAG_LOG")
        .env_remove("CERAG_RECORD");
    if let Some(r) = record {
        cmd.env("CERAG_RECORD", r)
            .env("CERAG_RECORD_TAG", "t1.B1.shell.s0");
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_recorded_run_replays_identically_and_a_changed_index_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home, bundle) = (
        tmp.path().join("src"),
        tmp.path().join("home"),
        tmp.path().join("bundle"),
    );
    std::fs::create_dir_all(src.join("pkg")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(
        src.join("pkg/server.py"),
        "class HttpServer:\n    def handle_request(self, req):\n        return req\n",
    )
    .unwrap();
    std::fs::write(src.join("pkg/util.py"), "def retry(n):\n    return n\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = src.to_str().unwrap();
    assert_eq!(cerag(&home, None, &["index", repo]).0, 0);

    for args in [
        vec!["search", "handle_request", "--repo", repo],
        vec!["search", "retry", "--repo", repo],
        vec!["open", "pkg/util.py", "--repo", repo],
        vec!["open", "missing.py", "--repo", repo],
    ] {
        cerag(&home, Some(&bundle), &args);
    }
    for name in [
        "events.jsonl",
        "decisions.jsonl",
        "spans.jsonl",
        "processes.jsonl",
        "cassette/index.jsonl",
    ] {
        assert!(bundle.join(name).exists(), "{name}");
    }
    let events = std::fs::read_to_string(bundle.join("events.jsonl")).unwrap();
    assert_eq!(events.lines().count(), 4);
    assert!(events.lines().all(|l| l.contains("\"tag\":\"t1.B1.shell.s0\"")));
    let spans = std::fs::read_to_string(bundle.join("spans.jsonl")).unwrap();
    assert!(
        spans.contains("execute_tool search"),
        "tool spans are in the bundle"
    );
    let processes = std::fs::read_to_string(bundle.join("processes.jsonl")).unwrap();
    assert!(processes.contains("tool_manifest_hash"));

    // Same build, same index: identical, and the replay adds nothing to the bundle.
    let (code, out, err) = cerag(
        &home,
        None,
        &["replay", bundle.to_str().unwrap(), "--repo", repo, "--json"],
    );
    assert_eq!(code, 0, "{out}{err}");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (&report["calls"], &report["identical"], &report["different"]),
        (&4.into(), &4.into(), &0.into())
    );
    assert_eq!(report["same_generations"], true);

    // Without `--repo`, the workspace the bundle's manifest records (BP-58): the test runs from another
    // directory, so replaying against the current directory would differ on every call.
    let manifest = bundle.join("manifest.json");
    let before = std::fs::read_to_string(&manifest).ok();
    std::fs::write(
        &manifest,
        serde_json::json!({"v": 1, "workspace": repo}).to_string(),
    )
    .unwrap();
    let (code, out, err) = cerag(&home, None, &["replay", bundle.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{out}{err}");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["identical"], 4, "{out}");
    match before {
        Some(text) => std::fs::write(&manifest, text).unwrap(),
        None => std::fs::remove_file(&manifest).unwrap(),
    }
    assert_eq!(
        std::fs::read_to_string(bundle.join("events.jsonl"))
            .unwrap()
            .lines()
            .count(),
        4
    );

    // The code moves and the missing file appears: three calls now answer differently.
    std::fs::write(
        src.join("pkg/server.py"),
        "import os\n\n\nclass HttpServer:\n    def handle_request(self, req):\n        return req\n",
    )
    .unwrap();
    std::fs::write(src.join("pkg/util.py"), "def retry(n):\n    return n + 1\n").unwrap();
    std::fs::write(src.join("missing.py"), "x = 1\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "two"]);
    assert_eq!(cerag(&home, None, &["index", repo]).0, 0);
    let (code, out, _) = cerag(
        &home,
        None,
        &["replay", bundle.to_str().unwrap(), "--repo", repo, "--json"],
    );
    assert_eq!(code, 1, "{out}");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["same_generations"], false);
    let kind = |tool: &str, key: &str, value: &str| -> String {
        report["differences"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["tool"] == tool && d["args"][key] == value)
            .map(|d| d["kind"].as_str().unwrap().to_string())
            .unwrap_or_else(|| "identical".into())
    };
    assert_eq!(kind("search", "query", "handle_request"), "results_changed");
    assert_eq!(kind("open", "target", "missing.py"), "now_succeeds");
    assert_ne!(kind("open", "target", "pkg/util.py"), "identical");

    let (code, out, _) = cerag(&home, None, &["debug", "metrics", bundle.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(out.contains("tool.calls{tool=search,status=ok}"));
    assert!(bundle.join("metrics.json").exists());
    let (code, out, _) = cerag(&home, None, &["debug", "info", "--json"]);
    assert_eq!(code, 0);
    assert!(out.contains("tool_manifest_hash"));
}
