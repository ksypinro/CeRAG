//! BP-46 scheduling, blob evidence and publication against checked SCIP output.

use cerag_cas::{SegmentKey, SegmentStore};
use cerag_catalog::{Index, IngestOptions, LayerState, freshness, graph, ingest, manifest, precise};
use cerag_git::Repo;
use cerag_link::{Tier, accuracy, scip};
use std::collections::BTreeMap;
use std::path::Path;

fn git(path: &Path, args: &[&str]) {
    let out = cerag_git::git_command(Some(path))
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(path: &Path, name: &str, text: &[u8]) {
    let file = path.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn commit(path: &Path) {
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "fixture"]);
}

fn setup() -> (tempfile::TempDir, Repo, Index, IngestOptions) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().canonicalize().unwrap().join("source");
    std::fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q"]);
    let repo = Repo::open(src).unwrap();
    let index = Index::open(tmp.path().join("index")).unwrap();
    let opts = IngestOptions {
        repo_name: "fixture".into(),
        rev: "HEAD".into(),
        ref_name: "HEAD".into(),
        config_hash: "bp46-sample".into(),
        isolation: Default::default(),
    };
    (tmp, repo, index, opts)
}

fn keys(repo: &Repo, index: &Index, opts: &IngestOptions) -> BTreeMap<String, SegmentKey> {
    let r = ingest(repo, &index.store, &index.catalog, opts).unwrap();
    let table = graph::load_syntactic(&index.store, &r.generation)
        .unwrap()
        .unwrap();
    let files = manifest::files(&index.store, &r.generation.root().unwrap())
        .unwrap()
        .into_iter()
        .collect();
    let inputs = precise::Inputs::new(repo, &index.store, &table.projects, &files).unwrap();
    table
        .projects
        .projects
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                p.name.clone(),
                inputs.key(i as u32, "fixture 1", "env 1").unwrap(),
            )
        })
        .collect::<BTreeMap<_, _>>()
}

#[test]
fn dependency_keys_follow_signatures_and_conservative_interface_changes() {
    let (_tmp, repo, index, opts) = setup();
    let top = repo.path();
    let test = "\n#[test] fn check() { assert!(private() > 0); }\n";
    let source = |body: &str| format!("{body}{test}");
    for proj in ["provider", "client", "transitive", "unrelated"] {
        let dep = match proj {
            "client" => "\n[dependencies]\nprovider = { path = \"../provider\" }",
            "transitive" => "\n[dependencies]\nclient = { path = \"../client\" }",
            _ => "",
        };
        write(
            top,
            &format!("{proj}/Cargo.toml"),
            format!("[package]\nname = \"{proj}\"\nversion = \"0.1.0\"\n{dep}\n").as_bytes(),
        );
        write(
            top,
            &format!("{proj}/src/lib.rs"),
            source("pub fn api() -> i32 { private() }\nfn private() -> i32 { 1 }\n").as_bytes(),
        );
    }
    commit(top);
    let keys = || keys(&repo, &index, &opts);
    let first = keys();
    assert_eq!(first, keys());
    write(
        top,
        "provider/src/lib.rs",
        source("pub fn api() -> i32 { private() }\nfn private() -> i32 { 2 }\n").as_bytes(),
    );
    commit(top);
    let private = keys();
    assert_ne!(private["provider"], first["provider"]);
    for name in ["client", "transitive", "unrelated"] {
        assert_eq!(private[name], first[name], "{name}");
    }
    write(
        top,
        "provider/src/lib.rs",
        source("pub fn api(value: i32) -> i32 { private() + value }\nfn private() -> i32 { 2 }\n").as_bytes(),
    );
    commit(top);
    let public = keys();
    for name in ["provider", "client", "transitive"] {
        assert_ne!(public[name], private[name], "{name}");
    }
    assert_eq!(public["unrelated"], private["unrelated"]);

    let nested = format!("{}u8{}", "Option<".repeat(40), ">".repeat(40));
    let long = format!("pub fn api(_: {nested}, payload: i32) {{}}");
    let changed_long = long.replace("payload: i32", "payload: i64");
    assert!(long.find("payload").unwrap() > 240);

    for (before, after) in [
        (
            "pub struct Export { pub inner: i32 }",
            "pub struct Export { pub inner: i64 }",
        ),
        (
            "pub struct Export; impl Iterator for Export { type Item = i32; fn next(&mut self) -> Option<i32> { None } }",
            "pub struct Export; impl Iterator for Export { type Item = i64; fn next(&mut self) -> Option<i64> { None } }",
        ),
        (
            "#[macro_export] macro_rules! shape { () => { 1 }; }",
            "#[macro_export] macro_rules! shape { () => { true }; }",
        ),
        (&long, &changed_long),
    ] {
        write(top, "provider/src/lib.rs", before.as_bytes());
        commit(top);
        let old = keys();
        write(top, "provider/src/lib.rs", after.as_bytes());
        commit(top);
        let new = keys();
        for name in ["provider", "client", "transitive"] {
            assert_ne!(old[name], new[name], "{name}: {before}");
        }
        assert_eq!(old["unrelated"], new["unrelated"]);
    }
}

