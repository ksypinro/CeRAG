//! Per-file lexical documents and per-generation shards (RET-010, RET-011, RET-020).
//!
//! A [`LexDoc`] is computed once per blob, from text whose secret ranges are already masked, and stored by
//! content. A [`Shard`] merges the documents of up to [`SHARD_DOCS`] files of one generation: a document
//! table, trigram postings, BM25F term postings with per-field frequencies, field-length statistics, and
//! symbol entries with four finite-state transducers (name, qualified name, subtoken, abbreviation).
//! Postings are delta-encoded varints in one byte array, so memory stays near the encoded size.

use crate::tokenize::{abbreviation, code_tokens, subtokens, text_tokens};
use crate::trigram::{Trigram, trigrams};
use cerag_facts::{FactSegment, Role, SymbolKind, Visibility};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Bumped when a [`LexDoc`] changes for the same input.
pub const LEX_VERSION: u32 = 2;

/// Files per shard.
pub const SHARD_DOCS: usize = 8192;

/// Number of BM25F fields.
pub const NFIELDS: usize = 9;

/// BM25F fields (RET-011; `header`: RET-032, BP-28).
pub const FIELDS: [&str; NFIELDS] = [
    "def", "ref", "sig", "path", "doc", "comment", "string", "body", "header",
];
/// Field indexes.
pub const F_DEF: usize = 0;
/// Referenced names.
pub const F_REF: usize = 1;
/// Signatures.
pub const F_SIG: usize = 2;
/// Path components.
pub const F_PATH: usize = 3;
/// Documentation comments.
pub const F_DOC: usize = 4;
/// Other comments.
pub const F_COMMENT: usize = 5;
/// String literals.
pub const F_STRING: usize = 6;
/// All code tokens.
pub const F_BODY: usize = 7;
/// The situating headers of the file's chunks: namespace, enclosing signatures, imports (RET-032).
pub const F_HEADER: usize = 8;

/// Fields holding natural language, indexed stemmed.
pub const NL_FIELDS: [usize; 3] = [F_DOC, F_COMMENT, F_STRING];

/// Per-field term frequencies.
pub type Tf = [u16; NFIELDS];

/// A symbol as indexed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolEntry {
    /// Name.
    pub name: String,
    /// Qualified name.
    pub qualified: String,
    /// Kind.
    pub kind: SymbolKind,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// 1-based line of the name.
    pub line: u32,
    /// Byte range of the whole definition.
    pub start: u32,
    /// End of the definition.
    pub end: u32,
    /// 1-based last line of the definition.
    pub end_line: u32,
    /// Signature.
    pub signature: String,
    /// First line of the documentation.
    pub summary: Option<String>,
}

/// One file's lexical data, independent of its path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LexDoc {
    /// Folded trigrams, sorted.
    pub trigrams: Vec<Trigram>,
    /// Terms with per-field frequencies, sorted by term.
    pub terms: Vec<(String, Tf)>,
    /// Per-field lengths in tokens.
    pub lens: [u32; NFIELDS],
    /// Symbols.
    pub symbols: Vec<SymbolEntry>,
    /// Lines.
    pub lines: u32,
}

fn add(
    map: &mut BTreeMap<String, Tf>,
    lens: &mut [u32; NFIELDS],
    field: usize,
    tokens: impl IntoIterator<Item = String>,
) {
    for t in tokens {
        if t.is_empty() || t.len() > 64 {
            continue;
        }
        let e = map.entry(t).or_insert([0; NFIELDS]);
        e[field] = e[field].saturating_add(1);
        lens[field] += 1;
    }
}

fn slice(text: &str, r: cerag_facts::Range) -> &str {
    text.get(r.start as usize..r.end as usize).unwrap_or("")
}

/// Builds a lexical document from masked text and, when the file was parsed, its facts.
pub fn lex_doc(text: &str, facts: Option<&FactSegment>) -> LexDoc {
    lex_doc_with_header(text, facts, "")
}

