//! The graph: hierarchy, overrides, unresolved call sites, def-use, import cycles, traversal limits,
//! determinism, and incremental linking with early cutoff (INC-011, INC-092).

mod common;

use cerag_cas::MemoryStore;
use cerag_link::traverse::{self, Limits};
use cerag_link::{EdgeKind, LinkTable, NodeKind, Tier};

fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(p, c)| (p.to_string(), c.to_string())).collect()
}

fn node(t: &LinkTable, qualified: &str) -> u32 {
    let hits: Vec<u32> = (0..t.len() as u32)
        .filter(|&n| t.node_kind(n) != NodeKind::File && t.nodes.qualified[n as usize] == qualified)
        .collect();
    assert_eq!(hits.len(), 1, "{qualified}: {hits:?}");
    hits[0]
}

fn edges(t: &LinkTable, from: u32, kind: EdgeKind) -> Vec<(String, Tier)> {
    t.out_edges(from)
        .filter(|e| e.kind == kind)
        .map(|e| (t.nodes.qualified[e.dst as usize].clone(), e.tier))
        .collect()
}

const PY: &[(&str, &str)] = &[
    ("pkg/__init__.py", ""),
    (
        "pkg/base.py",
        "class Base:\n    def run(self):\n        return self.step()\n\n    def step(self):\n        return 1\n\n\nclass Mixin:\n    def log(self):\n        pass\n",
    ),
    (
        "pkg/impl.py",
        "from .base import Base, Mixin\nfrom . import util\n\n\nclass Impl(Base, Mixin):\n    def step(self):\n        x = 2\n        y = x + 1\n        return util.helper(y)\n\n\ndef go():\n    Impl().run()\n    getattr(Impl, 'run')()\n    mystery()\n",
    ),
    (
        "pkg/util.py",
        "from . import impl\n\n\ndef helper(v):\n    return v\n",
    ),
];

#[test]
fn hierarchy_overrides_dispatch_and_unresolved_calls() {
    let store = MemoryStore::new();
    let t = common::link_files(&store, &files(PY)).table;
    let imp = node(&t, "Impl");
    let mut sup = edges(&t, imp, EdgeKind::Extends);
    sup.sort();
    assert_eq!(
        sup,
        [
            ("Base".to_string(), Tier::Resolved),
            ("Mixin".to_string(), Tier::Resolved)
        ]
    );
    assert_eq!(
        edges(&t, node(&t, "Impl.step"), EdgeKind::Overrides),
        [("Base.step".to_string(), Tier::Resolved)]
    );
    // `self.step()` in Base.run: Base.step statically, Impl.step by dispatch (candidate).
    let mut calls = edges(&t, node(&t, "Base.run"), EdgeKind::Calls);
    calls.sort();
    assert_eq!(
        calls,
        [
            ("Base.step".to_string(), Tier::Resolved),
            ("Impl.step".to_string(), Tier::Candidate)
        ]
    );
    // `util.helper(y)` through a module import.
    assert!(
        edges(&t, node(&t, "Impl.step"), EdgeKind::Calls).contains(&("helper".to_string(), Tier::Resolved))
    );
    // `Impl()` instantiates.
    assert!(
        edges(&t, node(&t, "go"), EdgeKind::Instantiates).contains(&("Impl".to_string(), Tier::Resolved))
    );
    // Unresolved call sites keep their name (GRA-031).
    let names: Vec<&str> = t.unresolved.iter().map(|u| u.name.as_str()).collect();
    assert!(
        names.contains(&"mystery") && names.contains(&"getattr"),
        "{names:?}"
    );
    // Def-use inside Impl.step: x is defined then used (GRA-034).
    assert!(
        t.flows.iter().any(|f| f.def_line == 8 && f.use_line == 9),
        "{:?}",
        t.flows
    );
    // impl.py and util.py import each other: a cycle (GRA-030).
    let cycles: Vec<Vec<&str>> = t
        .cycles
        .iter()
        .map(|c| c.iter().map(|&n| t.node_path(n)).collect())
        .collect();
    assert_eq!(cycles, [vec!["pkg/impl.py", "pkg/util.py"]]);
    // Every edge carries its evidence (GRA-003).
    for e in (0..t.edges.src.len() as u32).map(|i| t.edge(i)) {
        assert!(e.line >= 1 && e.end >= e.start, "{e:?}");
    }
    assert!(t.extractor.starts_with("cerag-link/"));
}

