//! The write profile end to end over a real repository, with the host runner over trusted
//! fixtures: workspace lifecycle, concurrent anchored edits, guards, run, check, propose,
//! formatting and structural renames.

use cerag_verify::runner::HostRunner;
use cerag_write::Session;
use serde_json::{Value, json};
use std::path::Path;

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn python_repo() -> tempfile::TempDir {
    let r = tempfile::tempdir().unwrap();
    cerag_verify::corpus::fixture(cerag_verify::corpus::Lang::Python, r.path());
    r
}

fn session(home: &Path, repo: &Path) -> Session {
    Session::new(home, repo, Box::new(HostRunner))
}

fn call(s: &mut Session, tool: &str, args: Value) -> Value {
    s.call(tool, &args)
        .unwrap_or_else(|e| panic!("{tool} {args}: {e:?}"))
}

fn anchor(s: &mut Session, ws: &str, path: &str, line: usize) -> String {
    let v = call(
        s,
        "workspace",
        json!({"action": "open", "workspace": ws, "path": path, "start": line, "end": line}),
    );
    v["text"].as_str().unwrap().split('|').next().unwrap().to_string()
}

#[test]
fn a_workspace_is_created_edited_snapshotted_restored_and_discarded() {
    let (repo, home) = (python_repo(), tempfile::tempdir().unwrap());
    let mut s = session(home.path(), repo.path());
    let ws = call(&mut s, "workspace", json!({"action": "create"}))["workspace"]
        .as_str()
        .unwrap()
        .to_string();
    let a = anchor(&mut s, &ws, "mathx.py", 16);
    assert!(a.starts_with("16#"), "{a}");
    let v = call(
        &mut s,
        "edit",
        json!({"workspace": ws, "operations": [{"op": "anchored", "path": "mathx.py", "anchor": a, "new": "    return a + b + 0\n"}]}),
    );
    assert_eq!(v["changed"][0]["path"], "mathx.py");
    let st = call(&mut s, "workspace", json!({"action": "status", "workspace": ws}));
    assert_eq!(st["changed"], json!([{"status": "M", "path": "mathx.py"}]));
    let snap = call(
        &mut s,
        "workspace",
        json!({"action": "snapshot", "workspace": ws}),
    )["snapshot"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &mut s,
        "edit",
        json!({"workspace": ws, "operations": [{"op": "create", "path": "extra.py", "content": "X = 1\n"}]}),
    );
    assert!(
        call(&mut s, "workspace", json!({"action": "diff", "workspace": ws}))["diff"]
            .as_str()
            .unwrap()
            .contains("extra.py")
    );
    call(
        &mut s,
        "workspace",
        json!({"action": "restore", "workspace": ws, "snapshot": snap}),
    );
    let d = call(&mut s, "workspace", json!({"action": "diff", "workspace": ws}))["diff"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(d.contains("a + b + 0") && !d.contains("extra.py"), "{d}");
    call(&mut s, "workspace", json!({"action": "restore", "workspace": ws}));
    assert!(
        call(&mut s, "workspace", json!({"action": "diff", "workspace": ws}))["diff"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    // The repository's own working tree and index are never touched.
    let status = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo.path())
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).trim().is_empty());
    call(&mut s, "workspace", json!({"action": "discard", "workspace": ws}));
    assert!(
        s.call("workspace", &json!({"action": "status", "workspace": ws}))
            .is_err()
    );
}

