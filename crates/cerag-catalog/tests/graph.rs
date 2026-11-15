//! The graph layer in generations and overlays (BP-14).

use cerag_catalog::{GcPolicy, Index, IngestOptions, OverlayOptions, collect, graph, ingest, update_overlay};
use cerag_git::Repo;
use cerag_link::{EdgeKind, LinkTable, NodeKind, Tier};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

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

fn opts() -> IngestOptions {
    IngestOptions {
        repo_name: "t".into(),
        rev: "main".into(),
        ref_name: "refs/heads/main".into(),
        config_hash: "c".into(),
        isolation: Default::default(),
    }
}

fn calls(t: &LinkTable, from: &str) -> Vec<(String, Tier)> {
    let n = (0..t.len() as u32)
        .find(|&n| t.node_kind(n) != NodeKind::File && t.nodes.qualified[n as usize] == from)
        .unwrap_or_else(|| panic!("no {from}"));
    let mut v: Vec<_> = t
        .out_edges(n)
        .filter(|e| e.kind == EdgeKind::Calls)
        .map(|e| (t.nodes.qualified[e.dst as usize].clone(), e.tier))
        .collect();
    v.sort();
    v
}

#[test]
fn generations_and_overlays_carry_a_graph_and_gc_keeps_the_link_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(&src, "app/__init__.py", "");
    write(&src, "app/util.py", "def helper():\n    return 1\n");
    write(
        &src,
        "app/main.py",
        "from .util import helper\n\n\ndef run():\n    return helper()\n",
    );
    for i in 0..20 {
        write(
            &src,
            &format!("app/m{i}.py"),
            &format!("from .util import helper\n\n\ndef f{i}():\n    return helper()\n"),
        );
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let r = ingest(&repo, &idx.store, &idx.catalog, &opts()).unwrap();
    assert!(r.generation.indexes.contains_key(graph::GRAPH_INDEX));
    assert_eq!(
        r.generation.layers.get("graph"),
        Some(&cerag_catalog::LayerState::Ready)
    );
    let t = graph::load(&idx.store, &r.generation).unwrap().unwrap();
    assert_eq!(calls(&t, "run"), [("helper".to_string(), Tier::Resolved)]);

    // The working tree: a new function in main.py and an edited helper are in the overlay's graph.
    write(
        &src,
        "app/main.py",
        "from .util import helper, extra\n\n\ndef run():\n    return helper() + extra()\n",
    );
    write(
        &src,
        "app/util.py",
        "def helper():\n    return 1\n\n\ndef extra():\n    return 2\n",
    );
    let o = update_overlay(
        &repo,
        &idx.store,
        &idx.catalog,
        &OverlayOptions {
            repo_name: "t".into(),
            workspace: "default".into(),
            isolation: Default::default(),
        },
    )
    .unwrap();
    let ot = graph::load(&idx.store, &o.generation).unwrap().unwrap();
    assert_eq!(
        calls(&ot, "run"),
        [
            ("extra".to_string(), Tier::Resolved),
            ("helper".to_string(), Tier::Resolved)
        ]
    );
    assert_eq!(calls(&t, "run").len(), 1, "the base graph is unchanged");

    // Collect garbage, then commit: the link cache survived, so only changed files are re-resolved.
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "two"]);
    collect(
        &idx.catalog,
        &idx.store,
        GcPolicy {
            keep: 2,
            grace: Duration::ZERO,
        },
    )
    .unwrap();
    write(
        &src,
        "app/m3.py",
        "from .util import helper\n\n\ndef f3():\n    return helper() + 3\n",
    );
    git(&src, &["commit", "-q", "-am", "three"]);
    let files: Vec<_> = idx
        .files(
            &ingest(&repo, &idx.store, &idx.catalog, &opts())
                .unwrap()
                .generation
                .id,
        )
        .unwrap();
    let g = graph::build(&repo, &idx.store, &files).unwrap();
    assert_eq!(
        g.resolved_files, 0,
        "the ingest already linked this tree, and its cache was kept"
    );
}

/// Graph statistics are stored with every generation, and a graph that changes far more than its files
/// raises an alarm at index time (GRA-083).
#[test]
fn graph_regressions_raise_alarms() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    let module = |i: usize, calls: bool| -> String {
        let mut s = format!("def f{i}():\n    return {i}\n\n\ndef g{i}():\n");
        if calls {
            for j in 0..25 {
                s.push_str(&format!("    f{}()\n", (i + j) % 60));
            }
        }
        s.push_str("    return 0\n");
        s
    };
    let header = |i: usize| -> String {
        (0..60)
            .filter(|&j| j != i)
            .map(|j| format!("from m{j} import f{j}\n"))
            .collect()
    };
    for i in 0..60 {
        write(
            &src,
            &format!("m{i}.py"),
            &format!("{}{}", header(i), module(i, true)),
        );
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let first = ingest(&repo, &idx.store, &idx.catalog, &opts()).unwrap();
    let s1 = graph::load_summary(&idx.store, &first.generation).expect("summary stored");
    assert!(s1.total_edges() >= 1_000, "{s1:?}");
    assert!(first.warnings.iter().all(|w| !w.contains("regression")));
    // A small change: no alarm.
    write(
        &src,
        "m0.py",
        &format!("{}{}# note\n", header(0), module(0, true)),
    );
    git(&src, &["commit", "-qam", "two"]);
    let second = ingest(&repo, &idx.store, &idx.catalog, &opts()).unwrap();
    assert!(
        second.warnings.iter().all(|w| !w.contains("regression")),
        "{:?}",
        second.warnings
    );
    // Same files, the calls and imports gone: the graph collapses, which looks like a regression.
    for i in 0..60 {
        write(&src, &format!("m{i}.py"), &module(i, false));
    }
    git(&src, &["commit", "-qam", "three"]);
    let third = ingest(&repo, &idx.store, &idx.catalog, &opts()).unwrap();
    let alarms: Vec<&String> = third
        .warnings
        .iter()
        .filter(|w| w.contains("graph regression alarm"))
        .collect();
    assert!(!alarms.is_empty(), "{:?}", third.warnings);
    assert!(alarms.iter().any(|a| a.contains("edges per file")), "{alarms:?}");
    assert!(
        alarms[0].contains(&second.generation.id),
        "names the generation compared against"
    );
}
