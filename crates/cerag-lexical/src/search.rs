//! Lexical and symbol search over shards (RET-010 to RET-015, RET-020 to RET-022, SEC-050).
//!
//! The index narrows candidates; the real expression runs only on candidates, over text whose secrets are
//! masked, on the `regex` crate's linear-time engine with a size limit, a deadline and result caps.
//! Results are post-processed: overlapping ranges merged, each hit expanded to its smallest enclosing
//! symbol within a size limit, and identical blobs collapsed. Ties are broken by path and line.

use crate::index::{
    DocMeta, F_BODY, F_DEF, F_PATH, F_REF, F_SIG, NL_FIELDS, Shard, SymbolEntry, SymbolIndex,
};
use crate::tokenize::{code_tokens, is_keyword, stem};
use crate::trigram;
use cerag_facts::{SymbolKind, Visibility};
use fst::automaton::{Automaton, Levenshtein, Str};
use globset::GlobSet;
use regex::RegexBuilder;
use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// Class bits used in ranking and filters (mirrors `cerag_classify::class`).
pub mod class {
    /// Generated.
    pub const GENERATED: u32 = 1 << 1;
    /// Vendored.
    pub const VENDORED: u32 = 1 << 2;
    /// Test.
    pub const TEST: u32 = 1 << 4;
    /// Documentation.
    pub const DOCS: u32 = 1 << 6;
    /// Minified.
    pub const MINIFIED: u32 = 1 << 9;
}

/// What to search for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// A literal string.
    Literal {
        /// Ignore ASCII and Unicode case.
        case_insensitive: bool,
        /// Match whole words only.
        whole_word: bool,
    },
    /// A regular expression (the `regex` crate's syntax).
    Regex {
        /// Ignore case.
        case_insensitive: bool,
    },
    /// Ranked BM25F over the code-aware fields.
    Ranked,
    /// Symbols by name.
    Symbol,
}

/// Filters.
#[derive(Debug, Clone, Default)]
pub struct Filters {
    /// Only paths matching these globs.
    pub paths: Option<GlobSet>,
    /// Only these languages.
    pub languages: Vec<String>,
    /// Drop files with any of these class bits.
    pub exclude_classes: u32,
    /// Keep only files with all of these class bits.
    pub require_classes: u32,
    /// Only these symbol kinds (symbol search).
    pub kinds: Vec<SymbolKind>,
    /// Paths the caller is working on; nearby files rank higher (RET-013).
    pub focus: Vec<String>,
    /// Documents hidden by an overlay, as `path\0blob` (BP-10): base versions of changed files.
    pub hidden: std::collections::HashSet<String>,
}

/// Limits (SEC-050).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Results returned.
    pub max_results: usize,
    /// Matches kept per file.
    pub max_matches_per_file: usize,
    /// Wall-clock budget.
    pub timeout: Duration,
    /// Compiled regex size limit in bytes.
    pub regex_size: usize,
    /// Expansion to an enclosing symbol is skipped above this many lines.
    pub max_expand_lines: u32,
    /// Literal and regex search stop verifying after this many files with matches; the result is then
    /// marked truncated.
    pub max_matched_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_results: 50,
            max_matches_per_file: 20,
            timeout: Duration::from_secs(2),
            regex_size: 1 << 20,
            max_expand_lines: 60,
            max_matched_files: 200,
        }
    }
}

/// Where search reads file text and symbols from. Text must have secrets masked.
pub trait TextSource: Sync {
    /// Masked text of a file.
    fn text(&self, doc: &DocMeta) -> Option<String>;
}

/// One result.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// Path.
    pub path: String,
    /// Blob.
    pub blob: String,
    /// Language.
    pub language: Option<String>,
    /// Tier.
    pub tier: u8,
    /// Class bits.
    pub classes: u32,
    /// Lines to show, 1-based, inclusive.
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// Lines that matched.
    pub match_lines: Vec<u32>,
    /// Score.
    pub score: f64,
    /// Why it ranks here.
    pub reason: String,
    /// The enclosing or matched symbol.
    pub symbol: Option<SymbolEntry>,
    /// Other paths with the same blob.
    pub also_in: Vec<String>,
}

