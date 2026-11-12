//! Golden suites per language (BP-08 evidence). Each case is one source file; the expectation is a
//! readable summary of its facts. Rewrite with `UPDATE_GOLDEN=1`, then review every change.
//!
//! Invariants checked on every case, beyond the comparison: every range lies inside the blob, every
//! symbol's name range spells its name (offsets are into the original bytes, ING-023), and children
//! nest inside their parents.

use cerag_facts::{FactSegment, Role};
use cerag_parse::{Job, Overrides, Registry, worker::run_job};
use serde_json::json;
use std::path::Path;

fn input(case: &Path) -> (String, Vec<u8>) {
    let dir = case.join("input");
    let entry = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .next()
        .unwrap();
    let name = entry.file_name().to_string_lossy().into_owned();
    (name, std::fs::read(entry.path()).unwrap())
}

fn facts(path: &str, bytes: &[u8]) -> FactSegment {
    let reg = Registry::builtin();
    let lang = reg
        .detect(path, Some(bytes), &Overrides::default())
        .map(|l| l.name.clone());
    run_job(&Job {
        path: path.into(),
        language: lang,
        bytes: bytes.to_vec(),
        occurrences: true,
        timeout_ms: 5_000,
    })
    .unwrap()
}

fn check_invariants(path: &str, bytes: &[u8], f: &FactSegment) {
    let n = bytes.len() as u32;
    let text = |r: cerag_facts::Range| {
        String::from_utf8_lossy(&bytes[r.start as usize..r.end as usize]).into_owned()
    };
    for s in &f.outline {
        assert!(
            s.body_range.end <= n && s.name_range.end <= n,
            "{path}: {} out of bounds",
            s.name
        );
        if !s.name_range.is_empty() {
            assert_eq!(
                text(s.name_range),
                s.name,
                "{path}: name range of {}",
                s.qualified_name
            );
        }
        if let Some(p) = s.parent {
            let p = &f.outline[p as usize];
            assert!(
                p.body_range.contains(&s.body_range),
                "{path}: {} not inside {}",
                s.name,
                p.name
            );
        }
    }
    for o in &f.occurrences {
        assert!(o.range.end <= n, "{path}: occurrence out of bounds");
        assert_eq!(text(o.range), o.name, "{path}: occurrence text");
    }
    for r in f
        .comments
        .iter()
        .chain(&f.strings)
        .chain(f.imports.iter().map(|i| &i.range))
    {
        assert!(r.end <= n && r.start <= r.end, "{path}: range out of bounds");
    }
}

fn summary(path: &str, bytes: &[u8], f: &FactSegment) -> String {
    let line = |o: u32| f.line_of(o);
    let outline: Vec<String> = f
        .outline
        .iter()
        .map(|s| {
            let mut l = format!(
                "L{} {} {}",
                line(s.name_range.start),
                s.kind.name(),
                s.qualified_name
            );
            if let Some(v) = s.visibility {
                l.push_str(&format!(
                    " [{}]",
                    serde_json::to_value(v).unwrap().as_str().unwrap()
                ));
            }
            l.push_str(&format!(" :: {}", s.signature));
            if let Some(d) = &s.doc {
                l.push_str(&format!(" // {}", d.replace('\n', " ")));
            }
            if let Some(r) = s.region {
                l.push_str(&format!(" (region {r})"));
            }
            l
        })
        .collect();
    let imports: Vec<String> = f
        .imports
        .iter()
        .map(|i| {
            let mut l = format!("L{} {} `{}`", line(i.range.start), i.kind, i.specifier);
            if !i.names.is_empty() {
                l.push_str(&format!(" names={}", i.names.join(",")));
            }
            if let Some(a) = &i.alias {
                l.push_str(&format!(" as={a}"));
            }
            if i.wildcard {
                l.push_str(" *");
            }
            if i.reexport {
                l.push_str(" reexport");
            }
            l
        })
        .collect();
    let mut roles = std::collections::BTreeMap::new();
    for o in &f.occurrences {
        let k = o
            .role
            .map(|r| format!("{r:?}").to_lowercase())
            .unwrap_or_else(|| "none".into());
        *roles.entry(k).or_insert(0u32) += 1;
    }
    let resolved: Vec<String> = f
        .occurrences
        .iter()
        .filter(|o| o.role != Some(Role::Def))
        .filter_map(|o| {
            let (s, b) = o.binding?;
            let b = &f.scopes[s as usize].bindings[b as usize];
            Some(format!(
                "{}@L{} -> L{}",
                o.name,
                line(o.range.start),
                line(b.name_range.start)
            ))
        })
        .take(12)
        .collect();
    let regions: Vec<String> = f
        .regions
        .iter()
        .map(|r| format!("{} {} L{}", r.kind, r.language, line(r.range.start)))
        .collect();
    let v = json!({
        "file": path,
        "language": f.language,
        "tier": f.tier,
        "precision": f.precision,
        "bytes": bytes.len(),
        "lines": f.line_table.len(),
        "errors": f.parse_status.error_count,
        "incomplete": f.parse_status.incomplete,
        "outline": outline,
        "imports": imports,
        "regions": regions,
        "occurrence_roles": roles,
        "resolved_sample": resolved,
        "scopes": f.scopes.len(),
        "comments": f.comments.len(),
        "strings": f.strings.len(),
    });
    serde_json::to_string_pretty(&v).unwrap() + "\n"
}

#[test]
fn golden_suites() {
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let n = cerag_testkit::run_golden(&suite, |case| {
        let (name, bytes) = input(case);
        let f = facts(&name, &bytes);
        check_invariants(&name, &bytes, &f);
        summary(&name, &bytes, &f)
    })
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(n >= 20, "{n} cases");
}