#[test]
fn concurrent_anchored_edits_to_one_line_let_exactly_one_through() {
    let (repo, home) = (python_repo(), tempfile::tempdir().unwrap());
    let mut s = session(home.path(), repo.path());
    let ws = call(&mut s, "workspace", json!({"action": "create"}))["workspace"]
        .as_str()
        .unwrap()
        .to_string();
    for round in 0..12 {
        // Both writers read the same anchor, then race to replace that line.
        let a = anchor(&mut s, &ws, "mathx.py", 16);
        let handles: Vec<_> = (0..2)
            .map(|w| {
                let (home, repo, ws, a) = (home.path().to_path_buf(), repo.path().to_path_buf(), ws.clone(), a.clone());
                std::thread::spawn(move || {
                    let mut s = session(&home, &repo);
                    s.call("edit", &json!({"workspace": ws, "operations": [{"op": "anchored", "path": "mathx.py", "anchor": a, "new": format!("    return a + b + {round}{w}\n")}], "format": false}))
                })
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let ok = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(ok, 1, "round {round}: {results:?}");
        let err = results.iter().find_map(|r| r.as_ref().err()).unwrap();
        assert_eq!(err.detail["kind"], "stale_anchor", "{err:?}");
        let text =
            std::fs::read_to_string(home.path().join("workspaces").join(&ws).join("mathx.py")).unwrap();
        assert_eq!(
            text.matches(&format!("return a + b + {round}")).count(),
            1,
            "exactly one write landed"
        );
    }
}

#[test]
fn guards_hold_through_the_tool() {
    let (repo, home) = (python_repo(), tempfile::tempdir().unwrap());
    std::fs::write(
        repo.path().join("schema_pb2.py"),
        "# Generated by the protocol buffer compiler.  DO NOT EDIT!\nX = 1\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("poetry.lock"), "# lock\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "gen"]);
    let mut s = session(home.path(), repo.path());
    let ws = call(&mut s, "workspace", json!({"action": "create"}))["workspace"]
        .as_str()
        .unwrap()
        .to_string();
    for (path, old) in [("schema_pb2.py", "X = 1"), ("poetry.lock", "# lock")] {
        let e = s.call("edit", &json!({"workspace": ws, "operations": [{"op": "replace", "path": path, "old": old, "new": "y"}]})).unwrap_err();
        assert_eq!(e.code, "refused", "{path}: {e:?}");
    }
    let e = s.call("edit", &json!({"workspace": ws, "operations": [{"op": "create", "path": "../escape.py", "content": "x"}]})).unwrap_err();
    assert_eq!(e.code, "refused");
    assert_eq!(
        s.call("run", &json!({"workspace": ws, "action": "install"}))
            .unwrap_err()
            .code,
        "refused"
    );
}

#[test]
fn run_check_and_propose() {
    let (repo, home) = (python_repo(), tempfile::tempdir().unwrap());
    let mut s = session(home.path(), repo.path());
    let ws = call(&mut s, "workspace", json!({"action": "create"}))["workspace"]
        .as_str()
        .unwrap()
        .to_string();
    // A broken change: run shows the failing test; check's test gate fails; propose refuses to queue it.
    call(
        &mut s,
        "edit",
        json!({"workspace": ws, "operations": [{"op": "replace", "path": "mathx.py", "old": "    return a + b\n", "new": "    return a - b\n"}]}),
    );
    let r = call(&mut s, "run", json!({"workspace": ws, "action": "test"}));
    assert_ne!(r["code"], 0);
    assert!(r["result"]["label"].as_str().unwrap().contains("untrusted"));
    let c = call(&mut s, "check", json!({"workspace": ws, "gates": ["G1", "G4"]}));
    let g4 = c["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["gate"] == "G4")
        .unwrap();
    assert_eq!(g4["status"], "failed", "{c}");
    let p = call(
        &mut s,
        "propose",
        json!({"workspace": ws, "title": "Speed up add", "kind": "refactor"}),
    );
    assert_eq!(p["queued"], false, "{p}");
    // A real fix with its test: verified, attested and queued.
    call(&mut s, "workspace", json!({"action": "restore", "workspace": ws}));
    call(
        &mut s,
        "edit",
        json!({"workspace": ws, "operations": [
            {"op": "replace", "path": "mathx.py", "old": "def mean(xs):\n", "new": "def double(x):\n    return 2 * x\n\n\ndef mean(xs):\n"},
            {"op": "replace", "path": "tests/test_mathx.py", "old": "from mathx import add, clamp, is_even, mean\n", "new": "from mathx import add, clamp, double, is_even, mean\n"},
            {"op": "replace", "path": "tests/test_mathx.py", "old": "    def test_add(self):\n", "new": "    def test_double(self):\n        self.assertEqual(double(4), 8)\n\n    def test_add(self):\n"}
        ]}),
    );
    let p = call(
        &mut s,
        "propose",
        json!({"workspace": ws, "title": "Add double", "kind": "feature"}),
    );
    assert_eq!(p["queued"], true, "{p}");
    let dir = home
        .path()
        .join("proposals")
        .join(p["proposal"].as_str().unwrap());
    let patch = std::fs::read(dir.join("change.patch")).unwrap();
    let env: cerag_verify::attest::Envelope =
        serde_json::from_slice(&std::fs::read(dir.join("attestation.intoto.json")).unwrap()).unwrap();
    let pem = std::fs::read_to_string(home.path().join("keys/attestation.pub.pem")).unwrap();
    let st = cerag_verify::attest::verify(&env, &cerag_verify::attest::raw_from_pem(&pem).unwrap(), &patch)
        .unwrap();
    assert_eq!(st["predicate"]["verdict"], "pass");
    let proposal: Value = serde_json::from_slice(&std::fs::read(dir.join("proposal.json")).unwrap()).unwrap();
    assert!(proposal["status"].as_str().unwrap().contains("proposer"));
    // Nothing was pushed: the repository has no new refs.
    let refs = std::process::Command::new("git")
        .args(["for-each-ref", "--format=%(refname)"])
        .current_dir(repo.path())
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&refs.stdout).contains("cerag/"));
}

#[test]
fn the_repository_formatter_runs_on_changed_files_only() {
    if std::process::Command::new("rustfmt")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipped: rustfmt not installed");
        return;
    }
    let (repo, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = repo.path();
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        r.join("src/lib.rs"),
        "pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n",
    )
    .unwrap();
    // An untouched file with its own odd formatting must stay as it is.
    std::fs::write(r.join("src/other.rs"), "pub fn   odd( ) {}\n").unwrap();
    std::fs::write(
        r.join(".cerag.yaml"),
        "version: 1\nbuild:\n  format_check: \"cargo fmt --check\"\n",
    )
    .unwrap();
    git(r, &["init", "-q"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "init"]);
    let mut s = session(home.path(), r);
    let ws = call(&mut s, "workspace", json!({"action": "create"}))["workspace"]
        .as_str()
        .unwrap()
        .to_string();
    let v = call(
        &mut s,
        "edit",
        json!({"workspace": ws, "operations": [{"op": "replace", "path": "src/lib.rs", "old": "    a + b\n}\n", "new": "    a + b\n}\npub fn sub(a:i64,b:i64)->i64{a-b}\n"}]}),
    );
    assert_eq!(v["formatter"]["reformatted"], json!(["src/lib.rs"]), "{v}");
    let dir = home.path().join("workspaces").join(&ws);
    assert!(
        std::fs::read_to_string(dir.join("src/lib.rs"))
            .unwrap()
            .contains("pub fn sub(a: i64, b: i64) -> i64 {\n    a - b\n}")
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("src/other.rs")).unwrap(),
        "pub fn   odd( ) {}\n"
    );
}