/// A search outcome.
#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    /// Hits, best first.
    pub hits: Vec<Hit>,
    /// More results existed than returned.
    pub truncated: bool,
    /// Files the index proposed.
    pub candidates: usize,
    /// Files actually containing a match.
    pub matched_files: usize,
    /// The deadline cut the search short.
    pub timed_out: bool,
}

/// Search errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    /// The pattern is invalid or too large.
    Pattern(String),
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchError::Pattern(e) => write!(f, "invalid pattern: {e}"),
        }
    }
}

impl std::error::Error for SearchError {}

fn passes(d: &DocMeta, f: &Filters) -> bool {
    if !f.hidden.is_empty() && f.hidden.contains(&format!("{}\0{}", d.path, d.blob)) {
        return false;
    }
    if f.paths.as_ref().is_some_and(|g| !g.is_match(&d.path)) {
        return false;
    }
    if !f.languages.is_empty() && !d.language.as_ref().is_some_and(|l| f.languages.contains(l)) {
        return false;
    }
    d.classes & f.exclude_classes == 0 && d.classes & f.require_classes == f.require_classes
}

/// Class penalties (RET-013): test, generated, vendored and documentation rank below source.
pub fn class_factor(classes: u32) -> f64 {
    let mut f = 1.0;
    if classes & class::TEST != 0 {
        f *= 0.8;
    }
    if classes & (class::GENERATED | class::MINIFIED) != 0 {
        f *= 0.5;
    }
    if classes & class::VENDORED != 0 {
        f *= 0.4;
    }
    if classes & class::DOCS != 0 {
        f *= 0.9;
    }
    f
}

fn focus_factor(path: &str, focus: &[String]) -> f64 {
    let best = focus
        .iter()
        .map(|f| {
            path.split('/')
                .zip(f.split('/'))
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(0);
    1.0 + (best as f64 * 0.1).min(0.5)
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    v
}

fn line_of(starts: &[usize], offset: usize) -> u32 {
    starts.partition_point(|&s| s <= offset) as u32
}

/// The symbols of one document (symbols are stored in document order).
fn doc_symbols(symbols: &[(u32, SymbolEntry)], doc: u32) -> &[(u32, SymbolEntry)] {
    let lo = symbols.partition_point(|(d, _)| *d < doc);
    let hi = symbols.partition_point(|(d, _)| *d <= doc);
    &symbols[lo..hi]
}

/// The innermost symbol of `doc` containing `line`, if it is small enough to show whole.
fn enclosing(symbols: &[(u32, SymbolEntry)], doc: u32, line: u32, max_lines: u32) -> Option<&SymbolEntry> {
    doc_symbols(symbols, doc)
        .iter()
        .map(|(_, s)| s)
        .filter(|s| s.line <= line && line <= s.end_line && s.end_line - s.line < max_lines)
        .min_by_key(|s| s.end_line - s.line)
}

/// Runs `f` on every shard in parallel and returns the results in shard order.
/// Runs `f` on every shard, in parallel on at most as many threads as the machine has, and returns
/// the results in shard order.
fn par_shards<S: Borrow<Shard> + Sync, T: Send>(shards: &[S], f: impl Fn(&Shard) -> T + Sync) -> Vec<T> {
    if shards.len() <= 1 {
        return shards.iter().map(|s| f(s.borrow())).collect();
    }
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(shards.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<(usize, T)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(sh) = shards.get(i) else { break };
                        mine.push((i, f(sh.borrow())));
                    }
                    mine
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("shard search panicked"))
            .collect()
    });
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, t)| t).collect()
}

struct ShardOut {
    hits: Vec<Hit>,
    candidates: usize,
    matched: usize,
    truncated: bool,
    timed_out: bool,
}