#[test]
fn nested_projects_include_ancestor_resolution_configuration() {
    let (_tmp, repo, index, opts) = setup();
    let top = repo.path();
    write(
        top,
        "team/web/package.json",
        br#"{"name":"web","version":"1.0.0"}"#,
    );
    write(top, "team/web/main.ts", b"export const value = 1;\n");
    write(
        top,
        "tool/Cargo.toml",
        b"[package]\nname = \"tool\"\nversion = \"0.1.0\"\n",
    );
    write(top, "tool/src/lib.rs", b"pub fn api() {}");
    write(
        top,
        "python/nested/pyproject.toml",
        b"[project]\nname = \"nested\"\nversion = \"0.1.0\"\n",
    );
    write(top, "python/nested/main.py", b"def main(): pass\n");
    commit(top);
    let mut old = keys(&repo, &index, &opts);
    for (project, path, from, to) in [
        (
            "web",
            "team/tsconfig.paths.json",
            r#"{"compilerOptions":{"paths":{"@/*":["./first/*"]}}}"#,
            r#"{"compilerOptions":{"paths":{"@/*":["./second/*"]}}}"#,
        ),
        (
            "tool",
            ".cargo/config.toml",
            "[build]\ntarget-dir = \"first\"\n",
            "[build]\ntarget-dir = \"second\"\n",
        ),
        (
            "nested",
            "python/pyproject.toml",
            "[tool.pyright]\npythonVersion = \"3.11\"\n",
            "[tool.pyright]\npythonVersion = \"3.12\"\n",
        ),
    ] {
        write(top, path, from.as_bytes());
        commit(top);
        let added = keys(&repo, &index, &opts);
        assert_ne!(added[project], old[project], "{path}");
        write(top, path, to.as_bytes());
        commit(top);
        let edited = keys(&repo, &index, &opts);
        assert_ne!(edited[project], added[project], "{path}");
        for (name, key) in &old {
            if name != project {
                assert_eq!(edited[name], *key, "{path}: {name}");
            }
        }
        old = edited;
    }
}

fn fixture_files(path: &Path, dest: &Path) {
    for entry in std::fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let out = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fixture_files(&entry.path(), &out);
        } else if entry.path().extension().is_none_or(|e| e != "scip") {
            std::fs::create_dir_all(dest).unwrap();
            std::fs::copy(entry.path(), out).unwrap();
        }
    }
}

