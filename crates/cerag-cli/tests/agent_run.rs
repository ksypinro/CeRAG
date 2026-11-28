//! Offline managed CLI flows using a disposable Git repository.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    root: tempfile::TempDir,
    repo: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let home = root.path().join("cerag");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("hello.txt"), "before\n").unwrap();
        git(&["add", "hello.txt"]);
        git(&["commit", "-qm", "base"]);
        Self { root, repo, home }
    }

    fn file(&self, name: &str, json: Value) -> PathBuf {
        let path = self.root.path().join(name);
        std::fs::write(&path, json.to_string()).unwrap();
        path
    }

    fn command(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_cerag"))
            .args(args)
            .env("CERAG_HOME", &self.home)
            .env("CERAG_NO_DAEMON", "1")
            .env_remove("CERAG_RECORD")
            .env_remove("CERAG_LOG")
            .output()
            .unwrap()
    }

    fn planning() -> (Self, String) {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        cerag_verify::corpus::fixture(cerag_verify::corpus::Lang::Python, &repo);
        let config = repo.join(".cerag.yaml");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("change:\n  max_changed_files: 1\n  protected_paths: [mathx.py]\n");
        std::fs::write(&config, text).unwrap();
        std::fs::write(
            repo.join("CODEOWNERS"),
            "/mathx.py @org/math\n/tests/ @org/test\n",
        )
        .unwrap();
        for args in [
            vec!["add", ".cerag.yaml", "CODEOWNERS"],
            vec!["commit", "-qm", "plan policy"],
        ] {
            let out = cerag_git::git_command(Some(&repo))
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=t@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let fixture = Self {
            home: root.path().join("cerag"),
            root,
            repo,
        };
        let output = fixture.command(&["index", path(&fixture.repo)]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let generation = String::from_utf8(output.stdout)
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_owned();
        (fixture, generation)
    }

    fn cerag(&self, args: &[&str], success: bool) -> Value {
        let out = self.command(args);
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if success {
            serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)))
        } else {
            Value::Null
        }
    }

    fn start(&self, id: &str, mode: &str) {
        let p = self.file("start.json", json!({"task":"change fixture","requester":"fixture","repository":self.repo,
            "target":"HEAD","mode":mode,"allow_draft":true,"acceptance":[{"id":"edit","text":"change the fixture"}]}));
        self.cerag(&["run", "start", id, path(&p)], true);
    }

    fn action(&self, id: &str, action: Value) -> Value {
        let p = self.file("action.json", action);
        self.cerag(&["run", "action", id, path(&p)], true)
    }
}

fn path(file: &Path) -> &str {
    file.to_str().unwrap()
}

const EDIT: &str = r#"{"operations":[{"op":"replace","path":"hello.txt","old":"before","new":"after"}]}"#;

#[test]
fn external_mode_restores_the_checkpoint_and_reports_static_only() {
    let fixture = Fixture::new();
    fixture.start("external", "external");
    fixture.cerag(&["write", "propose", "{}", "--run", "external"], false);
    let prepared = fixture.action("external", json!({"op":"plan","args":{"paths":["hello.txt"]}}));
    let ws = prepared["workspace"].as_str().unwrap();
    let delegated = fixture.action(
        "external",
        json!({"op":"delegate_open","args":{"paths":["hello.txt"],"path":"hello.txt"}}),
    );
    assert_eq!(delegated["trust"], "data");
    let denied = fixture.file(
        "denied.json",
        json!({"op":"delegate_open","args":{"paths":["another.txt"],"path":"hello.txt"}}),
    );
    fixture.cerag(&["run", "action", "external", path(&denied)], false);
    fixture.cerag(&["write", "edit", EDIT, "--run", "external"], true);
    fixture.cerag(&["run", "cancel", "external"], true);
    let worktree = fixture.home.join("runs/external/private/workspaces").join(ws);
    std::fs::write(worktree.join("hello.txt"), "uncommitted\n").unwrap();
    fixture.cerag(&["run", "resume", "external"], true);
    assert_eq!(
        std::fs::read_to_string(worktree.join("hello.txt")).unwrap(),
        "after\n"
    );
    fixture.cerag(&["write", "check", "{}", "--run", "external"], true);
    fixture.action(
        "external",
        json!({"op":"review","args":{"summary":"reviewed","claims":[{"gate":"G4","passed":true}]}}),
    );
    let result = fixture.cerag(&["write", "propose", "{}", "--run", "external"], true);
    assert_eq!(result["execution_available"], false);
    assert_eq!(
        fixture.cerag(&["run", "status", "external"], true)["run"]["stop"],
        "blocked"
    );
    let replay = fixture.cerag(&["run", "replay", "external"], true);
    assert_eq!(replay["effects_executed"], 0);
    assert_eq!(replay["status"]["run"]["stop"], "blocked");
}