#[test]
fn traversal_is_bounded_and_reports_truncation() {
    let store = MemoryStore::new();
    let t = common::link_files(&store, &files(PY)).table;
    let helper = node(&t, "helper");
    let all = traverse::reverse_references(
        &t,
        helper,
        Limits {
            depth: 10,
            ..Limits::default()
        },
    );
    let names: Vec<&str> = all
        .reached
        .iter()
        .map(|r| t.nodes.qualified[r.node as usize].as_str())
        .collect();
    assert!(names.contains(&"Impl.step"), "{names:?}");
    assert!(all.truncated.is_none());
    let shallow = traverse::reverse_references(
        &t,
        helper,
        Limits {
            depth: 1,
            ..Limits::default()
        },
    );
    assert!(shallow.reached.iter().all(|r| r.depth == 1));
    assert_eq!(shallow.truncated, Some("depth"));
    let few = traverse::reverse_references(
        &t,
        helper,
        Limits {
            depth: 10,
            nodes: 1,
            ..Limits::default()
        },
    );
    assert_eq!((few.reached.len(), few.truncated), (1, Some("nodes")));
    // Resolved-only skips the dispatch candidate.
    let callees = traverse::callees(
        &t,
        node(&t, "Base.run"),
        Limits {
            min_tier: Tier::Resolved,
            ..Limits::default()
        },
    );
    let names: Vec<&str> = callees
        .reached
        .iter()
        .map(|r| t.nodes.qualified[r.node as usize].as_str())
        .collect();
    assert_eq!(names, ["Base.step"]);
    let up = traverse::hierarchy(&t, node(&t, "Impl"), true, Limits::default());
    assert_eq!(up.reached.len(), 2);
    let down = traverse::hierarchy(&t, node(&t, "Base"), false, Limits::default());
    assert_eq!(
        down.reached.iter().map(|r| r.node).collect::<Vec<_>>(),
        [node(&t, "Impl")]
    );
    let (path, _) = traverse::shortest_path(
        &t,
        node(&t, "go"),
        helper,
        Limits {
            depth: 6,
            ..Limits::default()
        },
    );
    let path = path.expect("go reaches helper");
    assert_eq!(t.edge(*path.last().unwrap()).dst, helper);
    let nb = traverse::neighbourhood(&t, node(&t, "Impl"));
    assert!(
        nb.out.contains_key("EXTENDS") && nb.inc.contains_key("INSTANTIATES"),
        "{nb:?}"
    );
}

#[test]
fn linking_is_deterministic() {
    let a = common::link_files(&MemoryStore::new(), &files(PY)).table;
    let b = common::link_files(&MemoryStore::new(), &files(PY)).table;
    assert_eq!(a, b);
    let store = MemoryStore::new();
    let first = common::link_files(&store, &files(PY));
    let again = common::link_files(&store, &files(PY));
    assert_eq!(first.table, again.table);
    assert_eq!(
        (again.resolved_files, again.summaries_built),
        (0, 0),
        "everything comes from the cache"
    );
}

fn edited(base: &[(String, String)], path: &str, f: impl Fn(&str) -> String) -> Vec<(String, String)> {
    base.iter()
        .map(|(p, c)| {
            if p == path {
                (p.clone(), f(c))
            } else {
                (p.clone(), c.clone())
            }
        })
        .collect()
}

