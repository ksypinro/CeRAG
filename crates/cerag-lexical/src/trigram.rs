//! Trigrams and the regex-to-trigram query planner (RET-010).
//!
//! Content is indexed by trigrams of its ASCII-lower-cased bytes, so one index serves case-sensitive and
//! case-insensitive queries. A query is planned in the manner of Google Code Search: each node of the
//! regular expression's syntax tree gets
//!
//! - `exact`: the set of strings it can match, while that set is small, and
//! - `q`: a trigram query every match must satisfy.
//!
//! The plan is **sound**: every string the expression can match satisfies the query, so the index can
//! narrow candidates but never lose a match. Candidates are then checked with the real expression on a
//! linear-time engine (SEC-050).

use regex_syntax::hir::{Class, Hir, HirKind};
use std::collections::BTreeSet;

/// A trigram: three folded bytes packed into a `u32`.
pub type Trigram = u32;

/// Folds a byte for indexing: ASCII upper case to lower case.
#[inline]
pub fn fold(b: u8) -> u8 {
    b.to_ascii_lowercase()
}

/// Packs three folded bytes.
#[inline]
pub fn trigram(a: u8, b: u8, c: u8) -> Trigram {
    (u32::from(fold(a)) << 16) | (u32::from(fold(b)) << 8) | u32::from(fold(c))
}

/// Every distinct trigram of `bytes`, sorted.
pub fn trigrams(bytes: &[u8]) -> Vec<Trigram> {
    let mut v: Vec<Trigram> = bytes.windows(3).map(|w| trigram(w[0], w[1], w[2])).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// A trigram query.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Query {
    /// Every document.
    All,
    /// Documents containing the trigram.
    Tri(Trigram),
    /// All of these.
    And(Vec<Query>),
    /// Any of these.
    Or(Vec<Query>),
}

impl Query {
    /// Conjunction, simplified.
    pub fn and(a: Query, b: Query) -> Query {
        let mut parts = Vec::new();
        for q in [a, b] {
            match q {
                Query::All => {}
                Query::And(v) => parts.extend(v),
                other => parts.push(other),
            }
        }
        parts.sort();
        parts.dedup();
        match parts.len() {
            0 => Query::All,
            1 => parts.pop().expect("one"),
            _ => Query::And(parts),
        }
    }

    /// Disjunction, simplified: anything OR everything is everything.
    pub fn or(qs: Vec<Query>) -> Query {
        let mut parts = Vec::new();
        for q in qs {
            match q {
                Query::All => return Query::All,
                Query::Or(v) => parts.extend(v),
                other => parts.push(other),
            }
        }
        parts.sort();
        parts.dedup();
        match parts.len() {
            0 => Query::All,
            1 => parts.pop().expect("one"),
            _ => Query::Or(parts),
        }
    }

    /// Whether a document with these (sorted) trigrams can match.
    pub fn matches(&self, doc: &[Trigram]) -> bool {
        match self {
            Query::All => true,
            Query::Tri(t) => doc.binary_search(t).is_ok(),
            Query::And(v) => v.iter().all(|q| q.matches(doc)),
            Query::Or(v) => v.iter().any(|q| q.matches(doc)),
        }
    }
}

/// The query for a literal: all of its trigrams (none if shorter than three bytes).
pub fn literal_query(s: &[u8]) -> Query {
    trigrams(s)
        .into_iter()
        .map(Query::Tri)
        .fold(Query::All, Query::and)
}

const MAX_SET: usize = 64;
const MAX_CLASS: usize = 16;

type Set = BTreeSet<Vec<u8>>;

struct Info {
    exact: Option<Set>,
    q: Query,
}

fn singleton(s: Vec<u8>) -> Set {
    let mut set = Set::new();
    set.insert(s);
    set
}

/// The query a set of strings implies: any of them, each needing all its trigrams.
fn set_query(set: &Set) -> Query {
    if set.iter().any(|s| s.len() < 3) {
        return Query::All;
    }
    Query::or(set.iter().map(|s| literal_query(s)).collect())
}

fn product(a: &Set, b: &Set) -> Set {
    let mut out = Set::new();
    for x in a {
        for y in b {
            let mut s = x.clone();
            s.extend_from_slice(y);
            out.insert(s);
        }
    }
    out
}

fn class_set(c: &Class) -> Option<Set> {
    let mut set = Set::new();
    match c {
        Class::Unicode(u) => {
            for r in u.ranges() {
                let n = (r.end() as u32).saturating_sub(r.start() as u32) as usize + 1;
                if set.len() + n > MAX_CLASS * 4 {
                    return None;
                }
                for cp in r.start() as u32..=r.end() as u32 {
                    if let Some(ch) = char::from_u32(cp) {
                        let mut buf = [0u8; 4];
                        set.insert(ch.encode_utf8(&mut buf).bytes().map(fold).collect());
                    }
                }
            }
        }
        Class::Bytes(b) => {
            for r in b.ranges() {
                let n = usize::from(r.end() - r.start()) + 1;
                if set.len() + n > MAX_CLASS * 4 {
                    return None;
                }
                for x in r.start()..=r.end() {
                    set.insert(vec![fold(x)]);
                }
            }
        }
    }
    // Folding merges `[Aa]` into one string; the class counts after folding.
    if set.len() > MAX_CLASS { None } else { Some(set) }
}