#[test]
fn renames_are_structural() {
    let (repo, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = repo.path();
    std::fs::create_dir_all(r.join("pkg")).unwrap();
    std::fs::write(
        r.join("pkg/a.py"),
        "def total(xs):\n    # total of xs\n    return sum(xs)\n",
    )
    .unwrap();
    std::fs::write(
        r.join("pkg/b.py"),
        "from pkg.a import total\n\nLABEL = \"total\"\nprint(total([1, 2]))\n",
    )
    .unwrap();
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n",
    )
    .unwrap();
    std::fs::write(
        r.join("src/lib.rs"),
        "mod util;\n\npub fn run() -> i64 {\n    util::helper(2)\n}\n",
    )
    .unwrap();
    std::fs::write(
        r.join("src/util.rs"),
        "/// helper doubles.\npub fn helper(x: i64) -> i64 {\n    x * 2\n}\n",
    )
    .unwrap();
    git(r, &["init", "-q"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", "init"]);
    let mut s = session(home.path(), r);
    let ws = call(&mut s, "workspace", json!({"action": "create"}))["workspace"]
        .as_str()
        .unwrap()
        .to_string();
    let dir = home.path().join("workspaces").join(&ws);
    // Python: the syntax tree renames identifiers in every Python file, not strings or comments.
    let v = call(
        &mut s,
        "edit",
        json!({"workspace": ws, "rename": {"path": "pkg/a.py", "line": 1, "column": 5, "new_name": "grand_total"}, "format": false}),
    );
    assert!(
        v["structural"]["method"]
            .as_str()
            .unwrap()
            .starts_with("syntax tree"),
        "{v}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("pkg/a.py")).unwrap(),
        "def grand_total(xs):\n    # total of xs\n    return sum(xs)\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("pkg/b.py")).unwrap(),
        "from pkg.a import grand_total\n\nLABEL = \"total\"\nprint(grand_total([1, 2]))\n"
    );
    // Rust: rust-analyzer, when installed, renames the definition and its use in another module.
    let v = call(
        &mut s,
        "edit",
        json!({"workspace": ws, "rename": {"path": "src/util.rs", "line": 2, "column": 8, "new_name": "twice"}, "format": false}),
    );
    let method = v["structural"]["method"].as_str().unwrap().to_string();
    eprintln!("rust rename via: {method}");
    assert!(
        std::fs::read_to_string(dir.join("src/util.rs"))
            .unwrap()
            .contains("pub fn twice(x: i64)")
    );
    assert!(
        std::fs::read_to_string(dir.join("src/lib.rs"))
            .unwrap()
            .contains("util::twice(2)")
    );
    assert!(
        std::fs::read_to_string(dir.join("src/util.rs"))
            .unwrap()
            .contains("/// helper doubles."),
        "comments untouched"
    );
    if cerag_write::structural::rust_analyzer(&dir).is_some() {
        assert!(method.starts_with("rust-analyzer"), "{method}");
    }
    // Not an identifier: refused.
    assert!(
        s.call(
            "edit",
            &json!({"workspace": ws, "rename": {"path": "pkg/a.py", "line": 2, "column": 7, "new_name": "x"}})
        )
        .is_err()
    );
}