#[test]
fn a_body_only_edit_relinks_only_the_edited_file() {
    for lang in ["python", "typescript", "java", "go", "rust", "csharp", "cpp"] {
        let base = common::fixture(lang);
        let store = MemoryStore::new();
        let first = common::link_files(&store, &base);
        // Change a body without touching any declaration: append a statement to a comment line's
        // neighbour, which changes the blob, the facts and the body hash, not the interface.
        let target = base
            .iter()
            .find(|(p, c)| !cerag_link::is_manifest(p) && c.contains("@link"))
            .map(|(p, _)| p.clone())
            .unwrap();
        let next = edited(&base, &target, |c| c.replacen("@link", "edited body @link", 1));
        let inc = common::link_files(&store, &next);
        assert_eq!(inc.resolved_files, 1, "{lang}: only {target} is re-resolved");
        assert_eq!(
            inc.reused_files as usize,
            first.resolved_files as usize - 1,
            "{lang}"
        );
        let full = common::link_files(&MemoryStore::new(), &next);
        assert_eq!(inc.table, full.table, "{lang}: incremental equals full");
    }
}

#[test]
fn an_interface_edit_relinks_dependents() {
    let base = files(PY);
    let store = MemoryStore::new();
    common::link_files(&store, &base);
    // Rename Base.step: Base.run, Impl.step's override and impl.py's dispatch all change.
    let next = edited(&base, "pkg/base.py", |c| c.replace("step", "stage"));
    let inc = common::link_files(&store, &next);
    assert!(
        inc.resolved_files >= 2,
        "base.py and impl.py: {}",
        inc.resolved_files
    );
    let full = common::link_files(&MemoryStore::new(), &next);
    assert_eq!(inc.table, full.table);
    assert!(edges(&inc.table, node(&inc.table, "Impl.step"), EdgeKind::Overrides).is_empty());
}

/// Random edits: after each, the incremental link equals a full link from an empty cache.
#[test]
fn incremental_linking_equals_a_full_link_after_random_edits() {
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for lang in ["python", "typescript", "go", "java"] {
        let mut cur = common::fixture(lang);
        let store = MemoryStore::new();
        common::link_files(&store, &cur);
        let sources: Vec<usize> = (0..cur.len())
            .filter(|&i| !cerag_link::is_manifest(&cur[i].0))
            .collect();
        for round in 0..12 {
            let i = sources[(next() % sources.len() as u64) as usize];
            let (path, text) = cur[i].clone();
            let ext = path.rsplit('.').next().unwrap();
            let comment = if ext == "py" { "#" } else { "//" };
            let n = next() % 5;
            let new = match n {
                // Body-only: a comment line.
                0 => format!("{text}\n{comment} edit {round}\n"),
                // A new module-level function that calls something that exists.
                1 => match ext {
                    "py" => format!("{text}\n\ndef added_{round}():\n    return make_user('x')\n"),
                    "go" => format!("{text}\nfunc added{round}() {{ New() }}\n"),
                    "java" => text.replacen(
                        "}\n",
                        &format!("}}\nclass Added{round} {{ void f() {{ }} }}\n"),
                        1,
                    ),
                    _ => format!("{text}\nexport function added{round}() {{ return makeUser('x'); }}\n"),
                },
                // Rename an identifier that other files use.
                2 => text
                    .replace("make_user", "build_user")
                    .replace("makeUser", "buildUser")
                    .replace("NewUser", "MakeUser"),
                // Undo the rename.
                3 => text
                    .replace("build_user", "make_user")
                    .replace("buildUser", "makeUser")
                    .replace("MakeUser", "NewUser"),
                // Delete the last line.
                _ => text
                    .lines()
                    .take(text.lines().count().saturating_sub(1))
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            cur[i] = (path.clone(), new);
            let inc = common::link_files(&store, &cur);
            let full = common::link_files(&MemoryStore::new(), &cur);
            assert_eq!(inc.table, full.table, "{lang} round {round}: edit {n} of {path}");
        }
    }
}