fn analyze(h: &Hir) -> Info {
    match h.kind() {
        HirKind::Empty | HirKind::Look(_) => Info {
            exact: Some(singleton(Vec::new())),
            q: Query::All,
        },
        HirKind::Literal(lit) => Info {
            exact: Some(singleton(lit.0.iter().map(|b| fold(*b)).collect())),
            q: Query::All,
        },
        HirKind::Class(c) => Info {
            exact: class_set(c),
            q: Query::All,
        },
        HirKind::Capture(c) => analyze(&c.sub),
        HirKind::Repetition(r) => {
            if r.min == 0 {
                Info {
                    exact: None,
                    q: Query::All,
                }
            } else if r.max == Some(1) {
                analyze(&r.sub)
            } else {
                let sub = analyze(&r.sub);
                let q = match &sub.exact {
                    Some(set) => Query::and(sub.q, set_query(set)),
                    None => sub.q,
                };
                Info { exact: None, q }
            }
        }
        HirKind::Concat(parts) => {
            let mut q = Query::All;
            let mut all_exact = true;
            let mut run: Option<Set> = Some(singleton(Vec::new()));
            for p in parts {
                let info = analyze(p);
                q = Query::and(q, info.q);
                match (run.take(), info.exact) {
                    (Some(a), Some(b)) if a.len() * b.len() <= MAX_SET => run = Some(product(&a, &b)),
                    (Some(a), Some(b)) => {
                        // Too many combinations: keep what the run so far requires, start a new run.
                        q = Query::and(q, set_query(&a));
                        all_exact = false;
                        run = Some(b);
                    }
                    (Some(a), None) => {
                        q = Query::and(q, set_query(&a));
                        all_exact = false;
                    }
                    (None, Some(b)) => run = Some(b),
                    (None, None) => {}
                }
            }
            if all_exact {
                Info { exact: run, q }
            } else {
                if let Some(r) = &run {
                    q = Query::and(q, set_query(r));
                }
                Info { exact: None, q }
            }
        }
        HirKind::Alternation(alts) => {
            let infos: Vec<Info> = alts.iter().map(analyze).collect();
            if infos.iter().all(|i| i.exact.is_some()) {
                let mut union = Set::new();
                for i in &infos {
                    union.extend(i.exact.as_ref().expect("checked").iter().cloned());
                }
                if union.len() <= MAX_SET {
                    let q = Query::or(infos.into_iter().map(|i| i.q).collect());
                    return Info {
                        exact: Some(union),
                        q,
                    };
                }
            }
            let q = Query::or(
                infos
                    .into_iter()
                    .map(|i| match &i.exact {
                        Some(set) => Query::and(i.q, set_query(set)),
                        None => i.q,
                    })
                    .collect(),
            );
            Info { exact: None, q }
        }
    }
}

/// Plans a trigram query for a parsed regular expression.
pub fn plan(hir: &Hir) -> Query {
    let info = analyze(hir);
    match &info.exact {
        Some(set) => Query::and(info.q, set_query(set)),
        None => info.q,
    }
}

/// Plans a trigram query for a pattern (the same syntax as the `regex` crate).
pub fn plan_pattern(pattern: &str, case_insensitive: bool) -> Result<Query, String> {
    let hir = regex_syntax::ParserBuilder::new()
        .case_insensitive(case_insensitive)
        .build()
        .parse(pattern)
        .map_err(|e| e.to_string())?;
    Ok(plan(&hir))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri(s: &str) -> Query {
        literal_query(s.as_bytes())
    }

    #[test]
    fn plans() {
        assert_eq!(plan_pattern("foobar", false).unwrap(), tri("foobar"));
        assert_eq!(
            plan_pattern("FooBar", true).unwrap(),
            tri("foobar"),
            "case folds into the same trigrams"
        );
        assert_eq!(plan_pattern("ab", false).unwrap(), Query::All);
        assert_eq!(
            plan_pattern("foo.*bar", false).unwrap(),
            Query::and(tri("foo"), tri("bar"))
        );
        assert_eq!(
            plan_pattern("(abc|xyz)def", false).unwrap(),
            Query::or(vec![tri("abcdef"), tri("xyzdef")])
        );
        assert_eq!(
            plan_pattern("f[ao]obar", false).unwrap(),
            Query::or(vec![tri("faobar"), tri("foobar")])
        );
        assert_eq!(plan_pattern("x*", false).unwrap(), Query::All);
        assert_eq!(
            plan_pattern(r"\bget[A-Z]\w+Id\b", false).unwrap(),
            Query::and(tri("get"), Query::All)
        );
        assert!(matches!(
            plan_pattern("(hello)+ world", false).unwrap(),
            Query::And(_)
        ));
    }

    #[test]
    fn queries_evaluate() {
        let doc = trigrams(b"fn foo_bar() {}");
        assert!(tri("foo_bar").matches(&doc));
        assert!(!tri("foobar").matches(&doc));
        assert!(Query::All.matches(&[]));
    }
}