#[test]
fn fixture_documents_attach_to_a_new_generation() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/eval/bp46/fixtures");
    for lang in ["rust", "python", "js"] {
        let (_tmp, repo, index, opts) = setup();
        fixture_files(&fixtures.join(lang), repo.path());
        commit(repo.path());
        let base = ingest(&repo, &index.store, &index.catalog, &opts)
            .unwrap()
            .generation;
        let files = manifest::files(&index.store, &base.root().unwrap())
            .unwrap()
            .into_iter()
            .collect();
        let scip = scip::decode(&std::fs::read(fixtures.join(lang).join("index.scip")).unwrap()).unwrap();
        let first = &scip.documents[0].path;
        let before = std::fs::read(repo.path().join(first)).unwrap();
        write(repo.path(), first, b"unincluded workspace text");
        let add = || precise::ingest(&repo, &index.store, repo.path(), "", &files, scip.clone());
        assert_eq!(add().unwrap_err(), precise::Failure::InvalidOutput, "{lang}");
        assert_eq!(
            index
                .catalog
                .resolve("fixture", "HEAD")
                .unwrap()
                .unwrap()
                .generation,
            base.id
        );
        write(repo.path(), first, &before);
        if scip.documents.len() > 1 {
            write(
                repo.path(),
                first,
                String::from_utf8_lossy(&before).replace('\n', "\r\n").as_bytes(),
            );
            let partial = add().unwrap().0;
            assert_eq!(partial.documents.len(), scip.documents.len() - 1);
            write(repo.path(), first, &before);
        }
        let (project, _fresh) = add().unwrap_or_else(|e| panic!("{lang}: {e:?}"));
        assert_eq!(project.documents.len(), scip.documents.len());
        assert_eq!(add().unwrap().1, 0);
        let cache = SegmentKey::of_content("bp46 fixture project", lang.as_bytes());
        index.store.put(&cache, &project).unwrap();
        let projects = BTreeMap::from([(cache, project)]);
        let attached =
            precise::publish(&index.store, &index.catalog, &base, "HEAD", &projects, &files).unwrap();
        assert_eq!(attached.commit, base.commit);
        assert_ne!(attached.id, base.id);
        assert_eq!(attached.parent.as_deref(), Some(base.id.as_str()));
        assert_eq!(attached.layers["precise"], LayerState::Ready);
        let watermark = freshness::watermark(
            &index.catalog,
            "fixture",
            "HEAD",
            &Default::default(),
            0,
            &|_, _| None,
        )
        .unwrap();
        assert!(
            watermark
                .layers
                .iter()
                .any(|l| l.layer == "precise" && l.caught_up)
        );
        let table = graph::load(&index.store, &attached).unwrap().unwrap();
        assert!(table.edges.tier.contains(&(Tier::Exact as u8)));
        let report = accuracy::compare(
            &table,
            &scip,
            |path| std::fs::read_to_string(repo.path().join(path)).ok(),
            &Default::default(),
        );
        println!(
            "{lang} {} documents: {}",
            scip.documents.len(),
            serde_json::to_string(
                &report
                    .languages
                    .iter()
                    .map(|(l, v)| (l, (&v.exact, &v.exact_by_kind)))
                    .collect::<BTreeMap<_, _>>()
            )
            .unwrap()
        );
        for (language, counts) in &report.languages {
            assert!(
                counts.exact.agreement().is_some_and(|rate| rate >= 0.995),
                "{language}: {:?}",
                counts.exact
            );
        }
        assert!(
            report
                .totals()
                .exact
                .agreement()
                .is_some_and(|rate| rate >= 0.995)
        );

        let syntactic = graph::load_syntactic(&index.store, &attached).unwrap();
        let absent = SegmentKey::of_content("bp46 intentionally absent fixture", b"");
        for slot in [0, 1] {
            let mut broken = attached.clone();
            broken.indexes.get_mut(precise::INDEX).unwrap()[slot] = absent.to_hex();
            assert_eq!(graph::load(&index.store, &broken).unwrap(), syntactic);
        }
        let mut unsupported = table;
        unsupported.version += 1;
        let key = cerag_link::store_table(&index.store, &unsupported).unwrap();
        let mut broken = attached.clone();
        broken.indexes.get_mut(precise::INDEX).unwrap()[0] = key.to_hex();
        assert_eq!(graph::load(&index.store, &broken).unwrap(), syntactic);
        assert_eq!(
            precise::publish(&index.store, &index.catalog, &attached, "HEAD", &projects, &files).unwrap(),
            attached
        );
        assert_eq!(
            ingest(&repo, &index.store, &index.catalog, &opts)
                .unwrap()
                .generation
                .id,
            attached.id
        );
        assert!(precise::publish(&index.store, &index.catalog, &base, "HEAD", &projects, &files).is_err());
    }
}
