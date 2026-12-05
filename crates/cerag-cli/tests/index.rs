//! End-to-end tests for `cerag index`, `generations`, `rollback` and `gc`, including a real process kill
//! during publish.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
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
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn cerag(home: &Path, args: &[&str], crash: bool) -> (bool, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cerag"));
    c.args(args).env("CERAG_HOME", home).env_remove("CERAG_LOG");
    if crash {
        c.env("CERAG_TEST_CRASH_BEFORE_COMMIT", "1");
    }
    let out = c.output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn generation_of(line: &str) -> String {
    line.split_whitespace().nth(1).unwrap().to_string()
}

#[test]
fn index_rollback_and_a_killed_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("home"));
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("a.rs"), "fn a() {}\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let s = src.to_str().unwrap();
    let args = [
        "index",
        s,
        "--rev",
        "main",
        "--ref",
        "refs/heads/main",
        "--name",
        "t",
    ];

    let (ok, out) = cerag(&home, &args, false);
    assert!(ok && out.starts_with("published g-"), "{out}");
    let g1 = generation_of(&out);
    let (ok, out) = cerag(&home, &args, false);
    assert!(
        ok && out.starts_with("unchanged ") && generation_of(&out) == g1,
        "{out}"
    );

    std::fs::write(src.join("b.rs"), "fn b() {}\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "two"]);

    // Kill the process inside the publish transaction: the ref must still serve g1.
    let (ok, out) = cerag(&home, &args, true);
    assert!(!ok, "the crash hook did not fire: {out}");
    let (_, listing) = cerag(&home, &["generations", "--name", "t"], false);
    assert!(
        listing.contains(&format!("ref refs/heads/main -> {g1} (v1)")),
        "{listing}"
    );
    assert_eq!(
        listing.matches("  g-").count(),
        1,
        "half-published generation visible: {listing}"
    );

    let (ok, out) = cerag(&home, &args, false);
    assert!(ok && out.starts_with("published "), "{out}");
    let g2 = generation_of(&out);
    assert_ne!(g1, g2);

    let (ok, out) = cerag(
        &home,
        &["rollback", "--name", "t", "--ref", "refs/heads/main"],
        false,
    );
    assert!(ok && out.contains(&format!("-> {g1} (v3)")), "{out}");

    let (ok, out) = cerag(&home, &["gc", "--keep", "5", "--grace-secs", "0"], false);
    assert!(ok && out.contains("kept 2 generations"), "{out}");
    let (_, listing) = cerag(&home, &["generations", "--name", "t"], false);
    assert!(listing.contains(&g1) && listing.contains(&g2), "{listing}");
}

#[test]
fn bad_arguments_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (ok, out) = cerag(tmp.path(), &["rollback", "--name", "t"], false);
    assert!(!ok && out.contains("--ref"), "{out}");
    let (ok, out) = cerag(tmp.path(), &["index", "--bogus", "x"], false);
    assert!(!ok && out.contains("unknown option"), "{out}");
    let (ok, _) = cerag(tmp.path(), &["index", tmp.path().to_str().unwrap()], false);
    assert!(!ok, "a directory that is not a repository is refused");
}