/// Literal or regular-expression search. Shards are searched in parallel; each verifies at most its
/// share of [`Limits::max_matched_files`], so results do not depend on thread timing.
pub fn grep(
    shards: &[Shard],
    src: &dyn TextSource,
    pattern: &str,
    mode: &Mode,
    filters: &Filters,
    limits: &Limits,
) -> Result<SearchResult, SearchError> {
    let start = Instant::now();
    let (expr, ci) = match mode {
        Mode::Literal {
            case_insensitive,
            whole_word,
        } => {
            let e = regex::escape(pattern);
            (
                if *whole_word { format!(r"\b{e}\b") } else { e },
                *case_insensitive,
            )
        }
        Mode::Regex { case_insensitive } => (pattern.to_string(), *case_insensitive),
        _ => return Err(SearchError::Pattern("not a literal or regex mode".into())),
    };
    let re = RegexBuilder::new(&expr)
        .case_insensitive(ci)
        .size_limit(limits.regex_size)
        .dfa_size_limit(limits.regex_size)
        .build()
        .map_err(|e| SearchError::Pattern(e.to_string()))?;
    let query = match mode {
        Mode::Literal { .. } => trigram::literal_query(pattern.as_bytes()),
        _ => trigram::plan_pattern(&expr, ci).map_err(SearchError::Pattern)?,
    };
    let per_shard = limits
        .max_matched_files
        .div_ceil(shards.len().max(1))
        .max(limits.max_results);
    let outs = par_shards(shards, |shard| {
        grep_shard(shard, src, &re, &query, filters, limits, per_shard, start)
    });
    let mut out = SearchResult::default();
    let mut hits = Vec::new();
    for o in outs {
        out.candidates += o.candidates;
        out.matched_files += o.matched;
        out.truncated |= o.truncated;
        out.timed_out |= o.timed_out;
        hits.extend(o.hits);
    }
    finish(&mut out, collapse(hits), limits);
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn grep_shard(
    shard: &Shard,
    src: &dyn TextSource,
    re: &regex::Regex,
    query: &trigram::Query,
    filters: &Filters,
    limits: &Limits,
    cap: usize,
    start: Instant,
) -> ShardOut {
    let mut o = ShardOut {
        hits: Vec::new(),
        candidates: 0,
        matched: 0,
        truncated: false,
        timed_out: false,
    };
    let mut seen_blobs: HashMap<&str, ()> = HashMap::new();
    for d in shard.candidates(query) {
        let meta = &shard.docs[d as usize];
        if !passes(meta, filters) {
            continue;
        }
        o.candidates += 1;
        if start.elapsed() > limits.timeout {
            o.timed_out = true;
            break;
        }
        if o.matched >= cap {
            o.truncated = true;
            break;
        }
        if seen_blobs.insert(meta.blob.as_str(), ()).is_some() {
            // Identical content seen in this shard: the collapse step records the path.
            o.hits.push(Hit {
                path: meta.path.clone(),
                blob: meta.blob.clone(),
                ..placeholder()
            });
            continue;
        }
        let path_match = re.is_match(&meta.path);
        let Some(text) = src.text(meta) else { continue };
        let starts = line_starts(&text);
        let mut lines: Vec<u32> = Vec::new();
        for m in re.find_iter(&text).take(limits.max_matches_per_file) {
            let l = line_of(&starts, m.start());
            if lines.last() != Some(&l) {
                lines.push(l);
            }
        }
        if lines.is_empty() && !path_match {
            continue;
        }
        o.matched += 1;
        // One hit per enclosing unit: expand, then merge overlapping ranges (RET-014).
        let mut ranges: Vec<(u32, u32, Vec<u32>, Option<SymbolEntry>)> = Vec::new();
        for &l in &lines {
            let (s, e, sym) = match enclosing(&shard.symbols, d, l, limits.max_expand_lines) {
                Some(sym) => (sym.line.min(l), sym.end_line.max(l), Some(sym.clone())),
                None => (l.saturating_sub(2).max(1), l + 2, None),
            };
            match ranges.last_mut() {
                Some(r) if s <= r.1 + 1 => {
                    r.1 = r.1.max(e);
                    r.2.push(l);
                }
                _ => ranges.push((s, e, vec![l], sym)),
            }
        }
        if ranges.is_empty() {
            ranges.push((0, 0, Vec::new(), None)); // path-only match
        }
        let defs: Vec<u32> = doc_symbols(&shard.symbols, d)
            .iter()
            .map(|(_, s)| s.line)
            .collect();
        for (s, e, ls, sym) in ranges {
            let on_def = ls.iter().any(|l| defs.contains(l));
            let score = class_factor(meta.classes)
                * focus_factor(&meta.path, &filters.focus)
                * (1.0 + 0.05 * ls.len().min(10) as f64)
                * if on_def { 1.5 } else { 1.0 }
                * if path_match { 1.2 } else { 1.0 };
            let mut why = vec![format!("{} matching line(s)", ls.len())];
            if on_def {
                why.push("on a definition".into());
            }
            if path_match {
                why.push("path matches".into());
            }
            if class_factor(meta.classes) < 1.0 {
                why.push("class penalty".into());
            }
            o.hits.push(Hit {
                path: meta.path.clone(),
                blob: meta.blob.clone(),
                language: meta.language.clone(),
                tier: meta.tier,
                classes: meta.classes,
                start_line: s,
                end_line: e,
                match_lines: ls,
                score,
                reason: why.join(", "),
                symbol: sym,
                also_in: Vec::new(),
            });
        }
    }
    o
}

/// A hit standing for "same blob at another path"; dropped by [`collapse`].
fn placeholder() -> Hit {
    Hit {
        path: String::new(),
        blob: String::new(),
        language: None,
        tier: 0,
        classes: 0,
        start_line: u32::MAX,
        end_line: 0,
        match_lines: Vec::new(),
        score: f64::NEG_INFINITY,
        reason: String::new(),
        symbol: None,
        also_in: Vec::new(),
    }
}

/// Collapses identical blobs (RET-014): the first path of each blob, by path, keeps its hits; other
/// paths are listed in `also_in` of that path's first hit.
fn collapse(mut hits: Vec<Hit>) -> Vec<Hit> {
    hits.sort_by(|a, b| a.path.cmp(&b.path).then(a.start_line.cmp(&b.start_line)));
    let mut owner: HashMap<String, String> = HashMap::new();
    let mut extra: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut kept = Vec::with_capacity(hits.len());
    for h in hits {
        match owner.get(&h.blob) {
            Some(first) if *first != h.path => {
                let v = extra.entry(first.clone()).or_default();
                if !v.contains(&h.path) {
                    v.push(h.path);
                }
            }
            Some(_) => {
                if h.start_line != u32::MAX {
                    kept.push(h);
                }
            }
            None => {
                owner.insert(h.blob.clone(), h.path.clone());
                if h.start_line != u32::MAX {
                    kept.push(h);
                }
            }
        }
    }
    let mut done = std::collections::HashSet::new();
    for h in kept.iter_mut() {
        if done.insert(h.path.clone())
            && let Some(v) = extra.remove(&h.path)
        {
            h.also_in = v;
        }
    }
    kept
}

fn finish(out: &mut SearchResult, mut hits: Vec<Hit>, limits: &Limits) {
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then(a.start_line.cmp(&b.start_line))
    });
    out.truncated |= hits.len() > limits.max_results;
    hits.truncate(limits.max_results);
    out.hits = hits;
}