/// [`lex_doc`] with the text of the file's chunk headers for the `header` field (RET-032): what
/// situates each chunk (namespace, enclosing signatures, imports), once per chunk.
pub fn lex_doc_with_header(text: &str, facts: Option<&FactSegment>, header: &str) -> LexDoc {
    let mut map = BTreeMap::new();
    let mut lens = [0u32; NFIELDS];
    // Code body: comments and strings are blanked so they count only in their own fields (RET-011).
    match facts {
        Some(f) if !f.comments.is_empty() || !f.strings.is_empty() => {
            let mut body = text.as_bytes().to_vec();
            for r in f.comments.iter().chain(&f.strings) {
                for b in body.iter_mut().take(r.end as usize).skip(r.start as usize) {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
            }
            add(
                &mut map,
                &mut lens,
                F_BODY,
                code_tokens(&String::from_utf8_lossy(&body)),
            );
        }
        _ => add(&mut map, &mut lens, F_BODY, code_tokens(text)),
    }
    let mut symbols = Vec::new();
    if let Some(f) = facts {
        for s in &f.outline {
            add(&mut map, &mut lens, F_DEF, code_tokens(&s.name));
            add(&mut map, &mut lens, F_SIG, code_tokens(&s.signature));
            if let Some(d) = &s.doc {
                add(&mut map, &mut lens, F_DOC, text_tokens(d));
            }
            symbols.push(SymbolEntry {
                name: s.name.clone(),
                qualified: s.qualified_name.clone(),
                kind: s.kind,
                visibility: s.visibility,
                line: f.line_of(s.name_range.start),
                start: s.body_range.start,
                end: s.body_range.end,
                end_line: f.line_of(s.body_range.end.saturating_sub(1).max(s.body_range.start)),
                signature: s.signature.clone(),
                summary: s
                    .doc
                    .as_ref()
                    .and_then(|d| d.lines().next())
                    .map(|l| l.chars().take(160).collect()),
            });
        }
        for o in f.occurrences.iter().filter(|o| o.role != Some(Role::Def)) {
            add(&mut map, &mut lens, F_REF, code_tokens(&o.name));
        }
        for r in &f.comments {
            add(&mut map, &mut lens, F_COMMENT, text_tokens(slice(text, *r)));
        }
        for r in &f.strings {
            add(&mut map, &mut lens, F_STRING, text_tokens(slice(text, *r)));
        }
    }
    if !header.is_empty() {
        add(&mut map, &mut lens, F_HEADER, code_tokens(header));
    }
    LexDoc {
        trigrams: trigrams(text.as_bytes()),
        terms: map.into_iter().collect(),
        lens,
        symbols,
        lines: text.lines().count() as u32,
    }
}

/// A file in a shard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMeta {
    /// Repository path.
    pub path: String,
    /// Blob ID.
    pub blob: String,
    /// Class bits (`cerag_classify::class`).
    pub classes: u32,
    /// Language, if detected.
    pub language: Option<String>,
    /// Tier (1, 2 or 3).
    pub tier: u8,
    /// Lines.
    pub lines: u32,
}

// --- varints ------------------------------------------------------------------------------------

fn put_varint(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(data: &[u8], pos: &mut usize) -> u32 {
    let mut v = 0u32;
    let mut shift = 0;
    while let Some(&b) = data.get(*pos) {
        *pos += 1;
        v |= u32::from(b & 0x7f) << shift;
        if b < 0x80 {
            break;
        }
        shift += 7;
    }
    v
}

/// Compact postings: keys sorted, each with an offset into one delta-varint byte array.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Postings<K> {
    keys: Vec<K>,
    offsets: Vec<u32>,
    data: Vec<u8>,
}

impl<K: Ord> Postings<K> {
    fn range(&self, i: usize) -> (usize, usize) {
        let s = self.offsets[i] as usize;
        let e = self
            .offsets
            .get(i + 1)
            .map(|&x| x as usize)
            .unwrap_or(self.data.len());
        (s, e)
    }
}

