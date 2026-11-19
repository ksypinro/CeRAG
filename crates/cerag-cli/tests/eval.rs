//! `cerag eval bakeoff|ablate` (BP-31) against a local server speaking OpenRouter's protocols: no
//! network and no spend. The bake-off writes a summary and per-query rows per model and re-uses cached
//! vectors on a re-run; the spend cap stops a run before anything is sent; the ablation runs each
//! profile through `search`, with no model call for B2.

use cerag_models::mock::MockProvider;
use serde_json::Value;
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

fn cerag(home: &Path, mock: &MockProvider, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(args)
        .env("CERAG_HOME", home)
        .env("CERAG_OPENROUTER_BASE", &mock.url)
        .env("CERAG_KEY_OPENROUTER", "test-key")
        .env_remove("CERAG_LOG")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn bakeoff_writes_rows_reuses_vectors_and_stops_at_the_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, set, out) = (
        tmp.path().join("home"),
        tmp.path().join("set"),
        tmp.path().join("out"),
    );
    std::fs::create_dir_all(&set).unwrap();
    let docs = [
        "def read_config(path): parse a yaml file",
        "def retry(call): backoff loop",
        "class Server: handle requests",
    ];
    std::fs::write(
        set.join("corpus.jsonl"),
        docs.iter()
            .enumerate()
            .map(|(i, t)| format!("{{\"_id\":\"d{i}\",\"text\":\"{t}\"}}\n"))
            .collect::<String>(),
    )
    .unwrap();
    std::fs::write(
        set.join("queries.jsonl"),
        "{\"_id\":\"q0\",\"text\":\"parse yaml config\"}\n{\"_id\":\"q1\",\"text\":\"retry with backoff\"}\n",
    )
    .unwrap();
    std::fs::write(
        set.join("qrels.tsv"),
        "query-id\tcorpus-id\tscore\nq0\td0\t1\nq1\td1\t1\n",
    )
    .unwrap();
    let ledger = tmp.path().join("spend.jsonl");
    let m = MockProvider::start(64);
    let (s, l) = (set.to_str().unwrap(), ledger.to_str().unwrap());
    let args = [
        "eval",
        "bakeoff",
        "--set",
        s,
        "--models",
        "openai/text-embedding-3-small,baai/bge-base-en-v1.5",
        "--ledger",
        l,
        "--out",
        out.to_str().unwrap(),
    ];
    let (code, stdout, stderr) = cerag(&home, &m, &args);
    assert_eq!(code, 0, "{stdout}{stderr}");
    let sent = m.count();
    assert!(sent >= 4, "documents and queries for two models: {sent}");
    let r = json(&out.join("openai_text-embedding-3-small.json"));
    assert_eq!(r["documents"], 3);
    assert_eq!(r["queries"], 2);
    assert!(r["usd_this_run"].as_f64().unwrap() > 0.0);
    assert!(
        r["variants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["variant"] == "int8+rescore")
    );
    let rows = std::fs::read_to_string(out.join("baai_bge-base-en-v1.5.perquery.jsonl")).unwrap();
    assert_eq!(rows.lines().count(), 2);
    // The query instruction went to bge only, and only with queries.
    assert!(
        m.all_bodies()
            .contains("Represent this sentence for searching relevant passages: parse yaml config")
    );
    // A re-run is served from the cache: nothing sent, nothing spent.
    let spent = std::fs::read_to_string(&ledger).unwrap().lines().count();
    let (code, ..) = cerag(&home, &m, &args);
    assert_eq!(code, 0);
    assert_eq!(m.count(), sent);
    assert_eq!(std::fs::read_to_string(&ledger).unwrap().lines().count(), spent);
    // The cap: a new model would cost more than is left, so nothing is sent.
    let (code, stdout, stderr) = cerag(
        &home,
        &m,
        &[
            "eval",
            "bakeoff",
            "--set",
            s,
            "--models",
            "mongodb/voyage-code-4",
            "--ledger",
            l,
            "--out",
            out.to_str().unwrap(),
            "--cap",
            "0.0000001",
        ],
    );
    assert_ne!(code, 0);
    assert!(stderr.contains("spend cap"), "{stdout}{stderr}");
    assert_eq!(m.count(), sent);
    // An estimate sends nothing.
    let (code, stdout, _) = cerag(
        &home,
        &m,
        &[
            "eval",
            "bakeoff",
            "--set",
            s,
            "--models",
            "mongodb/voyage-code-4",
            "--ledger",
            l,
            "--out",
            out.to_str().unwrap(),
            "--estimate",
        ],
    );
    assert_eq!(code, 0);
    assert!(stdout.contains("about $"), "{stdout}");
    assert_eq!(m.count(), sent);
}

