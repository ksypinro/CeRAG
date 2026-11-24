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

    fn cerag(&self, args: &[&str], success: bool) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_cerag"))
            .args(args)
            .env("CERAG_HOME", &self.home)
            .env("CERAG_NO_DAEMON", "1")
            .env_remove("CERAG_RECORD")
            .env_remove("CERAG_LOG")
            .output()
            .unwrap();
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
