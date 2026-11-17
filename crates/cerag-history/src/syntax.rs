//! Syntax-level diffs (ING-096): two versions of a file compared symbol by symbol.
//!
//! Symbols are matched by qualified name (and position among symbols of the same name). A matched pair
//! is a **signature** change when the normalised signature differs, a **body** change when the body
//! differs beyond whitespace, and **formatting** when only whitespace differs. A container (class,
//! module, namespace) is compared without its children, so a changed method does not also report its
//! class. Unmatched symbols with the same kind and the same body (ignoring the name) are a **rename**;
//! the rest are **added** or **removed**. Moves between files are found per commit by
//! [`moves`].

use cerag_facts::{FactSegment, Range, Symbol, SymbolKind};
use std::collections::HashMap;

/// How a symbol changed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Change {
    /// New in this version.
    Added,
    /// Gone in this version.
    Removed,
    /// Its signature changed.
    Signature,
    /// Its body changed.
    Body,
    /// Only whitespace changed.
    Formatting,
    /// Renamed from another name in the same file.
    Renamed {
        /// The old qualified name.
        from: String,
    },
    /// Moved here from another file.
    Moved {
        /// The old path.
        from: String,
    },
}

impl Change {
    /// Short name: `added`, `removed`, `signature`, `body`, `formatting`, `renamed`, `moved`.
    pub fn name(&self) -> &'static str {
        match self {
            Change::Added => "added",
            Change::Removed => "removed",
            Change::Signature => "signature",
            Change::Body => "body",
            Change::Formatting => "formatting",
            Change::Renamed { .. } => "renamed",
            Change::Moved { .. } => "moved",
        }
    }
}

/// One symbol's change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolChange {
    /// Qualified name (in the new version; the old name for a removal).
    pub qualified: String,
    /// Kind.
    pub kind: SymbolKind,
    /// The change.
    pub change: Change,
    /// Line of the name (new version; old version for a removal).
    pub line: u32,
    /// Hash of the body without whitespace or the name, for matching renames and moves.
    pub shape: u64,
}

fn is_container(k: SymbolKind) -> bool {
    use SymbolKind::*;
    matches!(
        k,
        Class | Interface | Trait | Struct | Enum | Module | Namespace | Package
    )
}

fn hash(bytes: &[u8]) -> u64 {
    let h = blake3::hash(bytes);
    u64::from_le_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// The bytes of `s`'s definition, minus its children's ranges for containers.
fn own_bytes<'a>(src: &'a [u8], facts: &FactSegment, s: &Symbol) -> Vec<&'a [u8]> {
    let r = s.body_range;
    let (a, b) = (r.start as usize, (r.end as usize).min(src.len()));
    if a >= b {
        return Vec::new();
    }
    if !is_container(s.kind) {
        return vec![&src[a..b]];
    }
    let mut holes: Vec<Range> = facts
        .outline
        .iter()
        .filter(|c| c.parent == Some(s.id))
        .map(|c| c.body_range)
        .collect();
    holes.sort();
    let mut parts = Vec::new();
    let mut at = a;
    for h in holes {
        let (hs, he) = ((h.start as usize).max(at), (h.end as usize).min(b));
        if hs > at {
            parts.push(&src[at..hs]);
        }
        at = at.max(he);
    }
    if at < b {
        parts.push(&src[at..b]);
    }
    parts
}

struct Shape {
    raw: u64,
    compact: u64,
    nameless: u64,
}

fn shape(src: &[u8], facts: &FactSegment, s: &Symbol) -> Shape {
    let parts = own_bytes(src, facts, s);
    let raw: Vec<u8> = parts.concat();
    let compact: Vec<u8> = raw.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    let name = s.name.as_bytes();
    let nameless: Vec<u8> = if name.is_empty() {
        compact.clone()
    } else {
        let mut out = Vec::with_capacity(compact.len());
        let mut i = 0;
        while i < compact.len() {
            if compact[i..].starts_with(name) {
                i += name.len();
            } else {
                out.push(compact[i]);
                i += 1;
            }
        }
        out
    };
    Shape {
        raw: hash(&raw),
        compact: hash(&compact),
        nameless: hash(&nameless),
    }
}

fn normalised_signature(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Keys symbols by qualified name and position among symbols of that name.
fn keyed(facts: &FactSegment) -> HashMap<(String, usize), &Symbol> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut out = HashMap::new();
    for s in &facts.outline {
        let n = seen.entry(s.qualified_name.as_str()).or_insert(0);
        *n += 1;
        out.insert((s.qualified_name.clone(), *n), s);
    }
    out
}