/// Field weights for BM25F (RET-011): def, ref, sig, path, doc, comment, string, body, header.
pub const WEIGHTS: [f64; crate::index::NFIELDS] = [5.0, 1.5, 3.0, 3.0, 1.5, 0.8, 0.6, 1.0, 1.0];
const K1: f64 = 1.2;
const B: f64 = 0.75;

/// Ranked search: BM25F over the code-aware fields, with ranking signals (RET-011, RET-013). Scores are
/// accumulated densely per shard, in parallel; hits are built only for each shard's best documents.
pub fn ranked<S: Borrow<Shard> + Sync>(
    shards: &[S],
    query: &str,
    filters: &Filters,
    limits: &Limits,
) -> SearchResult {
    ranked_weighted(shards, query, filters, limits, &WEIGHTS)
}

/// [`ranked`] with other field weights (ablations).
pub fn ranked_weighted<S: Borrow<Shard> + Sync>(
    shards: &[S],
    query: &str,
    filters: &Filters,
    limits: &Limits,
    weights: &[f64; crate::index::NFIELDS],
) -> SearchResult {
    let mut tokens = code_tokens(query);
    tokens.sort();
    tokens.dedup();
    // Exact-identifier matches count only for identifiers with several subtokens (`handle_request`).
    let whole: Vec<String> = crate::tokenize::identifiers(query)
        .filter(|(_, s)| crate::tokenize::subtokens(s).len() > 1)
        .map(|(_, s)| s.to_lowercase())
        .collect();
    let n_total: usize = shards.iter().map(|s| s.borrow().docs.len()).sum();
    // (term, natural-language lookup, keyword factor, idf), computed once.
    let mut lookups: Vec<(String, bool, bool, f64, f64)> = Vec::new();
    for t in &tokens {
        let kw = if is_keyword(t) { 0.3 } else { 1.0 };
        let st = stem(t);
        let pairs: Vec<(String, bool)> = if st == *t {
            vec![(t.clone(), true)]
        } else {
            vec![(t.clone(), false), (st.clone(), true)]
        };
        for (term, nl) in pairs {
            let df: u32 = shards.iter().map(|s| s.borrow().df(&term)).sum();
            if df == 0 {
                continue;
            }
            let idf = (1.0 + (n_total as f64 - df as f64 + 0.5) / (df as f64 + 0.5)).ln();
            let both = st == *t;
            let exact = whole.contains(&term);
            lookups.push((term, nl, both, kw * idf, if exact { 1.0 } else { 0.0 }));
        }
    }
    let keep = limits.max_results * 3;
    let outs = par_shards(shards, |shard| {
        let n = shard.docs.len();
        let avg = shard.avg_lens();
        let mut score = vec![0.0f64; n];
        let mut flags = vec![0u8; n]; // 1 def, 2 path, 4 exact
        for (term, nl, both, w_idf, exact) in &lookups {
            for (d, tf) in shard.term_postings(term) {
                let lens = shard.lens(d);
                let mut w = 0.0;
                for (f, v) in tf.iter().enumerate() {
                    let is_nl = NL_FIELDS.contains(&f);
                    if *v == 0 || (*nl && !is_nl && !both) || (!*nl && is_nl) {
                        continue;
                    }
                    w += weights[f] * f64::from(*v) / (1.0 - B + B * f64::from(lens[f]) / avg[f]);
                }
                if w == 0.0 {
                    continue;
                }
                let d = d as usize;
                score[d] += w_idf * w * (K1 + 1.0) / (w + K1);
                if tf[F_DEF] > 0 {
                    flags[d] |= 1;
                }
                if tf[F_PATH] > 0 {
                    flags[d] |= 2;
                }
                if *exact > 0.0 && (tf[F_BODY] > 0 || tf[F_DEF] > 0 || tf[F_REF] > 0 || tf[F_SIG] > 0) {
                    flags[d] |= 4;
                }
            }
        }
        let mut cands: Vec<(f64, u32)> = Vec::new();
        let mut considered = 0;
        for (d, s) in score.iter().enumerate() {
            if *s == 0.0 {
                continue;
            }
            let meta = &shard.docs[d];
            if !passes(meta, filters) {
                continue;
            }
            considered += 1;
            let f = flags[d];
            let total = s
                * class_factor(meta.classes)
                * focus_factor(&meta.path, &filters.focus)
                * if f & 1 != 0 { 1.5 } else { 1.0 }
                * if f & 2 != 0 { 1.2 } else { 1.0 }
                * if f & 4 != 0 { 1.2 } else { 1.0 };
            cands.push((total, d as u32));
        }
        cands.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| shard.docs[a.1 as usize].path.cmp(&shard.docs[b.1 as usize].path))
        });
        cands.truncate(keep);
        let hits: Vec<Hit> = cands
            .into_iter()
            .map(|(total, d)| {
                let meta = &shard.docs[d as usize];
                let f = flags[d as usize];
                let mut why = vec![format!("bm25f {:.2}", score[d as usize])];
                for (bit, label) in [
                    (1, "defines a match"),
                    (2, "path matches"),
                    (4, "exact identifier"),
                ] {
                    if f & bit != 0 {
                        why.push(label.into());
                    }
                }
                // Show the best definition that mentions a query token, else the top of the file.
                let sym = doc_symbols(&shard.symbols, d)
                    .iter()
                    .filter(|(_, s)| tokens.iter().any(|t| s.name.to_lowercase().contains(t.as_str())))
                    .map(|(_, s)| s)
                    .min_by_key(|s| (s.end_line - s.line > limits.max_expand_lines, s.line))
                    .cloned();
                let (sl, el) = match &sym {
                    Some(s) if s.end_line - s.line < limits.max_expand_lines => (s.line, s.end_line),
                    Some(s) => (s.line, s.line + 5),
                    None => (1, 6.min(meta.lines.max(1))),
                };
                Hit {
                    path: meta.path.clone(),
                    blob: meta.blob.clone(),
                    language: meta.language.clone(),
                    tier: meta.tier,
                    classes: meta.classes,
                    start_line: sl,
                    end_line: el,
                    match_lines: Vec::new(),
                    score: total,
                    reason: why.join(", "),
                    symbol: sym,
                    also_in: Vec::new(),
                }
            })
            .collect();
        (hits, considered)
    });
    let mut out = SearchResult::default();
    let mut hits = Vec::new();
    for (h, c) in outs {
        out.candidates += c;
        hits.extend(h);
    }
    // Collapse identical blobs: the best-scoring path keeps the hit.
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut kept: Vec<Hit> = Vec::new();
    for h in hits {
        match seen.get(&h.blob) {
            Some(&i) => kept[i].also_in.push(h.path),
            None => {
                seen.insert(h.blob.clone(), kept.len());
                kept.push(h);
            }
        }
    }
    finish(&mut out, kept, limits);
    out
}

