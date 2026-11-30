//! Local before-and-after test selection on checked-in indirect-reach targets.

use cerag_catalog::{
    Index, IngestOptions, ingest,
    runtime::{self, Point, Sample},
};
use cerag_git::Repo;
use cerag_tools::{Engine, Profile, RepoTarget, cursor::CursorKey, envelope::Data};
use cerag_verify::{
    coverage,
    runner::{HostRunner, Runner},
};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const SELECTED: &str = include_str!("../../../eval/sets/bp47-test-selection.jsonl");
const PYTHON: &str = include_str!("../src/runtime_profile.py");

#[derive(Deserialize)]
struct Label {
    language: String,
    target: String,
    tests: BTreeSet<String>,
}

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn git(repo: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false"
            ])
            .args(args)
            .current_dir(repo)
            .status()
            .unwrap()
            .success(),
        "{args:?}"
    );
}

fn fixtures(root: &Path) {
    for (path, content) in [
        ("py/logic.py", "def hidden_py():\n    return 1\n"),
        (
            "py/bridge.py",
            "def invoke():\n    return getattr(__import__('logic'), 'hidden_' + 'py')()\n",
        ),
        (
            "py/test_probe.py",
            "import unittest\nfrom bridge import invoke\nclass Probe(unittest.TestCase):\n    def test_selected(self):\n        self.assertEqual(invoke(), 1)\n",
        ),
        (
            "js/package.json",
            r#"{"name":"bp47-js","type":"module","scripts":{"test":"node --test"}}"#,
        ),
        (
            "js/logic.js",
            "export function hiddenJs() {\n  return 2;\n}\nexport function onlyInSecondCase() {\n  return 4;\n}\n",
        ),
        (
            "js/bridge.js",
            "export async function invoke() {\n  const key = ['hidden', 'Js'].join('');\n  const mod = './' + 'logic.js';\n  return (await import(mod))[key]();\n}\n",
        ),
        (
            "js/probe.test.js",
            "import test from 'node:test';\nimport assert from 'node:assert/strict';\nimport {invoke} from './bridge.js';\ntest('selected', async () => assert.equal(await invoke(), 2));\ntest('other', async () => { const mod = './' + 'logic.js'; assert.equal((await import(mod))['onlyIn' + 'SecondCase'](), 4); });\n",
        ),
        (
            "rs/Cargo.toml",
            "[package]\nname = \"bp47-runtime-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "rs/Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"bp47-runtime-fixture\"\nversion = \"0.1.0\"\n",
        ),
        ("rs/src/logic.rs", "pub fn hidden() -> u32 {\n    3\n}\n"),
        (
            "rs/src/lib.rs",
            "mod logic;\npub fn dispatch() -> fn() -> u32 {\n    let callbacks: [fn() -> u32; 1] = [logic::hidden];\n    callbacks[0]\n}\n",
        ),
        (
            "rs/tests/probe.rs",
            "#[test]\nfn selected() { assert_eq!(bp47_runtime_fixture::dispatch()(), 3); }\n",
        ),
    ] {
        write(root, path, content);
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn samples(root: &Path, labels: &[Label]) -> Vec<Sample> {
    labels
        .iter()
        .map(|label| {
            let test = label.tests.first().unwrap().clone();
            let (scope, mut sample) = match label.language.as_str() {
                "python" => {
                    let output = HostRunner
                        .run(
                            &root.join("py"),
                            &format!(
                                "python3 -c {} evidence.json unittest test_probe.py Probe.test_selected",
                                shell_quote(PYTHON),
                            ),
                        )
                        .unwrap();
                    assert_eq!(output.code, Some(0), "{}", output.text);
                    let mut value: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(root.join("py/evidence.json")).unwrap())
                            .unwrap();
                    value["test"] = json!(test);
                    ("py", serde_json::from_value::<Sample>(value).unwrap())
                }
                lang => {
                    let (scope, test_cmd) = if lang == "rust" {
                        (
                            "rs",
                            "cargo test --offline --locked --test probe selected -- --exact",
                        )
                    } else {
                        ("js", "node --test -- ./probe.test.js")
                    };
                    let dir = root.join(scope);
                    let output = HostRunner
                        .run(&dir, &coverage::sample_command(test_cmd).unwrap())
                        .unwrap();
                    assert_eq!(output.code, Some(0), "{}", output.text);
                    assert!(!output.killed);
                    let lines = coverage::parse(&output.text, dir.to_str());
                    assert!(!lines.is_empty(), "{lang}: {}", output.text);
                    let covered = lines
                        .into_iter()
                        .flat_map(|(path, (hits, _))| {
                            hits.into_iter().map(move |line| Point {
                                path: path.clone(),
                                line: line as u32,
                            })
                        })
                        .collect();
                    (
                        scope,
                        Sample {
                            test,
                            covered,
                            calls: vec![],
                        },
                    )
                }
            };
            let set_scope = |p: &mut Point| p.path = format!("{scope}/{}", p.path);
            sample.covered.iter_mut().for_each(set_scope);
            for call in &mut sample.calls {
                set_scope(&mut call.from);
                set_scope(&mut call.to);
            }
            sample
        })
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    true_positive: usize,
    false_positive: usize,
    false_negative: usize,
}

fn measure(e: &Engine, labels: &[Label], tool: &str) -> Counts {
    let mut counts = Counts::default();
    for label in labels {
        let output = cerag_tools::call(
            e,
            Profile::Full,
            tool,
            &json!({"symbol":label.target, "limit":100, "max_tokens":20000}),
            &Default::default(),
        )
        .unwrap();
        let picked: BTreeSet<_> = output
            .results
            .into_iter()
            .filter_map(|item| match item.data {
                Data::Test { id, .. } => Some(id),
                _ => None,
            })
            .collect();
        eprintln!("{tool} {} {picked:?}", label.language);
        counts.true_positive += picked.intersection(&label.tests).count();
        counts.false_positive += picked.difference(&label.tests).count();
        counts.false_negative += label.tests.difference(&picked).count();
    }
    counts
}

#[test]
#[ignore = "uses the host Python, Node, Rust and llvm-tools on trusted, offline fixtures"]
fn three_language_test_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    fixtures(&root);
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "indirect reach fixtures"]);
    let root = root.canonicalize().unwrap();
    let repo = Repo::open(&root).unwrap();
    let index = Index::open(tmp.path().join("index")).unwrap();
    let base = ingest(
        &repo,
        &index.store,
        &index.catalog,
        &IngestOptions {
            repo_name: "eval".into(),
            rev: "HEAD".into(),
            ref_name: "HEAD".into(),
            config_hash: "bp47 fixture".into(),
            isolation: Default::default(),
        },
    )
    .unwrap()
    .generation;
    let engine = Engine::new(
        index,
        CursorKey::from_bytes([15; 32]),
        vec![RepoTarget {
            root: root.clone(),
            name: "eval".into(),
        }],
    );
    let labels: Vec<Label> = SELECTED
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let before: Vec<_> = ["tests", "impact"]
        .map(|t| measure(&engine, &labels, t))
        .into_iter()
        .collect();
    let samples = samples(&root, &labels);
    let table = cerag_catalog::graph::load(&engine.index.store, &base)
        .unwrap()
        .unwrap();
    for sample in &samples {
        assert!(
            runtime::test_key(&table, &sample.test).is_some(),
            "{} is missing from {:?}",
            sample.test,
            table
                .tests
                .cases
                .iter()
                .map(|&n| (&table.nodes.qualified[n as usize], table.node_path(n)))
                .collect::<Vec<_>>()
        );
        assert!(!sample.covered.is_empty(), "{}", sample.test);
    }
    assert!(runtime::sample_test_key(&table, "js/probe.test.js#selected").is_none());
    assert!(
        samples
            .iter()
            .find(|sample| sample.test == "js/probe.test.js")
            .unwrap()
            .covered
            .iter()
            .any(|p| p.path == "js/logic.js" && p.line == 5)
    );
    runtime::publish(&engine.index, &repo, &base, "HEAD", &samples, None).unwrap();
    for (i, tool) in ["tests", "impact"].into_iter().enumerate() {
        let after = measure(&engine, &labels, tool);
        eprintln!("{tool}: static {:?}, runtime {after:?}", before[i]);
        assert!(after.true_positive > before[i].true_positive, "{tool}");
        assert_eq!(
            after,
            Counts {
                true_positive: 3,
                false_positive: 0,
                false_negative: 0
            },
            "{tool}"
        );
    }
}

#[test]
#[ignore = "requires the host sandbox launcher and Python"]
fn sandboxed_python_attachment() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    write(
        &root,
        ".cerag.yaml",
        "build:\n  test: python3 -m unittest test_probe.py\n",
    );
    write(&root, "logic.py", "def selected_value():\n    return 7\n");
    write(
        &root,
        "test_probe.py",
        "import unittest\nfrom logic import selected_value\nclass Case(unittest.TestCase):\n    def test_probe(self):\n        self.assertEqual(selected_value(), 7)\n",
    );
    git(&root, &["init", "-q"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "sandbox fixture"]);
    let cli = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_cerag"))
            .env("CERAG_HOME", tmp.path().join("state"))
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    cli(&["index"]);
    cli(&["buildenv", "validate", "--offline"]);
    cli(&["graph", "runtime", "--test", "test_probe.py#Case.test_probe"]);
    let text = cli(&["tests", "logic.py#selected_value", "--no-daemon", "--json"]);
    let result: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        result["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["data"]["signals"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s == "reported coverage"))),
        "{result}"
    );
}