/// A shard: the index over a set of files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shard {
    /// Index version.
    pub version: u32,
    /// Files, sorted by path.
    pub docs: Vec<DocMeta>,
    trigrams: Postings<Trigram>,
    terms: Postings<String>,
    /// Document frequency per term.
    df: Vec<u32>,
    /// Per-document field lengths.
    lens: Vec<[u32; NFIELDS]>,
    /// Sum of field lengths, for averages.
    len_sum: [u64; NFIELDS],
    /// Symbols, as (document, entry).
    pub symbols: Vec<(u32, SymbolEntry)>,
    sym_lists: Vec<Vec<u32>>,
    fst_name: Vec<u8>,
    fst_qualified: Vec<u8>,
    fst_subtoken: Vec<u8>,
    fst_abbrev: Vec<u8>,
}

/// Builds shards.
#[derive(Debug, Default)]
pub struct ShardBuilder {
    docs: Vec<(DocMeta, LexDoc)>,
}

fn fst_map(entries: BTreeMap<String, Vec<u32>>, lists: &mut Vec<Vec<u32>>) -> Vec<u8> {
    let mut b = fst::MapBuilder::memory();
    for (k, mut v) in entries {
        v.sort_unstable();
        v.dedup();
        b.insert(k.as_bytes(), lists.len() as u64).expect("sorted keys");
        lists.push(v);
    }
    b.into_inner().expect("in memory")
}

impl ShardBuilder {
    /// Adds a file.
    pub fn add(&mut self, meta: DocMeta, doc: LexDoc) {
        self.docs.push((meta, doc));
    }

    /// Number of files added.
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    /// Whether no file was added.
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// Builds the shard. Deterministic: files are ordered by path.
    pub fn build(mut self) -> Shard {
        self.docs.sort_by(|a, b| a.0.path.cmp(&b.0.path));
        let mut tri: BTreeMap<Trigram, Vec<u32>> = BTreeMap::new();
        let mut terms: BTreeMap<String, Vec<(u32, Tf)>> = BTreeMap::new();
        let mut lens = Vec::with_capacity(self.docs.len());
        let mut len_sum = [0u64; NFIELDS];
        let mut symbols = Vec::new();
        let mut docs = Vec::with_capacity(self.docs.len());
        for (i, (meta, doc)) in self.docs.into_iter().enumerate() {
            let i = i as u32;
            let mut path_tri = trigrams(meta.path.as_bytes());
            path_tri.retain(|t| doc.trigrams.binary_search(t).is_err());
            for t in doc.trigrams.iter().chain(path_tri.iter()) {
                tri.entry(*t).or_default().push(i);
            }
            let mut l = doc.lens;
            let mut doc_terms: BTreeMap<String, Tf> = doc.terms.into_iter().collect();
            for t in meta
                .path
                .split(['/', '.', '-', '_'])
                .flat_map(|p| code_tokens(p).into_iter().chain(subtokens(p)))
            {
                let e = doc_terms.entry(t).or_insert([0; NFIELDS]);
                e[F_PATH] = e[F_PATH].saturating_add(1);
                l[F_PATH] += 1;
            }
            for (t, tf) in doc_terms {
                terms.entry(t).or_default().push((i, tf));
            }
            for (f, v) in l.iter().enumerate() {
                len_sum[f] += u64::from(*v);
            }
            lens.push(l);
            symbols.extend(doc.symbols.into_iter().map(|s| (i, s)));
            docs.push(meta);
        }
        let mut tp = Postings::default();
        for (k, list) in tri {
            tp.keys.push(k);
            tp.offsets.push(tp.data.len() as u32);
            let mut prev = 0;
            for d in list {
                put_varint(&mut tp.data, d - prev);
                prev = d;
            }
        }
        let mut xp = Postings::default();
        let mut df = Vec::new();
        for (k, list) in terms {
            xp.keys.push(k);
            xp.offsets.push(xp.data.len() as u32);
            df.push(list.len() as u32);
            let mut prev = 0;
            for (d, tf) in list {
                put_varint(&mut xp.data, d - prev);
                prev = d;
                // A bitmask of non-zero fields, then those frequencies.
                let mask: u32 = tf
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| **v > 0)
                    .map(|(i, _)| 1 << i)
                    .sum();
                put_varint(&mut xp.data, mask);
                for v in tf.iter().filter(|v| **v > 0) {
                    put_varint(&mut xp.data, u32::from(*v));
                }
            }
        }
        let mut names: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut qualified: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut subs: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut abbrevs: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for (i, (_, s)) in symbols.iter().enumerate() {
            let i = i as u32;
            names.entry(s.name.to_lowercase()).or_default().push(i);
            qualified.entry(s.qualified.to_lowercase()).or_default().push(i);
            for t in subtokens(&s.name) {
                subs.entry(t).or_default().push(i);
            }
            let a = abbreviation(&s.name);
            if a.len() >= 2 {
                abbrevs.entry(a).or_default().push(i);
            }
        }
        let mut sym_lists = Vec::new();
        let fst_name = fst_map(names, &mut sym_lists);
        let fst_qualified = fst_map(qualified, &mut sym_lists);
        let fst_subtoken = fst_map(subs, &mut sym_lists);
        let fst_abbrev = fst_map(abbrevs, &mut sym_lists);
        Shard {
            version: LEX_VERSION,
            docs,
            trigrams: tp,
            terms: xp,
            df,
            lens,
            len_sum,
            symbols,
            sym_lists,
            fst_name,
            fst_qualified,
            fst_subtoken,
            fst_abbrev,
        }
    }
}