#[test]
fn recorded_mode_and_external_mode_share_the_static_handoff() {
    let fixture = Fixture::new();
    fixture.start("recorded", "reference");
    let replies = vec![
        json!({"op":"plan","args":{"paths":["hello.txt"]}}),
        json!({"op":"tool","args":{"name":"edit","args":serde_json::from_str::<Value>(EDIT).unwrap()}}),
        json!({"op":"tool","args":{"name":"check","args":{}}}),
        json!({"op":"review","args":{"summary":"reviewed"}}),
        json!({"op":"tool","args":{"name":"propose","args":{}}}),
    ]
    .into_iter()
    .map(|a| a.to_string())
    .collect::<Vec<_>>();
    let p = fixture.file("replies.json", json!(replies));
    let result = fixture.cerag(&["run", "drive", "recorded", path(&p)], true);
    assert_eq!(result["status"]["run"]["stop"], "blocked");
    assert!(result["status"]["usage"]["model_tokens"].as_u64().unwrap() > 0);
    assert_eq!(result["results"].as_array().unwrap().len(), 5);
}

#[test]
fn an_explicit_rebase_keeps_the_run_workspace_and_invalidates_earlier_checks() {
    use cerag_agent::record::Journal;
    use cerag_agent::run::Event;

    let fixture = Fixture::new();
    fixture.start("rebase", "external");
    let prepared = fixture.action("rebase", json!({"op":"plan","args":{"paths":["hello.txt"]}}));
    let ws = prepared["workspace"].as_str().unwrap();
    fixture.cerag(&["write", "edit", EDIT, "--run", "rebase"], true);
    let commit = |body: &str| {
        std::fs::write(fixture.repo.join("hello.txt"), body).unwrap();
        let out = Command::new("git")
            .current_dir(&fixture.repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(["commit", "-qam", "advanced target"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        cerag_git::Repo::open(&fixture.repo)
            .unwrap()
            .resolve("HEAD")
            .unwrap()
    };
    let conflict = commit("conflicting target change\n");
    // Supply typed local verification observations so this test can exercise rebase even
    // inside a host that disallows launching a second sandbox.
    let mut log = Journal::open(&fixture.home.join("runs/rebase")).unwrap();
    let candidate = log.run().candidate().unwrap().clone();
    for event in [
        Event::Formatted(candidate.clone()),
        Event::Checked(candidate.clone()),
        Event::Reviewed(candidate.clone()),
        Event::Verified(candidate),
        Event::TargetMoved,
    ] {
        log.transition(event, "fixture observation").unwrap();
    }
    drop(log);
    fixture.cerag(&["run", "rebase", "rebase", "wrong-commit"], false);
    fixture.cerag(&["run", "rebase", "rebase", &conflict], false);
    let prior = fixture.cerag(&["run", "status", "rebase"], true);
    assert_eq!(prior["run"]["state"], "await_rebase");
    assert_ne!(prior["run"]["base"], conflict);
    let worktree = fixture.home.join("runs/rebase/private/workspaces").join(ws);
    assert_eq!(
        std::fs::read_to_string(worktree.join("hello.txt")).unwrap(),
        "after\n"
    );
    let base = commit("before\n");
    fixture.cerag(&["run", "rebase", "rebase", &base], true);
    let result = fixture.cerag(&["run", "status", "rebase"], true);
    assert_eq!(result["workspace"], ws);
    assert_eq!(result["run"]["base"], base);
    assert_eq!(result["run"]["state"], "edit");
    fixture.cerag(&["write", "propose", "{}", "--run", "rebase"], false);
    let diff = fixture.cerag(
        &["write", "workspace", r#"{"action":"diff"}"#, "--run", "rebase"],
        true,
    );
    assert_eq!(diff["base"], base);
    assert!(diff["diff"].as_str().unwrap().contains("+after"));
}

#[test]
fn ci_proposal_stops_when_the_candidate_is_unchanged_or_rounds_are_exhausted() {
    use cerag_agent::record::{Entry, Journal};
    use cerag_agent::run::{Event, State, Stop};

    for exhausted in [false, true] {
        let fixture = Fixture::new();
        let config = fixture.file(
            "start-ci.json",
            json!({"task":"change fixture","requester":"fixture","repository":fixture.repo,
                "target":"HEAD","mode":"external","ci":true,"allow_draft":!exhausted}),
        );
        fixture.cerag(&["run", "start", "ci", path(&config)], true);
        fixture.action("ci", json!({"op":"plan","args":{"paths":["hello.txt"]}}));
        fixture.cerag(&["write", "edit", EDIT, "--run", "ci"], true);
        let bundle = fixture.home.join("runs/ci");
        let propose = || {
            fixture.cerag(&["write", "check", "{}", "--run", "ci"], true);
            fixture.action("ci", json!({"op":"review","args":{"summary":"reviewed"}}));
            // Supply independent verification as a typed fixture observation. The CLI still
            // runs the real check, review and proposal paths without a sandbox launcher.
            let mut log = Journal::open(&bundle).unwrap();
            let candidate = log.run().candidate().unwrap().clone();
            let seal = log
                .store(&serde_json::to_vec(&json!({"candidate":candidate})).unwrap())
                .unwrap();
            log.commit(vec![
                Entry::Artifact {
                    kind: "seal".into(),
                    content: seal,
                },
                Entry::Transition {
                    event: Event::Verified(candidate),
                    reason: "independent verification fixture".into(),
                },
            ])
            .unwrap();
            drop(log);
            fixture.cerag(&["write", "propose", "{}", "--run", "ci"], true)
        };
        let ci_result = |proposal: Value, passed| {
            let event = fixture.file(
                "ci-result.json",
                json!({"reservation":proposal["ci_reservation"],"passed":passed,"excerpt":"fixture CI"}),
            );
            fixture.cerag(&["run", "ci-result", "ci", path(&event)], true);
        };
        ci_result(propose(), false);
        let failed = fixture.cerag(&["run", "status", "ci"], true);
        fixture.action(
            "ci",
            json!({"op":"diagnose","args":{"evidence":failed["run"]["failure"],
                "explanation":"CI failed","target":"hello.txt"}}),
        );
        if exhausted {
            let edit = |old, new| {
                let args = json!({"operations":[{"op":"replace","path":"hello.txt","old":old,"new":new}]});
                fixture.cerag(&["write", "edit", &args.to_string(), "--run", "ci"], true);
            };
            edit("after", "second");
            ci_result(propose(), true);
            fixture.cerag(&["run", "review", "ci", "revise"], true);
            edit("second", "third");
        }
        let output = propose();
        let reason = if exhausted {
            "run has reserved both CI rounds"
        } else {
            "CI round failed and the candidate is unchanged"
        };
        assert_eq!(output["run"]["stop"], "no_progress");
        assert_eq!(
            output["progress"].as_array().unwrap().last().unwrap()["reason"],
            reason
        );
        let log = Journal::open(&bundle).unwrap();
        assert_eq!(log.run().state(), State::Stopped);
        assert_eq!(log.run().stop(), Some(&Stop::NoProgress));
        let expected_round = if exhausted { 2 } else { 1 };
        assert_eq!(
            cerag_agent::ci::last_reservation(&log).unwrap().unwrap().round,
            expected_round
        );
        let draft = log.entries().iter().find_map(|entry| match entry {
            Entry::Artifact { kind, content } if kind == "local_draft" => Some(content),
            _ => None,
        });
        assert_eq!(draft.is_some(), !exhausted);
        if let Some(draft) = draft {
            let draft: Value = serde_json::from_slice(&log.load(draft).unwrap()).unwrap();
            assert_eq!(draft["scope"], "local only");
            assert_eq!(draft["candidate"], json!(log.run().candidate()));
        }
    }
}

#[test]
fn managed_mcp_lists_and_enforces_the_same_run_tools() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let fixture = Fixture::new();
    fixture.start("mcp-run", "external");
    fixture.action("mcp-run", json!({"op":"plan","args":{"paths":["hello.txt"]}}));
    let mut child = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(["mcp", "--write", "--run", "mcp-run"])
        .env("CERAG_HOME", &fixture.home)
        .env_remove("CERAG_LOG")
        .env_remove("CERAG_RECORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |id, method, params: Value| {
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}});
    let list = ask(1, "tools/list", json!({"_meta":meta}));
    let names = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(names.contains(&"cerag_workspace") && !names.contains(&"cerag_run"));
    let allowed = ask(
        2,
        "tools/call",
        json!({"_meta":meta,"name":"cerag_workspace","arguments":{"action":"status"}}),
    );
    assert_eq!(allowed["result"]["isError"], false, "{allowed}");
    let denied = ask(
        3,
        "tools/call",
        json!({"_meta":meta,"name":"cerag_workspace","arguments":{"action":"discard"}}),
    );
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

fn structured_start(fixture: &Fixture, id: &str, mode: &str, generation: &str, defect: bool) {
    let config = fixture.file("planning.json", json!({
        "task":"Make clamp reject inverted bounds",
        "requester":"fixture","repository":fixture.repo,"target":"HEAD","mode":mode,
        "generation":generation,"defect":defect,"allow_draft":true,
        "intake":{"restatement":"Reject inverted clamp bounds","acceptance":[{"id":"rule","text":"Reject inverted bounds"}],"ambiguities":[]},
        "intent_replies":[r#"{"beyond_scope":true,"reason":"recorded overreach finding"}"#]
    }));
    let started = fixture.cerag(&["run", "start", id, path(&config)], true);
    assert_eq!(started["run"]["state"], "plan");
    assert_eq!(started["acceptance"]["rule"][1], "pending");
}

fn research_action() -> Value {
    json!({"op":"research","args":{"target":"mathx.py","sibling_query":"is_even","helpers":[]}})
}

fn structured_plan(research: &Value) -> Value {
    let result = research["context"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["data"]["path"] == "mathx.py")
        .unwrap();
    let citation = &result["citation"];
    json!({
        "version":2,
        "affected_components":[{"file":"mathx.py","symbol":null,"project":null,"citations":[citation]}],
        "edits":[{"file":"mathx.py","symbol":"clamp","reason":"Reject inverted bounds",
            "citations":[citation],"new_functions":[],"public_api":null}],
        "tests":[],"new_dependencies":[],"risks":[],"out_of_scope":["README.md"]
    })
}

#[test]
fn v2_plan_validates_pinned_evidence_and_waits_for_oversize_approval() {
    let (fixture, generation) = Fixture::planning();
    structured_start(&fixture, "planning", "external", &generation, false);
    let research = fixture.action("planning", research_action());
    assert!(research["conventions"]["configuration"]["tooling"].is_array());
    assert!(research["conventions"]["test_template"].is_object());
    let mut plan = structured_plan(&research);
    let rejects = |plan: &Value| {
        let request = fixture.file("rejected-plan.json", json!({"op":"plan","args":plan}));
        fixture.cerag(&["run", "action", "planning", path(&request)], false);
    };
    plan["edits"][0]["unknown"] = json!(true);
    rejects(&plan);
    plan = structured_plan(&research);
    plan["edits"][0]["citations"] = json!(["mathx.py:10000-10001"]);
    rejects(&plan);
    plan = structured_plan(&research);
    plan["edits"][0]["new_functions"] = json!(["new_helper"]);
    rejects(&plan);
    plan = structured_plan(&research);
    plan["edits"][0]["public_api"] =
        json!({"before":"def clamp(x, lo, hi):","after":"def clamp(x, low, high):"});
    plan["tests"] = json!([{"file":"tests/test_mathx.py","name":"test_inverted","action":"add",
        "reason":"Check the new error","citations":[research["conventions"]["test_template"]["citation"]]}]);
    let result = fixture.action("planning", json!({"op":"plan","args":plan}));
    assert_eq!(result["run"]["state"], "await_plan_approval");
    assert_eq!(result["plan_checks"]["counts"]["files"], 2);
    assert_eq!(result["plan_checks"]["counts"]["teams"], 2);
    let flags = result["plan_checks"]["flags"].as_array().unwrap();
    for kind in ["public_api", "protected_path", "ownership_boundary"] {
        assert!(flags.iter().any(|flag| flag["kind"] == kind), "{flags:?}");
    }
    fixture.cerag(&["write", "edit", EDIT, "--run", "planning"], false);
    let prepared = fixture.cerag(&["run", "approve-plan", "planning"], true);
    assert!(prepared["workspace"].is_string());
    assert_eq!(fixture.cerag(&["run", "show", "planning", "plan"], true), plan);
    fixture.cerag(&["run", "replay", "planning"], true);
}

#[test]
fn v2_reference_reports_conflicts_and_preserves_intake_criteria() {
    let (fixture, generation) = Fixture::planning();
    structured_start(&fixture, "conflict", "reference", &generation, false);
    let replies = fixture.file("stop-replies.json", json!([
        r#"{"op":"acceptance","args":{"id":"rule","status":"in_progress"}}"#,
        r#"{"op":"conflicting_test","args":{"file":"tests/test_mathx.py","test":"test_mean","reason":"The task conflicts with the existing contract"}}"#
    ]));
    let result = fixture.cerag(&["run", "drive", "conflict", path(&replies)], true);
    assert_eq!(result["status"]["run"]["stop"], "blocked");
    assert_eq!(
        result["status"]["acceptance"]["rule"],
        json!(["Reject inverted bounds", "in_progress"])
    );
    assert!(result["status"]["workspace"].is_null());
    assert_eq!(
        fixture.cerag(&["run", "show", "conflict", "conflicting_test"], true)["test"],
        "test_mean"
    );
    let replay = fixture.cerag(&["run", "replay", "conflict"], true);
    assert!(replay.is_object());
}

#[test]
fn v2_incomplete_intake_stops_before_planning() {
    let fixture = Fixture::new();
    let config = fixture.file(
        "missing.json",
        json!({
            "task":"Change an unspecified value","requester":"fixture","repository":fixture.repo,
            "target":"HEAD","mode":"reference","plan_version":2,
            "intake_reply":json!({"restatement":"Change a value","acceptance":[{"id":"task","text":"Specify the value"}],
                "ambiguities":[{"question":"Which value?","blocking":true,"assumption":null}]}).to_string()
        }),
    );
    let result = fixture.cerag(&["run", "start", "missing", path(&config)], true);
    assert_eq!(result["run"]["stop"], "missing_information");
    assert_eq!(result["intake"]["ambiguities"][0]["question"], "Which value?");
    assert!(result["workspace"].is_null());
}

#[test]
fn v2_reference_defect_requires_reproduction_and_records_advisory_intent() {
    let (fixture, generation) = Fixture::planning();
    structured_start(&fixture, "defect", "reference", &generation, true);
    let record = |actions: Vec<Value>| {
        let file = fixture.file(
            "defect-replies.json",
            json!(actions.iter().map(Value::to_string).collect::<Vec<_>>()),
        );
        fixture.cerag(&["run", "drive", "defect", path(&file)], true)
    };
    let research = record(vec![research_action()]);
    let plan = structured_plan(&research["results"][0]);
    let planned = record(vec![json!({"op":"plan","args":plan})]);
    assert_eq!(planned["status"]["run"]["state"], "edit");
    let edit = json!({"op":"tool","args":{"name":"edit","args":{"operations":[
        {"op":"replace","path":"mathx.py","old":"def clamp(x, lo, hi):\n",
            "new":"def clamp(x, lo, hi):\n    if lo > hi:\n        raise ValueError('inverted range')\n"}
    ]}}});
    let early = fixture.file("early-reply.json", json!([edit.to_string()]));
    fixture.cerag(&["run", "drive", "defect", path(&early)], false);
    let result = record(vec![
        json!({"op":"reproduce","args":{"kind":"unavailable","reason":"Fixture build validation is absent"}}),
        edit,
        json!({"op":"tool","args":{"name":"check","args":{}}}),
        json!({"op":"review","args":{"summary":"Reviewed the guard against the pinned plan"}}),
        json!({"op":"tool","args":{"name":"propose","args":{}}}),
    ]);
    assert_eq!(result["results"][0]["status"], "unavailable");
    assert_eq!(result["status"]["run"]["state"], "diagnose", "{result}");
    let report = fixture.cerag(&["run", "report", "defect"], true);
    assert_eq!(report["intent"]["beyond_scope"], true);
    assert_eq!(report["intent"]["veto"], false);
    assert_eq!(report["execution_available"], false);
    assert_eq!(report["elevated_review"], true);
}
