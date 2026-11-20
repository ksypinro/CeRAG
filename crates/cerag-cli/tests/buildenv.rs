//! Build environments (BP-35) through `cerag buildenv`, in the real sandbox (macOS):
//! - a Rust project validates from its conventions, offline;
//! - a Python project whose CI command cannot run here is synthesised with rollback, snapshotted,
//!   and used to generate synthetic tasks that break a test;
//! - `index_status` reports the build status (ING-073).
#![cfg(target_os = "macos")]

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

fn write(dir: &Path, rel: &str, text: &str) {
    std::fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
    std::fs::write(dir.join(rel), text).unwrap();
}

fn cerag(home: &Path, cwd: &Path, args: &[&str]) -> (bool, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(args)
        .current_dir(cwd)
        .env("CERAG_HOME", home)
        .env_remove("CERAG_LOG")
        .output()
        .unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).to_string(),
        String::from_utf8_lossy(&o.stderr).to_string(),
    )
}

#[test]
fn a_rust_project_validates_from_its_conventions() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, src) = (tmp.path().join("home"), tmp.path().join("hello"));
    write(
        &src,
        "Cargo.toml",
        "[package]\nname = \"hello\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        &src,
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"hello\"\nversion = \"0.1.0\"\n",
    );
    write(
        &src,
        "src/lib.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(2, 2), 4);\n    }\n}\n",
    );
    git(&src, &["init", "-q"]);
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "init"]);
    let (ok, out, err) = cerag(&home, &src, &["buildenv", "validate", "--offline"]);
    assert!(ok, "{out}\n{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["validation"]["status"], "success", "{out}");
    assert_eq!(v["validation"]["tests"]["passed"], 1);
    assert_eq!(v["detection"]["recipe"]["sources"]["test"], "convention");
    let steps: Vec<&str> = v["validation"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["net"].as_str().unwrap())
        .collect();
    assert_eq!(
        steps,
        ["closed", "closed", "closed"],
        "offline: no step had network"
    );
    let (_, status, _) = cerag(&home, &src, &["buildenv", "status"]);
    assert!(status.starts_with("build: validated at"), "{status}");
    // The user's checkout is untouched: validation ran in a scratch clone.
    assert!(!src.join("target").exists());
}

#[test]
fn a_python_project_is_synthesised_with_rollback_and_yields_tasks() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, src) = (tmp.path().join("home"), tmp.path().join("fx"));
    // First commit: clamp only. The second, a merged pull request, adds is_even and its test.
    let clamp = "def clamp(x, lo, hi):\n    if x < lo:\n        return lo\n    if x > hi:\n        return hi\n    return x\n";
    write(&src, "mathx.py", clamp);
    write(&src, "tests/__init__.py", "");
    let test_clamp = "import unittest\nfrom mathx import clamp\n\n\nclass T(unittest.TestCase):\n    def test_clamp(self):\n        self.assertEqual(clamp(5, 0, 3), 3)\n";
    write(&src, "tests/test_mathx.py", test_clamp);
    write(&src, "requirements.txt", "");
    write(
        &src,
        ".github/workflows/ci.yml",
        "name: ci\non: [push]\njobs:\n  test:\n    steps:\n      - run: make ci\n      - run: twine upload --password ${{ secrets.PYPI }}\n",
    );
    git(&src, &["init", "-q"]);
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "init (#1)"]);
    write(
        &src,
        "mathx.py",
        &format!("{clamp}\n\ndef is_even(n):\n    return n % 2 == 0\n"),
    );
    write(
        &src,
        "tests/test_mathx.py",
        &format!(
            "{}\n    def test_even(self):\n        self.assertTrue(is_even(4))\n        self.assertFalse(is_even(3))\n",
            test_clamp.replace("import clamp", "import clamp, is_even")
        ),
    );
    git(&src, &["commit", "-q", "-am", "Add is_even (#2)"]);

    let (ok, out, err) = cerag(
        &home,
        &src,
        &["buildenv", "validate", "--offline", "--synthesize", "--snapshot"],
    );
    assert!(ok, "{out}\n{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["detection"]["recipe"]["commands"]["test"], "make ci",
        "from CI, the secret step dropped"
    );
    assert_eq!(v["validation"]["status"], "failure", "make ci has no Makefile");
    let s = &v["synthesis"];
    assert_eq!(s["success"], true, "{s}");
    assert_eq!(s["recipe"]["commands"]["test"], "python -m unittest discover");
    let attempts = s["attempts"].as_array().unwrap();
    assert!(
        attempts
            .iter()
            .any(|a| a["proposal"]["command"] == "make ci" && a["kept"] == false),
        "failed attempts are rolled back"
    );
    assert!(
        s["container"]
            .as_str()
            .unwrap()
            .contains("CMD [\"/bin/sh\",\"-c\",\"python -m unittest discover\"]")
    );
    assert!(v["snapshot"].is_string());

    let tasks = tmp.path().join("tasks.jsonl");
    let (ok, out, err) = cerag(
        &home,
        &src,
        &[
            "buildenv",
            "faults",
            "--out",
            tasks.to_str().unwrap(),
            "--procedural",
            "10",
            "--reverted",
            "2",
        ],
    );
    assert!(ok, "{out}\n{err}");
    let kept: Vec<serde_json::Value> = std::fs::read_to_string(&tasks)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(!kept.is_empty(), "{err}");
    for t in &kept {
        assert_eq!(t["gating"], false);
        assert!(t["counts"]["failed"].as_u64().unwrap() >= 1, "{t}");
        assert!(t["patch"].as_str().unwrap().contains("a/mathx.py"), "{t}");
    }
    assert!(
        kept.iter().any(|t| t["failing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "tests.test_mathx.T.test_even")),
        "{kept:?}"
    );
    assert!(
        kept.iter().any(|t| t["method"] == "reverted_pr"
            && t["description"].as_str().unwrap().contains("Add is_even (#2)")),
        "{kept:?}"
    );
    assert_eq!(
        std::fs::read_to_string(src.join("mathx.py"))
            .unwrap()
            .matches("==")
            .count(),
        1,
        "the checkout is never mutated"
    );

    // index_status reports the build status (ING-073).
    let (ok, _, err) = cerag(&home, &src, &["index", "."]);
    assert!(ok, "{err}");
    let (ok, out, err) = cerag(&home, &src, &["index-status"]);
    assert!(ok, "{err}");
    assert!(out.contains("\"status\":\"validated\""), "{out}");
}
