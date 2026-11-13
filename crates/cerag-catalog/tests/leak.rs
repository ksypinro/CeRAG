//! Seeded secret corpus: ingest it, then search every output for every secret (C-05, ING-080, SEC-034).
//!
//! Outputs searched: every object in the segment store (raw and decoded), the SQLite catalogue and its
//! WAL, all logs and trace events at TRACE level, the ingest report, and every file rendered through
//! `ContentView`.

use cerag_cas::SegmentStore;
use cerag_catalog::{Index, IngestOptions, Rendered, ingest};
use cerag_classify::{RenderOptions, Withheld};
use cerag_git::Repo;
use cerag_testkit::secrets::corpus;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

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

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

#[test]
fn no_seeded_secret_reaches_any_output() {
    let logs = Buf::default();
    let w = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
        .with_writer(move || w.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    let seeded = corpus(2027);
    for s in &seeded {
        write(&src, s.file, &s.body);
    }
    let env_secret = cerag_testkit::secrets::Lcg(5).string("ABCDEFGHJKLMNPQRSTUVWXYZ23456789", 32);
    write(&src, ".env", &format!("STRIPE_KEY={env_secret}\n"));
    write(
        &src,
        "src/trojan.js",
        "if (role !== \"user\u{202E} \u{2066}// admin\u{2069} \u{2066}\") { grant(); }\n",
    );
    write(&src, "vendor/lib/a.go", "package a\n");
    write(&src, "api/gen/client.ts", "export {};\n");
    write(&src, ".gitattributes", "api/gen/** linguist-generated\n");
    write(&src, "big/dump.sql", "select 1;\n");
    write(&src, ".ceragignore", "big/\n");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "seeded"]);

    let repo = Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let opts = IngestOptions {
        repo_name: "leak/test".into(),
        rev: "main".into(),
        ref_name: "refs/heads/main".into(),
        config_hash: "c".into(),
        isolation: Default::default(),
    };
    let report = ingest(&repo, &idx.store, &idx.catalog, &opts).unwrap();
    let generation = report.generation.id.clone();

    // Every file through ContentView.
    let mut rendered = String::new();
    for (path, _) in idx.files(&generation).unwrap() {
        match idx
            .render(&repo, &generation, &path, None, &RenderOptions::default())
            .unwrap()
        {
            Rendered::Text(t) => rendered.push_str(&t),
            Rendered::Withheld(w) => rendered.push_str(&format!("{path}: {w}\n")),
            Rendered::Missing => panic!("{path} missing"),
        }
    }

    // Every stored object, raw and decoded; the catalogue files; the logs; the report.
    let mut haystacks: Vec<(String, Vec<u8>)> = Vec::new();
    for (key, _) in idx.store.list().unwrap() {
        let raw = idx.store.get_raw(&key).unwrap().unwrap();
        haystacks.push((format!("object {key}"), cerag_cas::open(&raw).unwrap()));
        haystacks.push((format!("raw object {key}"), raw));
    }
    for entry in std::fs::read_dir(idx.root()).unwrap() {
        let p = entry.unwrap().path();
        if p.is_file() {
            haystacks.push((p.display().to_string(), std::fs::read(&p).unwrap()));
        }
    }
    haystacks.push(("logs".into(), logs.0.lock().unwrap().clone()));
    haystacks.push(("report".into(), format!("{report:?}").into_bytes()));
    haystacks.push(("rendered".into(), rendered.clone().into_bytes()));
    assert!(logs.0.lock().unwrap().len() > 100, "log capture is not working");

    let mut secrets: Vec<(String, String)> = seeded
        .iter()
        .map(|s| (s.rule.to_string(), s.value.clone()))
        .collect();
    secrets.push(("env file".into(), env_secret.clone()));
    for (rule, value) in &secrets {
        for (name, hay) in &haystacks {
            let found = hay.windows(value.len()).any(|w| w == value.as_bytes());
            assert!(!found, "{rule} secret found in {name}");
        }
    }

    // Detection, not just absence: every seeded file was redacted.
    for s in &seeded {
        let Rendered::Text(t) = idx
            .render(&repo, &generation, s.file, None, &RenderOptions::default())
            .unwrap()
        else {
            panic!("{} withheld", s.file)
        };
        assert!(t.contains("redacted:"), "{}: nothing redacted:\n{t}", s.file);
    }
    // Overlapping rules can both fire on one secret, so findings >= files.
    let stats = &report.generation.stats;
    assert_eq!(
        stats.classes.get("has-secrets").copied(),
        Some(seeded.len() as u64),
        "{stats:?}"
    );
    assert!(stats.secret_findings as usize >= seeded.len(), "{stats:?}");
    assert_eq!(
        idx.render(&repo, &generation, ".env", None, &RenderOptions::default())
            .unwrap(),
        Rendered::Withheld(Withheld::Sensitive)
    );
    assert_eq!(
        idx.render(
            &repo,
            &generation,
            "big/dump.sql",
            None,
            &RenderOptions::default()
        )
        .unwrap(),
        Rendered::Withheld(Withheld::Ignored)
    );

    // Unicode hazards are visible; classification reasons are stored and queryable (ING-012).
    let Rendered::Text(trojan) = idx
        .render(
            &repo,
            &generation,
            "src/trojan.js",
            None,
            &RenderOptions::default(),
        )
        .unwrap()
    else {
        panic!()
    };
    assert!(trojan.contains("\u{27E6}U+202E\u{27E7}"), "{trojan}");
    let reason = |path: &str, class: &str| {
        idx.file(&generation, path)
            .unwrap()
            .unwrap()
            .reasons
            .into_iter()
            .find(|(c, _)| c == class)
            .map(|(_, r)| r)
    };
    assert_eq!(
        reason("vendor/lib/a.go", "vendored").as_deref(),
        Some("vendored.directory")
    );
    assert_eq!(
        reason("api/gen/client.ts", "generated").as_deref(),
        Some(".gitattributes:1 `api/gen/** linguist-generated`")
    );
    assert_eq!(
        reason("big/dump.sql", "ignored").as_deref(),
        Some(".ceragignore `big/`")
    );
    assert_eq!(reason(".env", "sensitive").as_deref(), Some("sensitive.env"));
    assert!(reason("src/trojan.js", "unicode-hazard").is_some());

    // Search can neither find nor show a secret: the index is built from masked text.
    let shards = idx.shards(&generation).unwrap();
    assert!(!shards.is_empty());
    let text_source = cerag_catalog::RepoText {
        repo: &repo,
        store: &idx.store,
    };
    let lit = cerag_lexical::Mode::Literal {
        case_insensitive: false,
        whole_word: false,
    };
    for (rule, value) in &secrets {
        let probe = &value[..value.len().min(24)];
        let r = cerag_lexical::grep(
            &shards,
            &text_source,
            probe,
            &lit,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        assert!(r.hits.is_empty(), "{rule}: literal search found a secret");
        // Ranked search splits a query into subtokens, so look for the secret as an indexed term.
        assert!(
            shards.iter().all(|s| s.df(&value.to_lowercase()) == 0),
            "{rule}: the secret is an indexed term"
        );
    }
    // Ordinary content is searchable.
    let r = cerag_lexical::grep(
        &shards,
        &text_source,
        "grant",
        &lit,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(r.hits[0].path, "src/trojan.js");

    // Incremental: a second commit that changes one file scans one blob.
    write(&src, "src/trojan.js", "grant();\n");
    git(&src, &["commit", "-q", "-am", "fix"]);
    let second = ingest(&repo, &idx.store, &idx.catalog, &opts).unwrap();
    assert_eq!(second.scanned, 1, "unchanged blobs were rescanned");
}