/// How a symbol matched; better tiers rank first (RET-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchTier {
    /// Exact name or qualified name.
    Exact,
    /// Name prefix.
    Prefix,
    /// A subtoken of the name.
    Subtoken,
    /// Camel-case abbreviation.
    Abbreviation,
    /// Within an edit distance.
    Fuzzy,
}

/// Symbol search (RET-020 to RET-022): exact, qualified, prefix, subtoken, abbreviation and fuzzy.
/// Automata are built once; shards are searched in parallel.
pub fn symbols<S: Borrow<Shard> + Sync>(
    shards: &[S],
    query: &str,
    filters: &Filters,
    limits: &Limits,
) -> SearchResult {
    symbols_with(&SymbolQuery::new(query), shards, filters, limits)
}

/// A symbol query prepared once: its fuzzy automaton is the expensive part, so a node searching many
/// repositories' shards for one query builds it once (BP-26).
pub struct SymbolQuery {
    q: String,
    qualified: bool,
    lev: Option<Levenshtein>,
}

impl std::fmt::Debug for SymbolQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SymbolQuery").field("q", &self.q).finish()
    }
}

impl SymbolQuery {
    /// Prepares `query`.
    pub fn new(query: &str) -> Self {
        let q = query.trim().to_lowercase();
        let qualified = q.contains('.') || q.contains("::") || q.contains('\\');
        let dist = match q.chars().count() {
            0..=3 => 0,
            4..=9 => 1,
            _ => 2,
        };
        let lev = if qualified || dist == 0 {
            None
        } else {
            Levenshtein::new(&q, dist).ok()
        };
        Self { q, qualified, lev }
    }
}