/// Which symbol index a lookup uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolIndex {
    /// Lower-cased names.
    Name,
    /// Lower-cased qualified names.
    Qualified,
    /// Subtokens of names.
    Subtoken,
    /// Camel-case abbreviations.
    Abbreviation,
}

impl Shard {
    /// Documents containing a trigram, ascending.
    pub fn trigram_docs(&self, t: Trigram) -> Vec<u32> {
        let Ok(i) = self.trigrams.keys.binary_search(&t) else {
            return Vec::new();
        };
        let (mut p, e) = self.trigrams.range(i);
        let mut out = Vec::new();
        let mut d = 0;
        while p < e {
            d += get_varint(&self.trigrams.data, &mut p);
            out.push(d);
        }
        out
    }

    /// Documents that can satisfy a trigram query, ascending.
    pub fn candidates(&self, q: &crate::trigram::Query) -> Vec<u32> {
        use crate::trigram::Query;
        match q {
            Query::All => (0..self.docs.len() as u32).collect(),
            Query::Tri(t) => self.trigram_docs(*t),
            Query::And(v) => {
                // Most selective first.
                let mut lists: Vec<Vec<u32>> = v.iter().map(|q| self.candidates(q)).collect();
                lists.sort_by_key(Vec::len);
                let mut it = lists.into_iter();
                let mut acc = it.next().unwrap_or_default();
                for l in it {
                    if acc.is_empty() {
                        break;
                    }
                    acc.retain(|d| l.binary_search(d).is_ok());
                }
                acc
            }
            Query::Or(v) => {
                let mut acc: Vec<u32> = v.iter().flat_map(|q| self.candidates(q)).collect();
                acc.sort_unstable();
                acc.dedup();
                acc
            }
        }
    }