#[test]
fn explain_and_show_never_print_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("home"));
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    let seeded = cerag_testkit::secrets::corpus(11);
    let s = &seeded[2]; // a GitHub token in ci/push.sh
    std::fs::create_dir_all(src.join("ci")).unwrap();
    std::fs::write(src.join(s.file), &s.body).unwrap();
    std::fs::create_dir_all(src.join("vendor/x")).unwrap();
    std::fs::write(src.join("vendor/x/a.go"), "package x\n").unwrap();
    std::fs::write(src.join("t.js"), "ok\u{202E}\n").unwrap();
    std::fs::write(src.join(".env"), "A=1\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = src.to_str().unwrap();
    let (ok, out) = cerag(&home, &["index", repo, "--name", "t"], false);
    assert!(ok, "{out}");
    assert!(out.contains("secret findings"), "{out}");

    let (ok, out) = cerag(
        &home,
        &["explain", "file", s.file, "--repo", repo, "--name", "t"],
        false,
    );
    assert!(ok, "{out}");
    assert!(
        out.contains(&format!(
            "2:{}  {}",
            s.body.lines().nth(1).unwrap().find("gh").unwrap() + 1,
            s.rule
        )),
        "{out}"
    );
    assert!(out.contains("has-secrets"), "{out}");
    assert!(!out.contains(&s.value), "explain printed the secret: {out}");

    let (ok, out) = cerag(&home, &["show", s.file, "--repo", repo, "--name", "t"], false);
    assert!(ok, "{out}");
    assert!(
        out.contains("redacted:github-token") && !out.contains(&s.value),
        "{out}"
    );
    let (ok, out) = cerag(
        &home,
        &["show", s.file, "--repo", repo, "--name", "t", "--lines", "1:1"],
        false,
    );
    assert!(ok && out.trim() == "#!/bin/sh", "{out}");

    let (_, out) = cerag(
        &home,
        &["explain", "file", "vendor/x/a.go", "--repo", repo, "--name", "t"],
        false,
    );
    assert!(
        out.contains("vendored        <- vendored.directory") && out.contains("results hidden"),
        "{out}"
    );
    let (_, out) = cerag(&home, &["show", "t.js", "--repo", repo, "--name", "t"], false);
    assert!(out.contains("\u{27E6}U+202E\u{27E7}"), "{out}");
    let (ok, out) = cerag(&home, &["show", ".env", "--repo", repo, "--name", "t"], false);
    assert!(!ok && out.contains("sensitive"), "{out}");
    let (ok, out) = cerag(
        &home,
        &["explain", "file", "nope.rs", "--repo", repo, "--name", "t"],
        false,
    );
    assert!(!ok && out.contains("not in this generation"), "{out}");
}

#[test]
fn index_parses_with_workers_and_outline_shows_symbols() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("home"));
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(
        src.join("app.py"),
        "class Shop:\n    def buy(self, item):\n        return item\n\ndef main():\n    Shop().buy(1)\n",
    )
    .unwrap();
    std::fs::write(
        src.join("lib.go"),
        "package lib\n\n// Add adds.\nfunc Add(a, b int) int { return a + b }\n",
    )
    .unwrap();
    std::fs::write(src.join("notes.md"), "# Notes\n\n```rust\nfn helper() {}\n```\n").unwrap();
    std::fs::write(src.join("data.csv"), "a,b\n1,2\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = src.to_str().unwrap();
    let (ok, out) = cerag(&home, &["index", repo, "--name", "t"], false);
    assert!(ok, "{out}");
    assert!(!out.contains("not parsed"), "{out}");

    let (ok, out) = cerag(
        &home,
        &["outline", "app.py", "--repo", repo, "--name", "t"],
        false,
    );
    assert!(ok, "{out}");
    assert!(
        out.contains("class Shop · tier 1")
            && out.contains("  method Shop.buy")
            && out.contains("function main"),
        "{out}"
    );
    let (ok, out) = cerag(
        &home,
        &["outline", "notes.md", "--repo", repo, "--name", "t"],
        false,
    );
    assert!(ok && out.contains("function helper · tier 3"), "{out}");
    let (_, out) = cerag(
        &home,
        &["explain", "file", "lib.go", "--repo", repo, "--name", "t"],
        false,
    );
    assert!(
        out.contains("language    go (tier 1, syntax) · 2 symbols"),
        "{out}"
    );
    let (_, out) = cerag(
        &home,
        &["explain", "file", "data.csv", "--repo", repo, "--name", "t"],
        false,
    );
    assert!(out.contains("tier 3"), "{out}");
}