/// [`symbols`] with a prepared query.
pub fn symbols_with<S: Borrow<Shard> + Sync>(
    prepared: &SymbolQuery,
    shards: &[S],
    filters: &Filters,
    limits: &Limits,
) -> SearchResult {
    let (q, qualified, lev) = (prepared.q.as_str(), prepared.qualified, &prepared.lev);
    let mut out = SearchResult::default();
    if q.is_empty() {
        return out;
    }
    let cap = limits.max_results * 20;
    let outs = par_shards(shards, |shard| {
        let mut found: BTreeMap<u32, MatchTier> = BTreeMap::new();
        fn note(found: &mut BTreeMap<u32, MatchTier>, ids: Vec<u32>, tier: MatchTier) {
            for i in ids {
                found.entry(i).and_modify(|t| *t = (*t).min(tier)).or_insert(tier);
            }
        }
        note(
            &mut found,
            shard.symbol_search(
                if qualified {
                    SymbolIndex::Qualified
                } else {
                    SymbolIndex::Name
                },
                Str::new(q),
                cap,
            ),
            MatchTier::Exact,
        );
        if qualified {
            // A qualified suffix: `Store::new` finds `crate::db::Store::new`.
            let ids: Vec<u32> = shard
                .symbols
                .iter()
                .enumerate()
                .filter(|(_, (_, s))| {
                    let ql = s.qualified.to_lowercase();
                    ql.ends_with(&q)
                        && ql.len() > q.len()
                        && !ql.as_bytes()[ql.len() - q.len() - 1].is_ascii_alphanumeric()
                })
                .map(|(i, _)| i as u32)
                .take(cap)
                .collect();
            note(&mut found, ids, MatchTier::Exact);
        } else {
            note(
                &mut found,
                shard.symbol_search(SymbolIndex::Name, Str::new(q).starts_with(), cap),
                MatchTier::Prefix,
            );
            note(
                &mut found,
                shard.symbol_search(SymbolIndex::Subtoken, Str::new(q), cap),
                MatchTier::Subtoken,
            );
            note(
                &mut found,
                shard.symbol_search(SymbolIndex::Abbreviation, Str::new(q), cap),
                MatchTier::Abbreviation,
            );
            // Fuzzy matches rank below every other tier, so they are only needed when the better
            // tiers found too few symbols to fill the results.
            if let Some(l) = &lev
                && found.len() < limits.max_results * 2
            {
                note(
                    &mut found,
                    shard.symbol_search(SymbolIndex::Name, l, cap),
                    MatchTier::Fuzzy,
                );
            }
        }
        let mut hits = Vec::new();
        let mut considered = 0;
        for (i, tier) in found {
            let (d, s) = &shard.symbols[i as usize];
            let meta = &shard.docs[*d as usize];
            if !passes(meta, filters) || (!filters.kinds.is_empty() && !filters.kinds.contains(&s.kind)) {
                continue;
            }
            considered += 1;
            let test = meta.classes & class::TEST != 0 || s.kind == SymbolKind::Test;
            let vis = match s.visibility {
                Some(Visibility::Public) | None => 1.0,
                Some(Visibility::Protected | Visibility::Internal) => 0.9,
                Some(Visibility::Private) => 0.8,
            };
            let tier_score = match tier {
                MatchTier::Exact => 100.0,
                MatchTier::Prefix => 50.0,
                MatchTier::Subtoken => 30.0,
                MatchTier::Abbreviation => 25.0,
                MatchTier::Fuzzy => 10.0,
            };
            let score = tier_score
                * vis
                * if test { 0.8 } else { 1.0 }
                * class_factor(meta.classes & !class::TEST)
                * focus_factor(&meta.path, &filters.focus);
            hits.push((score, tier, i, *d));
        }
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.2.cmp(&b.2)));
        hits.truncate(limits.max_results * 2);
        let hits: Vec<Hit> = hits
            .into_iter()
            .map(|(score, tier, i, d)| {
                let s = &shard.symbols[i as usize].1;
                let meta = &shard.docs[d as usize];
                Hit {
                    path: meta.path.clone(),
                    blob: meta.blob.clone(),
                    language: meta.language.clone(),
                    tier: meta.tier,
                    classes: meta.classes,
                    start_line: s.line,
                    end_line: if s.end_line - s.line < limits.max_expand_lines {
                        s.end_line
                    } else {
                        s.line + 5
                    },
                    match_lines: vec![s.line],
                    score,
                    reason: format!("{tier:?} match").to_lowercase(),
                    symbol: Some(s.clone()),
                    also_in: Vec::new(),
                }
            })
            .collect();
        (hits, considered)
    });
    let mut hits = Vec::new();
    for (h, c) in outs {
        out.candidates += c;
        hits.extend(h);
    }
    finish(&mut out, hits, limits);
    out
}
