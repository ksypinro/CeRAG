//! Manifest properties: determinism, structural sharing, and diff against a brute-force reference.

use cerag_cas::{MemoryStore, SegmentStore};
use cerag_catalog::manifest::{self, Change, FileMode, FileRecord};
use std::collections::BTreeMap;

fn rec(oid: &str) -> FileRecord {
    FileRecord {
        blob_oid: oid.into(),
        size: oid.len() as u64,
        mode: FileMode::Regular,
        class_flags: 0,
        reasons: vec![],
        language: None,
        segments: vec![],
    }
}

/// A small deterministic generator, so failures reproduce.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn random_tree(g: &mut Lcg, n: usize) -> BTreeMap<String, FileRecord> {
    let dirs = ["", "src", "src/a", "src/a/b", "docs", "tests", "z"];
    let mut m = BTreeMap::new();
    for _ in 0..n {
        let d = dirs[g.below(dirs.len() as u64) as usize];
        let name = format!("f{}.rs", g.below(40));
        let path = if d.is_empty() { name } else { format!("{d}/{name}") };
        m.insert(path, rec(&format!("{:x}", g.below(5))));
    }
    // Directory names must not collide with file names; the generator never makes `src` a file.
    m
}

fn brute_force(old: &BTreeMap<String, FileRecord>, new: &BTreeMap<String, FileRecord>) -> Vec<Change> {
    let mut out = Vec::new();
    for (p, r) in old {
        match new.get(p) {
            None => out.push(Change::Removed(p.clone())),
            Some(n) if n != r => out.push(Change::Modified(p.clone())),
            _ => {}
        }
    }
    for p in new.keys().filter(|p| !old.contains_key(*p)) {
        out.push(Change::Added(p.clone()));
    }
    out.sort_by(|a, b| path(a).cmp(path(b)));
    out
}

fn path(c: &Change) -> &str {
    match c {
        Change::Added(p) | Change::Removed(p) | Change::Modified(p) => p,
    }
}

#[test]
fn equal_inputs_give_byte_identical_manifests() {
    let mut g = Lcg(7);
    let files = random_tree(&mut g, 200);
    cerag_testkit::determinism::assert_deterministic("manifest build", || {
        let store = MemoryStore::new();
        // Reverse the input order each time: the root must not depend on it.
        let root = manifest::build(&store, files.clone().into_iter().rev()).unwrap();
        let mut bytes = root.0.to_vec();
        let mut keys = Vec::new();
        manifest::node_keys(&store, &root, &mut keys).unwrap();
        for k in keys {
            bytes.extend(store.get_raw(&k).unwrap().unwrap());
        }
        bytes
    });
}

#[test]
fn one_changed_file_rewrites_only_its_path() {
    let store = MemoryStore::new();
    let mut files = BTreeMap::new();
    for d in ["a", "b", "c", "c/d"] {
        for i in 0..5 {
            files.insert(format!("{d}/f{i}"), rec("1"));
        }
    }
    let r1 = manifest::build(&store, files.clone()).unwrap();
    let before = store.list().unwrap().len();
    files.insert("c/d/f3".into(), rec("2"));
    let r2 = manifest::build(&store, files).unwrap();
    // New nodes: c/d, c, and the root. a and b are shared.
    assert_eq!(store.list().unwrap().len() - before, 3);
    assert_eq!(
        manifest::diff(&store, &r1, &r2).unwrap(),
        vec![Change::Modified("c/d/f3".into())]
    );
}

#[test]
fn diff_matches_brute_force() {
    let mut g = Lcg(42);
    let store = MemoryStore::new();
    for round in 0..200 {
        let n = 1 + g.below(60) as usize;
        let old = random_tree(&mut g, n);
        let mut new = old.clone();
        for _ in 0..g.below(10) {
            match g.below(3) {
                0 => {
                    let p = format!("src/a/n{}.rs", g.below(20));
                    new.insert(p, rec("9"));
                }
                1 => {
                    if let Some(k) = new.keys().nth(g.below(new.len().max(1) as u64) as usize).cloned() {
                        new.remove(&k);
                    }
                }
                _ => {
                    if let Some(k) = new.keys().nth(g.below(new.len().max(1) as u64) as usize).cloned() {
                        new.insert(k, rec("8"));
                    }
                }
            }
        }
        let a = manifest::build(&store, old.clone()).unwrap();
        let b = manifest::build(&store, new.clone()).unwrap();
        assert_eq!(
            manifest::diff(&store, &a, &b).unwrap(),
            brute_force(&old, &new),
            "round {round}"
        );
        assert_eq!(
            manifest::files(&store, &b)
                .unwrap()
                .into_iter()
                .collect::<BTreeMap<_, _>>(),
            new,
            "round {round}"
        );
    }
}

#[test]
fn file_replaced_by_directory_is_a_removal_and_additions() {
    let store = MemoryStore::new();
    let a = manifest::build(&store, [("x".to_string(), rec("1"))]).unwrap();
    let b = manifest::build(
        &store,
        [("x/y".to_string(), rec("1")), ("x/z".to_string(), rec("1"))],
    )
    .unwrap();
    assert_eq!(
        manifest::diff(&store, &a, &b).unwrap(),
        vec![
            Change::Removed("x".into()),
            Change::Added("x/y".into()),
            Change::Added("x/z".into())
        ]
    );
    assert!(
        manifest::build(
            &store,
            [("x".to_string(), rec("1")), ("x/y".to_string(), rec("1"))]
        )
        .is_err()
    );
}

#[test]
fn apply_matches_a_full_rebuild() {
    let mut g = Lcg(11);
    let store = MemoryStore::new();
    for round in 0..200 {
        let n = 1 + g.below(50) as usize;
        let old = random_tree(&mut g, n);
        let base = manifest::build(&store, old.clone()).unwrap();
        let mut new = old.clone();
        let mut changes: BTreeMap<String, Option<FileRecord>> = BTreeMap::new();
        for _ in 0..1 + g.below(8) {
            match g.below(3) {
                0 => {
                    let p = format!("src/a/n{}.rs", g.below(20));
                    new.insert(p.clone(), rec("7"));
                    changes.insert(p, Some(rec("7")));
                }
                1 => {
                    if let Some(k) = new.keys().nth(g.below(new.len().max(1) as u64) as usize).cloned() {
                        new.remove(&k);
                        changes.insert(k, None);
                    }
                }
                _ => {
                    if let Some(k) = new.keys().nth(g.below(new.len().max(1) as u64) as usize).cloned() {
                        new.insert(k.clone(), rec("6"));
                        changes.insert(k, Some(rec("6")));
                    }
                }
            }
        }
        let patched = manifest::apply(&store, &base, &changes).unwrap();
        if new.is_empty() {
            assert!(
                manifest::files(&store, &patched).unwrap().is_empty(),
                "round {round}"
            );
            continue;
        }
        assert_eq!(
            patched,
            manifest::build(&store, new.clone()).unwrap(),
            "round {round}: apply differs from a rebuild"
        );
    }
}