#[test]
fn search_modes_and_live_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("home"));
    std::fs::create_dir_all(src.join("pkg")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("pkg/server.py"), "class HttpServer:\n    \"\"\"Serves HTTP.\"\"\"\n\n    def handle_request(self, req):\n        return route(req)\n").unwrap();
    std::fs::write(
        src.join("pkg/notes.py"),
        "# handle_request is called by HttpServer\nx = 1\n",
    )
    .unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = src.to_str().unwrap();
    assert!(cerag(&home, &["index", repo, "--name", "t"], false).0);
    let s = |args: &[&str]| {
        let mut v = vec!["search"];
        v.extend_from_slice(args);
        v.extend_from_slice(&["--repo", repo, "--name", "t"]);
        cerag(&home, &v, false)
    };
    let (ok, out) = s(&["handle_request"]);
    assert!(
        ok && out.contains("pkg/server.py:4-5@") && out.contains(">    4 |"),
        "{out}"
    );
    let (ok, out) = s(&["def \\w+_request", "--mode", "regex"]);
    assert!(ok && out.contains("pkg/server.py"), "{out}");
    let (ok, out) = s(&["handle request", "--mode", "ranked"]);
    let first = out.lines().find(|l| l.contains("pkg/")).unwrap_or_default();
    assert!(
        ok && first.starts_with("▸ [R2] pkg/server.py"),
        "definition first: {out}"
    );
    let (ok, out) = s(&["hs", "--mode", "symbol"]);
    assert!(
        ok && out.contains("class HttpServer") && out.contains("Serves HTTP."),
        "{out}"
    );
    let (ok, out) = s(&["nothing_matches_this"]);
    assert!(!ok && out.contains("0 results"), "{out}");
    // Live scan of an uncommitted change, same result shape.
    std::fs::write(src.join("pkg/new.py"), "def fresh_function():\n    pass\n").unwrap();
    let (ok, out) = s(&["fresh_function", "--worktree"]);
    assert!(ok && out.contains("pkg/new.py:1-2@worktree"), "{out}");
}