    /// Postings of a term: (document, per-field frequencies).
    pub fn term_postings(&self, term: &str) -> Vec<(u32, Tf)> {
        let Ok(i) = self.terms.keys.binary_search_by(|k| k.as_str().cmp(term)) else {
            return Vec::new();
        };
        let (mut p, e) = self.terms.range(i);
        let mut out = Vec::new();
        let mut d = 0;
        while p < e {
            d += get_varint(&self.terms.data, &mut p);
            let mask = get_varint(&self.terms.data, &mut p);
            let mut tf = [0u16; NFIELDS];
            for (f, slot) in tf.iter_mut().enumerate() {
                if mask & (1 << f) != 0 {
                    *slot = get_varint(&self.terms.data, &mut p) as u16;
                }
            }
            out.push((d, tf));
        }
        out
    }

    /// Document frequency of a term.
    pub fn df(&self, term: &str) -> u32 {
        self.terms
            .keys
            .binary_search_by(|k| k.as_str().cmp(term))
            .map(|i| self.df[i])
            .unwrap_or(0)
    }

    /// Per-field lengths of a document.
    pub fn lens(&self, doc: u32) -> &[u32; NFIELDS] {
        &self.lens[doc as usize]
    }

    /// Average field lengths.
    pub fn avg_lens(&self) -> [f64; NFIELDS] {
        let n = self.docs.len().max(1) as f64;
        let mut a = [0.0; NFIELDS];
        for (i, v) in self.len_sum.iter().enumerate() {
            a[i] = (*v as f64 / n).max(1.0);
        }
        a
    }

    /// Symbol indexes (into [`Shard::symbols`]) matching an automaton over one symbol index.
    pub fn symbol_search<A: fst::Automaton>(&self, which: SymbolIndex, aut: A, limit: usize) -> Vec<u32> {
        use fst::{IntoStreamer, Streamer};
        let bytes = match which {
            SymbolIndex::Name => &self.fst_name,
            SymbolIndex::Qualified => &self.fst_qualified,
            SymbolIndex::Subtoken => &self.fst_subtoken,
            SymbolIndex::Abbreviation => &self.fst_abbrev,
        };
        let Ok(map) = fst::Map::new(bytes.as_slice()) else {
            return Vec::new();
        };
        let mut stream = map.search(aut).into_stream();
        let mut out = Vec::new();
        while let Some((_, v)) = stream.next() {
            out.extend_from_slice(&self.sym_lists[v as usize]);
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Index sizes in bytes: (trigram postings, term postings, symbol automata).
    pub fn sizes(&self) -> (usize, usize, usize) {
        (
            self.trigrams.data.len() + self.trigrams.keys.len() * 8,
            self.terms.data.len() + self.terms.keys.iter().map(|k| k.len() + 8).sum::<usize>(),
            self.fst_name.len() + self.fst_qualified.len() + self.fst_subtoken.len() + self.fst_abbrev.len(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_round_trip() {
        let mut v = Vec::new();
        for x in [0u32, 1, 127, 128, 300, u32::MAX] {
            put_varint(&mut v, x);
        }
        let mut p = 0;
        for x in [0u32, 1, 127, 128, 300, u32::MAX] {
            assert_eq!(get_varint(&v, &mut p), x);
        }
    }

    #[test]
    fn shard_postings() {
        let mut b = ShardBuilder::default();
        for (p, t) in [
            ("b.rs", "fn alpha() {}"),
            ("a.rs", "fn beta() { alpha() }"),
            ("c.md", "nothing here"),
        ] {
            b.add(
                DocMeta {
                    path: p.into(),
                    blob: p.into(),
                    classes: 0,
                    language: None,
                    tier: 3,
                    lines: 1,
                },
                lex_doc(t, None),
            );
        }
        let s = b.build();
        assert_eq!(
            s.docs.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(),
            ["a.rs", "b.rs", "c.md"]
        );
        assert_eq!(s.candidates(&crate::trigram::literal_query(b"alpha")), [0, 1]);
        assert_eq!(
            s.term_postings("alpha").iter().map(|x| x.0).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(s.df("beta"), 1);
        assert_eq!(
            s.candidates(&crate::trigram::literal_query(b"c.md")),
            [2],
            "paths are indexed too"
        );
    }
}