/// The changes from `old` to `new` (either may be absent: an added or deleted file).
pub fn diff(old: Option<(&[u8], &FactSegment)>, new: Option<(&[u8], &FactSegment)>) -> Vec<SymbolChange> {
    let empty = FactSegment {
        version: cerag_facts::FACTS_VERSION,
        language: String::new(),
        tier: 0,
        extractor: String::new(),
        precision: cerag_facts::Precision::Syntax,
        outline: Vec::new(),
        occurrences: Vec::new(),
        imports: Vec::new(),
        scopes: Vec::new(),
        comments: Vec::new(),
        strings: Vec::new(),
        regions: Vec::new(),
        parse_status: Default::default(),
        line_table: vec![0],
        licence: None,
        sections: Vec::new(),
        links: Vec::new(),
        keys: Vec::new(),
        fingerprints: Vec::new(),
        chunks: Vec::new(),
    };
    let (osrc, ofacts) = old.unwrap_or((&[], &empty));
    let (nsrc, nfacts) = new.unwrap_or((&[], &empty));
    let (ok, nk) = (keyed(ofacts), keyed(nfacts));
    let mut out = Vec::new();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut keys: Vec<&(String, usize)> = nk.keys().collect();
    keys.sort();
    for key in keys {
        let n = nk[key];
        let ns = shape(nsrc, nfacts, n);
        let line = nfacts.line_of(n.name_range.start);
        match ok.get(key) {
            Some(o) => {
                let os = shape(osrc, ofacts, o);
                let change = if normalised_signature(&o.signature) != normalised_signature(&n.signature) {
                    Some(Change::Signature)
                } else if os.raw == ns.raw {
                    None
                } else if os.compact == ns.compact {
                    // A container whose members were added or removed has its blank lines between
                    // members shifted: that is the members' change, not a reformatting.
                    let members = |f: &FactSegment, s: &Symbol| {
                        f.outline.iter().filter(|c| c.parent == Some(s.id)).count()
                    };
                    if is_container(n.kind) && members(ofacts, o) != members(nfacts, n) {
                        None
                    } else {
                        Some(Change::Formatting)
                    }
                } else {
                    Some(Change::Body)
                };
                if let Some(change) = change {
                    out.push(SymbolChange {
                        qualified: n.qualified_name.clone(),
                        kind: n.kind,
                        change,
                        line,
                        shape: ns.nameless,
                    });
                }
            }
            None => added.push((n, ns.nameless, line)),
        }
    }
    let mut okeys: Vec<&(String, usize)> = ok.keys().filter(|k| !nk.contains_key(*k)).collect();
    okeys.sort();
    for key in okeys {
        let o = ok[key];
        removed.push((
            o,
            shape(osrc, ofacts, o).nameless,
            ofacts.line_of(o.name_range.start),
        ));
    }
    // Renames: an added and a removed symbol of the same kind and body.
    let mut used = vec![false; removed.len()];
    for (n, shape, line) in added {
        let hit = removed
            .iter()
            .enumerate()
            .find(|(i, (o, s, _))| !used[*i] && o.kind == n.kind && *s == shape);
        match hit {
            Some((i, (o, _, _))) => {
                used[i] = true;
                out.push(SymbolChange {
                    qualified: n.qualified_name.clone(),
                    kind: n.kind,
                    change: Change::Renamed {
                        from: o.qualified_name.clone(),
                    },
                    line,
                    shape,
                });
            }
            None => out.push(SymbolChange {
                qualified: n.qualified_name.clone(),
                kind: n.kind,
                change: Change::Added,
                line,
                shape,
            }),
        }
    }
    for (i, (o, shape, line)) in removed.into_iter().enumerate() {
        if !used[i] {
            out.push(SymbolChange {
                qualified: o.qualified_name.clone(),
                kind: o.kind,
                change: Change::Removed,
                line,
                shape,
            });
        }
    }
    out.sort_by(|a, b| a.line.cmp(&b.line).then(a.qualified.cmp(&b.qualified)));
    out
}

/// Within one commit: symbols removed from one file and added to another with the same kind and body
/// become moves. `files` is (path, changes) per file; changed in place.
pub fn moves(files: &mut [(String, Vec<SymbolChange>)]) {
    let mut removed: HashMap<(SymbolKind, u64), (usize, usize)> = HashMap::new();
    for (fi, (_, cs)) in files.iter().enumerate() {
        for (ci, c) in cs.iter().enumerate() {
            if c.change == Change::Removed {
                removed.entry((c.kind, c.shape)).or_insert((fi, ci));
            }
        }
    }
    let mut drop: Vec<(usize, usize)> = Vec::new();
    for fi in 0..files.len() {
        for ci in 0..files[fi].1.len() {
            let c = &files[fi].1[ci];
            if c.change != Change::Added {
                continue;
            }
            let key = (c.kind, c.shape);
            if let Some(&(rf, rc)) = removed.get(&key)
                && rf != fi
            {
                removed.remove(&key);
                let from = files[rf].0.clone();
                files[fi].1[ci].change = Change::Moved { from };
                drop.push((rf, rc));
            }
        }
    }
    drop.sort();
    drop.dedup();
    for (fi, ci) in drop.into_iter().rev() {
        files[fi].1.remove(ci);
    }
}