#[test]
fn watch_makes_saves_searchable_and_snapshots_restore() {
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("home"));
    std::fs::create_dir_all(src.join("app")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("app/main.py"), "def main():\n    pass\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = src.to_str().unwrap();

    // `watch` indexes HEAD when nothing is indexed yet, then keeps the overlay current.
    let mut child = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(["watch", repo, "--name", "t"])
        .env("CERAG_HOME", &home)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let first = lines.next().unwrap().unwrap();
    assert!(
        first.starts_with("overlay g-") && first.contains("(HEAD)"),
        "{first}"
    );
    std::thread::spawn(move || for _ in lines.by_ref() {});

    let mut times = Vec::new();
    for i in 0..5 {
        let token = format!("saved_function_{i}");
        let t = Instant::now();
        std::fs::write(
            src.join(format!("app/f{i}.py")),
            format!("def {token}():\n    pass\n"),
        )
        .unwrap();
        loop {
            let (ok, out) = cerag(&home, &["search", &token, "--repo", repo, "--name", "t"], false);
            if ok && out.contains(&format!("app/f{i}.py")) {
                break;
            }
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "never became searchable: {out}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        times.push(t.elapsed());
    }
    child.kill().unwrap();
    let _ = child.wait();
    times.sort();
    eprintln!("save to searchable: {times:?}");
    assert!(
        times[3] < Duration::from_secs(2),
        "save-to-searchable {times:?} (ING-061: 2 s at p95)"
    );

    let (ok, out) = cerag(&home, &["status", repo, "--name", "t"], false);
    assert!(
        ok && out.contains("overlay     g-") && out.contains("(HEAD)") && out.contains("snapshots   0"),
        "{out}"
    );

    // Snapshot, wreck, restore.
    let (ok, out) = cerag(&home, &["snapshot", repo, "-m", "before refactor"], false);
    assert!(
        ok && out.contains("refs/cerag/snapshots/default/00000001"),
        "{out}"
    );
    std::fs::write(src.join("app/main.py"), "broken").unwrap();
    std::fs::remove_file(src.join("app/f0.py")).unwrap();
    let (ok, out) = cerag(&home, &["restore", "1", "--repo", repo], false);
    assert!(ok && out.contains("previous state is snapshot 2"), "{out}");
    assert_eq!(
        std::fs::read_to_string(src.join("app/main.py")).unwrap(),
        "def main():\n    pass\n"
    );
    assert!(src.join("app/f0.py").exists());
    let (_, out) = cerag(&home, &["snapshots", repo], false);
    assert_eq!(out.lines().count(), 2, "{out}");
    let (ok, out) = cerag(&home, &["restore", "99", "--repo", repo], false);
    assert!(!ok && out.contains("no snapshot 99"), "{out}");
}

#[test]
fn hybrid_snapshot_reuses_only_path_obfuscated_per_file_segments() {
    use cerag_cas::SegmentStore;
    use cerag_server::hybrid::{Manifest, tag_path};

    let tmp = tempfile::tempdir().unwrap();
    let (src, home, snapshot, key_file) = (
        tmp.path().join("src"),
        tmp.path().join("home"),
        tmp.path().join("hybrid"),
        tmp.path().join("key"),
    );
    let name = "github.com/fixture/project";
    let key = cerag_cas::SegmentKey([7; 32]);
    std::fs::write(&key_file, key.to_hex()).unwrap();
    std::fs::create_dir_all(src.join("confidential")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("confidential/reusable.rs"), "fn example() {}\n").unwrap();
    std::fs::write(src.join("confidential/.env"), "PRIVATE=hidden\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "base"]);
    let (ok, out) = cerag(&home, &["index", src.to_str().unwrap(), "--name", name], false);
    assert!(ok, "{out}");
    let generation = generation_of(&out);
    let (ok, out) = cerag(
        &home,
        &[
            "hybrid",
            "publish",
            "--repo",
            name,
            "--root",
            src.to_str().unwrap(),
            "--key",
            key_file.to_str().unwrap(),
            "--out",
            snapshot.to_str().unwrap(),
            "--tenant",
            "fixture",
            "--generation",
            &generation,
        ],
        false,
    );
    assert!(ok, "{out}");
    assert_eq!(out.trim(), "published 1 eligible files");
    let metadata = std::fs::read_to_string(snapshot.join("manifest.json")).unwrap();
    for private in ["confidential", "reusable.rs", ".env", "PRIVATE"] {
        assert!(!metadata.contains(private));
        assert!(!out.contains(private));
    }
    let manifest: Manifest = serde_json::from_str(&metadata).unwrap();
    let tag = tag_path(&key.0, name, "confidential/reusable.rs").unwrap();
    let index = cerag_catalog::Index::open(home.join("index")).unwrap();
    let original = index
        .file(&generation, "confidential/reusable.rs")
        .unwrap()
        .unwrap();
    let objects = cerag_cas::LocalStore::open(snapshot.join("segments")).unwrap();
    assert!(!manifest.files[&tag].segments.is_empty());
    for key in &manifest.files[&tag].segments {
        let segment_name = &original.segments.iter().find(|(_, k)| k == key).unwrap().0;
        assert_ne!(segment_name, cerag_catalog::ingest::LEXICAL_SEGMENT);
        assert_eq!(objects.get_raw(key).unwrap(), index.store.get_raw(key).unwrap());
    }
}

#[test]
fn an_explicit_local_ranker_promotion_reaches_search_and_rolls_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home, models, candidate) = (
        tmp.path().join("src"),
        tmp.path().join("home"),
        tmp.path().join("models"),
        tmp.path().join("candidate.json"),
    );
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(
        src.join("cache.rs"),
        "fn cache_file() { /* parse cached file */ }\n",
    )
    .unwrap();
    std::fs::write(
        src.join("parser.rs"),
        "fn parse_file() { /* parse cached file */ }\n",
    )
    .unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "base"]);
    let repo = "github.com/fixture/rank";
    let (ok, out) = cerag(&home, &["index", src.to_str().unwrap(), "--name", repo], false);
    assert!(ok, "{out}");
    let search = |name| {
        let output = Command::new(env!("CARGO_BIN_EXE_cerag"))
            .args([
                "search",
                "parse cached file",
                "--no-daemon",
                "--json",
                "--repo",
                src.to_str().unwrap(),
                "--name",
                name,
            ])
            .env("CERAG_HOME", &home)
            .env("CERAG_RANKER_DIR", &models)
            .env_remove("CERAG_RERANKER")
            .env_remove("CERAG_LOG")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let before = search(repo);
    assert!(before["results"].as_array().unwrap().len() >= 2);
    assert!(!before.to_string().contains("reranked #"));
    std::fs::write(
        &candidate,
        r#"{"schema":1,"provider":"local","id":"cerag-trace-linear",
        "version":"123456789012345678901234","tenant":"local","repos":["github.com/fixture/rank"],
        "weights":[1,0,0,0]}"#,
    )
    .unwrap();
    let (ok, out) = cerag(
        &home,
        &[
            "rank",
            "promote",
            models.to_str().unwrap(),
            candidate.to_str().unwrap(),
        ],
        false,
    );
    assert!(ok, "{out}");
    assert!(search(repo).to_string().contains("reranked #"));
    assert!(
        !search("github.com/fixture/other")
            .to_string()
            .contains("reranked #")
    );
    let (ok, out) = cerag(&home, &["rank", "rollback", models.to_str().unwrap()], false);
    assert!(ok, "{out}");
    assert_eq!(search(repo)["results"], before["results"]);
}