#[test]
fn ablation_runs_each_profile_through_search() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, src, out) = (
        tmp.path().join("home"),
        tmp.path().join("src"),
        tmp.path().join("out"),
    );
    std::fs::create_dir_all(src.join("src")).unwrap();
    std::fs::write(
        src.join("src/config.rs"),
        "pub fn read_config(path: &str) -> Config {\n    parse_yaml(path)\n}\n",
    )
    .unwrap();
    std::fs::write(
        src.join("src/net.rs"),
        "pub fn retry(call: F) {\n    loop { backoff(); }\n}\n",
    )
    .unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let queries = tmp.path().join("q.jsonl");
    std::fs::write(
        &queries,
        "{\"_id\":\"r0\",\"text\":\"load the settings from a yaml file on disk\",\"path\":\"src/config.rs\",\"line\":1,\"symbol\":\"read_config\"}\n",
    )
    .unwrap();
    let m = MockProvider::start(32);
    let ledger = tmp.path().join("spend.jsonl");
    let (code, stdout, stderr) = cerag(
        &home,
        &m,
        &[
            "eval",
            "ablate",
            "--repo",
            src.to_str().unwrap(),
            "--queries",
            queries.to_str().unwrap(),
            "--model",
            "openai/text-embedding-3-small",
            "--reranker",
            "cohere/rerank-5-fast",
            "--profiles",
            "B2,B4",
            "--ledger",
            ledger.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let b2 = json(&out.join("B2.json"));
    let b4 = json(&out.join("B4.json"));
    assert_eq!(b2["usd"], 0.0, "B2 calls no model");
    assert!(
        b4["usd"].as_f64().unwrap() > 0.0,
        "B4 embeds the query and reranks"
    );
    assert_eq!(b4["degraded_queries"], 0, "{b4}");
    let row: Value = serde_json::from_str(
        std::fs::read_to_string(out.join("B4.perquery.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert!(
        row["paths"].as_array().unwrap().iter().any(|p| p == "dense"),
        "{row}"
    );
    let b2row: Value = serde_json::from_str(
        std::fs::read_to_string(out.join("B2.perquery.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert!(
        !b2row["paths"].as_array().unwrap().iter().any(|p| p == "dense"),
        "{b2row}"
    );
}

#[test]
fn issue_trial_indexes_each_base_commit_and_scores_gold_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, set, out) = (
        tmp.path().join("home"),
        tmp.path().join("set"),
        tmp.path().join("out"),
    );
    let repo = set.join("repos/proj");
    std::fs::create_dir_all(repo.join("proj")).unwrap();
    std::fs::write(
        repo.join("proj/sessions.py"),
        "def resolve_redirects(resp):\n    return rebuild_method(resp)\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("proj/models.py"),
        "class PreparedRequest:\n    method = 'GET'\n",
    )
    .unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let base = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let issue = "Session.resolve_redirects copies the original request for all subsequent requests, so the method \
        is wrong after a 303 followed by a 307. I traced it with logging enabled and the adapter defaults that most \
        people use, and the second hop sends POST again although the server asked for GET. Traceback below.\n\
        ```\nTraceback (most recent call last):\n  File \"proj/sessions.py\", line 2, in resolve_redirects\n```\n";
    std::fs::write(
        set.join("issues.jsonl"),
        format!("{}\n", serde_json::json!({"_id": "x-1", "repo": "o/proj", "base_commit": base.trim(), "text": issue, "gold": ["proj/sessions.py"]})),
    )
    .unwrap();
    let m = MockProvider::start(16);
    let (code, stdout, stderr) = cerag(
        &home,
        &m,
        &[
            "eval",
            "issues",
            "--set",
            set.to_str().unwrap(),
            "--model",
            "openai/text-embedding-3-small",
            "--reranker",
            "cohere/rerank-5-fast",
            "--profiles",
            "L2,I2",
            "--ledger",
            tmp.path().join("spend.jsonl").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert_eq!(m.count(), 0, "lexical profiles call no model");
    let i2: Value = serde_json::from_str(
        std::fs::read_to_string(out.join("I2.perquery.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(i2["route"], "issue", "{i2}");
    assert_eq!(i2["hit1"], 1.0, "{i2}");
    assert_eq!(i2["language"], "python");
    let l2: Value = serde_json::from_str(
        std::fs::read_to_string(out.join("L2.perquery.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_ne!(l2["route"], "issue");
}

#[test]
fn capture_records_only_with_consent_and_replay_compares_touched_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, src, out) = (
        tmp.path().join("home"),
        tmp.path().join("src"),
        tmp.path().join("out"),
    );
    std::fs::create_dir_all(src.join("net")).unwrap();
    std::fs::write(
        src.join("net/retry.py"),
        "def retry_with_backoff(call):\n    return call()\n",
    )
    .unwrap();
    std::fs::write(src.join("net/other.py"), "def unrelated():\n    return 1\n").unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let m = MockProvider::start(8);
    let s = src.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut full = vec![];
        full.extend_from_slice(args);
        let r = cerag(&home, &m, &full);
        assert_eq!(r.0, 0, "{args:?}: {}{}", r.1, r.2);
        r.1
    };
    run(&["index", s]);
    // Without consent, nothing is captured.
    run(&["search", "retry_with_backoff", "--repo", s, "--no-daemon"]);
    assert!(run(&["capture", "status", "--repo", s]).contains("not enabled"));
    run(&["capture", "enable", "--by", "tester", "--repo", s]);
    run(&["search", "retry_with_backoff", "--repo", s, "--no-daemon"]);
    run(&[
        "capture",
        "event",
        "--kind",
        "query",
        "--tool",
        "grep",
        "--query",
        "backoff",
        "--results",
        "net/other.py",
        "--repo",
        s,
    ]);
    run(&[
        "capture",
        "event",
        "--kind",
        "edit",
        "--path",
        "net/retry.py",
        "--repo",
        s,
    ]);
    let status = run(&["capture", "status", "--repo", s]);
    assert!(
        status.contains("enabled by tester") && status.contains("kept 30 days"),
        "{status}"
    );
    let o = run(&["shadow", "replay", "--repo", s, "--out", out.to_str().unwrap()]);
    assert!(o.contains("2 queries with touched files"), "{o}");
    let r: Value = serde_json::from_str(&std::fs::read_to_string(out.join("replay.json")).unwrap()).unwrap();
    assert_eq!(r["recall_cerag"], 1.0, "{r}");
    assert_eq!(
        r["recall_recorded"], 0.5,
        "CERAG's own call found it; grep did not"
    );
    // Withdrawing consent deletes every session.
    run(&["capture", "disable", "--repo", s]);
    assert!(!std::fs::read_dir(home.join("capture")).unwrap().any(|_| true));
}