#[test]
#[ignore = "host loopback listener is required for a hybrid CLI transfer"]
fn hybrid_pull_caches_only_proven_segments_over_http() {
    use cerag_cas::{LocalStore, SegmentKey, SegmentStore};
    use cerag_server::hybrid::{self, File, Manifest, Principal, Scope, Service};
    use std::fs;
    use std::sync::Arc;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    let snapshot = tmp.path().join("snapshot");
    let home = tmp.path().join("home");
    let key_file = tmp.path().join("key");
    let path_key = SegmentKey([5; 32]);
    let contents = b"fn held() {}";
    fs::create_dir(&root).unwrap();
    fs::write(root.join("held.rs"), contents).unwrap();
    fs::write(root.join("modified.rs"), b"modified").unwrap();
    fs::write(&key_file, path_key.to_hex()).unwrap();
    let scope = Scope {
        repo: "github.com/fixture/hybrid".into(),
        generation: "g-hybrid".into(),
    };
    let blob = SegmentKey(*blake3::hash(contents).as_bytes());
    let stored = LocalStore::open(snapshot.join("segments")).unwrap();
    let objects = [SegmentKey([1; 32]), SegmentKey([2; 32]), SegmentKey([3; 32])];
    let mut files = std::collections::BTreeMap::new();
    for (i, path) in ["held.rs", "modified.rs", "absent.rs"].into_iter().enumerate() {
        let tag = hybrid::tag_path(&path_key.0, &scope.repo, path).unwrap();
        stored.put(&objects[i], &i).unwrap();
        files.insert(
            tag,
            File {
                blob,
                segments: vec![objects[i]],
            },
        );
    }
    stored.flush().unwrap();
    fs::create_dir(snapshot.join("blobs")).unwrap();
    fs::write(snapshot.join("blobs").join(blob.to_hex()), contents).unwrap();
    fs::write(
        snapshot.join("manifest.json"),
        serde_json::to_vec(&Manifest {
            version: 1,
            tenant: "fixture".into(),
            scope: scope.clone(),
            files,
        })
        .unwrap(),
    )
    .unwrap();
    let service = Arc::new(Service::open(&snapshot, "fixture").unwrap());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
    let address = format!("http://{}", listener.local_addr().unwrap());
    let repo = scope.repo.clone();
    let router = service.router(Arc::new(cerag_authz::audit::MemoryAudit::default()), move |req| {
        (req.headers().get("authorization")? == "Bearer fixture").then(|| Principal {
            user: "fixture".into(),
            tenant: "fixture".into(),
            access: cerag_authz::ReadScope::only([repo.clone()]),
        })
    });
    let server = runtime.spawn(hybrid::serve(listener, router));
    let out = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .env("CERAG_HOME", &home)
        .env("CERAG_HYBRID_TOKEN", "fixture")
        .env_remove("CERAG_LOG")
        .args([
            "hybrid",
            "pull",
            "--url",
            &address,
            "--repo",
            &scope.repo,
            "--generation",
            &scope.generation,
            "--root",
            root.to_str().unwrap(),
            "--key",
            key_file.to_str().unwrap(),
            "--file",
            "held.rs",
            "--file",
            "modified.rs",
            "--file",
            "absent.rs",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "reused segments for 1/3 requested files"
    );
    let index = cerag_catalog::Index::open(home.join("index")).unwrap();
    assert_eq!(index.store.get::<usize>(&objects[0]).unwrap(), Some(0));
    assert!(!index.store.contains(&objects[1]).unwrap());
    assert!(!index.store.contains(&objects[2]).unwrap());
    server.abort();
}
