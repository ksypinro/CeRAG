//! Chunking and situating headers (BP-28: RET-030 to RET-032).
//!
//! - [`syntax`]: the split-then-merge chunker over a syntax tree. Start from the root's children;
//!   split a node larger than the maximum at its children's boundaries, recursively; merge adjacent
//!   small pieces greedily up to the target. Boundaries are node boundaries, so a statement is cut
//!   only when it alone is larger than the maximum. A node with no children that is still too large
//!   (a huge literal) falls back to line windows.
//! - [`text`]: Tier 3 files and documentation: sections under headings, blank-line blocks, and a
//!   sliding window with overlap as the last resort.
//! - [`Header`]: a deterministic situating header per chunk (path, language, namespace, enclosing
//!   type and function signatures, imports truncated to a limit). It is indexed and embedded, never
//!   returned to agents as content.
//! - [`chunk_id`]: a hash of the blob, the byte range and [`CHUNKER_VERSION`].
//!
//! Syntax trees come from the sandboxed parser workers (`cerag-parse`), which call [`syntax`] with
//! their tree and store the spans in the file's facts; nothing here parses untrusted input with a
//! grammar.

use cerag_facts::{ChunkKind, ChunkSpan, FactSegment, SymbolKind};
use serde::{Deserialize, Serialize};

/// Bumped whenever chunk boundaries or headers change.
pub const CHUNKER_VERSION: u32 = 1;

/// Sizes in tokens (RET-030 defaults; tuned in BP-31).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sizes {
    /// Merge small pieces up to this.
    pub target: usize,
    /// Split anything larger.
    pub max: usize,
    /// Merge anything smaller into a neighbour when it fits.
    pub min: usize,
    /// Overlap between sliding windows.
    pub overlap: usize,
}

impl Default for Sizes {
    fn default() -> Self {
        Self {
            target: 400,
            max: 800,
            min: 50,
            overlap: 50,
        }
    }
}

/// A token estimate, deterministic and tokenizer-free: a run of letters, digits and underscores
/// counts one token per four characters (at least one), and every other non-space character one. Close
/// to BPE tokenizers on code; exact counts arrive with the model gateway (BP-29).
pub fn tokens(text: &[u8]) -> usize {
    let mut n = 0;
    let mut run = 0usize;
    for &b in text {
        if b.is_ascii_alphanumeric() || b == b'_' {
            run += 1;
            continue;
        }
        if run > 0 {
            n += run.div_ceil(4);
            run = 0;
        }
        // Continuation bytes of UTF-8 characters are not counted again.
        if !b.is_ascii_whitespace() && (b & 0xC0) != 0x80 {
            n += 1;
        }
    }
    n + run.div_ceil(4)
}

/// A syntax node as the chunker sees it: a byte range and its children, in order.
pub trait Node: Sized {
    /// Byte range in the source.
    fn range(&self) -> (usize, usize);
    /// Children, in source order.
    fn children(&self) -> Vec<Self>;
}

/// Splits the source under `root` into chunks: tiles of the whole source (from 0 to its end), cut at
/// node boundaries.
pub fn syntax<N: Node>(root: &N, src: &[u8], s: &Sizes) -> Vec<ChunkSpan> {
    if src.is_empty() {
        return Vec::new();
    }
    let mut pieces = Vec::new();
    if tokens(src) <= s.max {
        pieces.push((0, src.len(), ChunkKind::Syntax));
    } else {
        split(root, src, s, 0, &mut pieces);
    }
    let spans = merge(pieces, src, s);
    tile(spans, src.len())
}

/// Nodes nested deeper than this are cut into windows rather than recursed into (hostile input).
const MAX_DEPTH: usize = 256;

/// Pieces of `node` no larger than the maximum, in order: a child that fits is one piece; a larger
/// one is split recursively; a leaf that is still too large is cut into line windows.
fn split<N: Node>(node: &N, src: &[u8], s: &Sizes, depth: usize, out: &mut Vec<(usize, usize, ChunkKind)>) {
    let children = if depth >= MAX_DEPTH {
        Vec::new()
    } else {
        node.children()
    };
    if children.is_empty() {
        let (a, b) = node.range();
        windows(src, a, b, s, out);
        return;
    }
    for c in children {
        let (a, b) = c.range();
        let (a, b) = (a.min(src.len()), b.min(src.len()));
        if b <= a {
            continue;
        }
        if tokens(&src[a..b]) > s.max {
            split(&c, src, s, depth + 1, out);
        } else {
            out.push((a, b, ChunkKind::Syntax));
        }
    }
}

/// Line windows over `src[a..b]`: about `target` tokens each, overlapping by `overlap`; a single line
/// larger than the maximum is cut at character boundaries.
fn windows(src: &[u8], a: usize, b: usize, s: &Sizes, out: &mut Vec<(usize, usize, ChunkKind)>) {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = a;
    for (i, byte) in src.iter().enumerate().take(b).skip(a) {
        if *byte == b'\n' {
            lines.push((start, i + 1));
            start = i + 1;
        }
    }
    if start < b {
        lines.push((start, b));
    }
    // Lines larger than the maximum are cut into pieces at UTF-8 boundaries.
    let mut units: Vec<(usize, usize)> = Vec::new();
    for (x, y) in lines {
        if tokens(&src[x..y]) <= s.max {
            units.push((x, y));
            continue;
        }
        let mut p = x;
        while p < y {
            let mut q = (p + s.target * 3).min(y);
            while q < y && (src[q] & 0xC0) == 0x80 {
                q += 1;
            }
            units.push((p, q));
            p = q;
        }
    }
    let mut i = 0;
    while i < units.len() {
        let mut j = i;
        let mut t = 0;
        while j < units.len() && (j == i || t + tokens(&src[units[j].0..units[j].1]) <= s.target) {
            t += tokens(&src[units[j].0..units[j].1]);
            j += 1;
        }
        out.push((units[i].0, units[j - 1].1, ChunkKind::Window));
        if j >= units.len() {
            break;
        }
        // The next window repeats the last lines of this one, at least `overlap` tokens of them (whole
        // lines), and always moves forward.
        let mut back = j;
        let mut o = 0;
        while s.overlap > 0 && back > i + 1 && o < s.overlap {
            back -= 1;
            o += tokens(&src[units[back].0..units[back].1]);
        }
        i = back.max(i + 1);
    }
}

/// Greedy merge of adjacent pieces: into the current chunk while it stays within the target, or while
/// it is below the minimum and stays within the maximum. Windows overlap and are never merged.
fn merge(pieces: Vec<(usize, usize, ChunkKind)>, src: &[u8], s: &Sizes) -> Vec<ChunkSpan> {
    let mut out: Vec<(usize, usize, ChunkKind, usize)> = Vec::new();
    for (a, b, kind) in pieces {
        let t = tokens(&src[a..b]);
        if let Some(cur) = out.last_mut()
            && cur.2 != ChunkKind::Window
            && kind != ChunkKind::Window
        {
            let joined = cur.3 + tokens(&src[cur.1..a.max(cur.1)]) + t;
            if joined <= s.target || (cur.3 < s.min && joined <= s.max) {
                cur.1 = b;
                cur.3 = joined;
                continue;
            }
        }
        out.push((a, b, kind, t));
    }
    // A small last chunk joins the one before it when they fit together.
    if out.len() >= 2 {
        let n = out.len();
        let (last, prev) = (out[n - 1], out[n - 2]);
        if last.3 < s.min
            && last.2 != ChunkKind::Window
            && prev.2 != ChunkKind::Window
            && prev.3 + last.3 <= s.max
        {
            out[n - 2].1 = last.1;
            out[n - 2].3 += last.3;
            out.pop();
        }
    }
    out.into_iter()
        .map(|(a, b, kind, _)| ChunkSpan {
            start: a as u32,
            end: b as u32,
            kind,
        })
        .collect()
}

/// Stretches non-window chunks so they tile `0..len`: the text between two chunks (whitespace,
/// comments outside any node) joins the chunk after it, the leading text the first chunk and the
/// trailing text the last.
fn tile(mut spans: Vec<ChunkSpan>, len: usize) -> Vec<ChunkSpan> {
    let mut prev_end = 0u32;
    for s in spans.iter_mut() {
        if s.kind != ChunkKind::Window && s.start > prev_end {
            s.start = prev_end;
        }
        prev_end = prev_end.max(s.end);
    }
    if let Some(last) = spans.last_mut()
        && (last.end as usize) < len
    {
        last.end = len as u32;
    }
    if let Some(first) = spans.first_mut() {
        first.start = 0;
    }
    spans
}

/// Chunks a file without a syntax tree (Tier 3, documentation): sections under Markdown headings
/// when `markdown`, then blank-line blocks merged up to the target, then line windows for blocks still
/// too large.
pub fn text(src: &[u8], markdown: bool, s: &Sizes) -> Vec<ChunkSpan> {
    if src.is_empty() {
        return Vec::new();
    }
    if tokens(src) <= s.max {
        return vec![ChunkSpan {
            start: 0,
            end: src.len() as u32,
            kind: if markdown {
                ChunkKind::Heading
            } else {
                ChunkKind::Block
            },
        }];
    }
    let lines = line_ranges(src);
    // Sections: a heading starts one (outside fenced code).
    let mut sections: Vec<(usize, usize)> = Vec::new();
    if markdown {
        let mut start = 0;
        let mut fenced = false;
        for &(a, b) in &lines {
            let l = &src[a..b];
            let trimmed = l.trim_ascii_start();
            if trimmed.starts_with(b"```") || trimmed.starts_with(b"~~~") {
                fenced = !fenced;
            }
            if !fenced && l.first() == Some(&b'#') && a > start {
                sections.push((start, a));
                start = a;
            }
        }
        sections.push((start, src.len()));
    } else {
        sections.push((0, src.len()));
    }
    let mut pieces: Vec<(usize, usize, ChunkKind)> = Vec::new();
    for (a, b) in sections {
        if tokens(&src[a..b]) <= s.max {
            pieces.push((
                a,
                b,
                if markdown {
                    ChunkKind::Heading
                } else {
                    ChunkKind::Block
                },
            ));
            continue;
        }
        // Blank-line blocks, merged greedily; a block still too large gets windows.
        let mut block_start = a;
        let mut blocks = Vec::new();
        for &(x, y) in lines.iter().filter(|(x, _)| *x >= a && *x < b) {
            if src[x..y].iter().all(u8::is_ascii_whitespace) && x > block_start {
                blocks.push((block_start, y));
                block_start = y;
            }
        }
        if block_start < b {
            blocks.push((block_start, b));
        }
        for (x, y) in blocks {
            if tokens(&src[x..y]) <= s.max {
                pieces.push((x, y, ChunkKind::Block));
            } else {
                windows(src, x, y, s, &mut pieces);
            }
        }
    }
    tile(merge(pieces, src, s), src.len())
}

fn line_ranges(src: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, b) in src.iter().enumerate() {
        if *b == b'\n' {
            out.push((start, i + 1));
            start = i + 1;
        }
    }
    if start < src.len() {
        out.push((start, src.len()));
    }
    out
}

/// A chunk with what situates it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    /// Stable identifier ([`chunk_id`]).
    pub id: String,
    /// Byte range.
    pub start: u32,
    /// End.
    pub end: u32,
    /// 1-based first line.
    pub start_line: u32,
    /// 1-based last line.
    pub end_line: u32,
    /// How it was cut.
    pub kind: ChunkKind,
    /// Tokens (estimate).
    pub tokens: u32,
    /// The innermost enclosing namespace, module or package.
    pub namespace: Option<String>,
    /// Signatures of the enclosing types and functions, outermost first.
    pub enclosing: Vec<String>,
}

/// A blob's chunks, stored once per blob and chunker version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkSet {
    /// [`CHUNKER_VERSION`].
    pub version: u32,
    /// Language, when known.
    pub language: Option<String>,
    /// The file's imports, in source order.
    pub imports: Vec<String>,
    /// Chunks, in source order.
    pub chunks: Vec<Chunk>,
}

/// A chunk's identifier: the blob, its byte range and the chunker version.
pub fn chunk_id(blob: &str, start: u32, end: u32) -> String {
    let mut h = blake3::Hasher::new_derive_key("cerag chunk id v1");
    h.update(blob.as_bytes());
    h.update(&start.to_le_bytes());
    h.update(&end.to_le_bytes());
    h.update(&CHUNKER_VERSION.to_le_bytes());
    h.finalize().to_hex()[..32].to_string()
}

fn line_of(table: &[u32], src: &[u8], offset: u32) -> u32 {
    if table.is_empty() {
        return src[..(offset as usize).min(src.len())]
            .iter()
            .filter(|b| **b == b'\n')
            .count() as u32
            + 1;
    }
    table.partition_point(|s| *s <= offset) as u32
}

const CONTAINERS: [SymbolKind; 6] = [
    SymbolKind::Class,
    SymbolKind::Interface,
    SymbolKind::Trait,
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Module,
];

/// A blob's chunk set: the syntax spans its facts carry, or text chunks when there are none; each
/// chunk situated by the symbols that contain it.
pub fn chunk_set(blob: &str, src: &[u8], facts: Option<&FactSegment>, markdown: bool, s: &Sizes) -> ChunkSet {
    let spans = match facts {
        Some(f) if !f.chunks.is_empty() => f.chunks.clone(),
        _ => text(src, markdown, s),
    };
    let table: &[u32] = facts.map(|f| f.line_table.as_slice()).unwrap_or(&[]);
    let chunks = spans
        .into_iter()
        .map(|sp| {
            let (mut namespace, mut enclosing) = (None, Vec::new());
            if let Some(f) = facts {
                // Symbols whose definition contains the whole chunk, outermost first (the outline is in
                // source order, so containers come before what they contain).
                for sym in f.outline.iter().filter(|x| {
                    x.region.is_none() && x.body_range.start <= sp.start && x.body_range.end >= sp.end
                }) {
                    match sym.kind {
                        SymbolKind::Namespace | SymbolKind::Package => {
                            namespace = Some(sym.qualified_name.clone())
                        }
                        SymbolKind::Module if f.language != "rust" => {
                            namespace = Some(sym.qualified_name.clone())
                        }
                        k if CONTAINERS.contains(&k)
                            || matches!(
                                k,
                                SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
                            ) =>
                        {
                            enclosing.push(sym.signature.clone())
                        }
                        _ => {}
                    }
                }
            }
            let end_line = line_of(table, src, sp.end.saturating_sub(1).max(sp.start));
            Chunk {
                id: chunk_id(blob, sp.start, sp.end),
                start: sp.start,
                end: sp.end,
                start_line: line_of(table, src, sp.start),
                end_line,
                kind: sp.kind,
                tokens: tokens(&src[sp.start as usize..(sp.end as usize).min(src.len())]) as u32,
                namespace,
                enclosing,
            }
        })
        .collect();
    ChunkSet {
        version: CHUNKER_VERSION,
        language: facts.map(|f| f.language.clone()),
        imports: facts
            .map(|f| f.imports.iter().map(|i| i.specifier.clone()).collect())
            .unwrap_or_default(),
        chunks,
    }
}

/// A situating header (RET-032).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header<'a> {
    /// Repository-relative path.
    pub path: &'a str,
    /// Language.
    pub language: Option<&'a str>,
    /// Namespace.
    pub namespace: Option<&'a str>,
    /// Enclosing signatures, outermost first.
    pub enclosing: &'a [String],
    /// The file's imports.
    pub imports: &'a [String],
}

/// Imports listed in a header before the rest are counted.
pub const HEADER_IMPORTS: usize = 12;

impl Header<'_> {
    /// The header of a chunk in a file.
    pub fn of<'a>(path: &'a str, set: &'a ChunkSet, chunk: &'a Chunk) -> Header<'a> {
        Header {
            path,
            language: set.language.as_deref(),
            namespace: chunk.namespace.as_deref(),
            enclosing: &chunk.enclosing,
            imports: &set.imports,
        }
    }

    /// The header as text: one field per line, in a fixed order.
    pub fn render(&self) -> String {
        let mut s = format!("path: {}\n", self.path);
        if let Some(l) = self.language {
            s.push_str(&format!("language: {l}\n"));
        }
        if let Some(n) = self.namespace {
            s.push_str(&format!("namespace: {n}\n"));
        }
        for e in self.enclosing {
            s.push_str(&format!("in: {e}\n"));
        }
        if !self.imports.is_empty() {
            let shown: Vec<&str> = self
                .imports
                .iter()
                .take(HEADER_IMPORTS)
                .map(String::as_str)
                .collect();
            s.push_str(&format!("imports: {}", shown.join(", ")));
            if self.imports.len() > HEADER_IMPORTS {
                s.push_str(&format!(" (+{} more)", self.imports.len() - HEADER_IMPORTS));
            }
            s.push('\n');
        }
        s
    }

    /// The fields that are not already elsewhere in the lexical index (the path and language are):
    /// namespace, enclosing signatures and imports, for the BM25F `header` field.
    pub fn indexed(&self) -> String {
        let mut s = String::new();
        if let Some(n) = self.namespace {
            s.push_str(n);
            s.push('\n');
        }
        for e in self.enclosing {
            s.push_str(e);
            s.push('\n');
        }
        for i in self.imports.iter().take(HEADER_IMPORTS) {
            s.push_str(i);
            s.push('\n');
        }
        s
    }
}

/// The text a chunk is embedded as: its header, a blank line, then its content (RET-032).
pub fn embedding_text(header: &Header<'_>, content: &str) -> String {
    format!("{}\n{content}", header.render())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A toy tree: a node is (start, end, children).
    #[derive(Clone)]
    struct T(usize, usize, Vec<T>);

    impl Node for T {
        fn range(&self) -> (usize, usize) {
            (self.0, self.1)
        }
        fn children(&self) -> Vec<Self> {
            self.2.clone()
        }
    }

    fn sizes(target: usize, max: usize, min: usize) -> Sizes {
        Sizes {
            target,
            max,
            min,
            overlap: 2,
        }
    }

    #[test]
    fn token_estimate() {
        assert_eq!(tokens(b""), 0);
        assert_eq!(tokens(b"fn main() {}"), 1 + 1 + 4);
        assert_eq!(tokens(b"handle_request_now"), 5);
        assert_eq!(tokens("é = ü".as_bytes()), 3);
    }

    #[test]
    fn small_files_are_one_chunk_and_large_ones_split_at_child_boundaries() {
        let src = b"aaaa bbbb cccc dddd";
        let root = T(
            0,
            19,
            vec![
                T(0, 4, vec![]),
                T(5, 9, vec![]),
                T(10, 14, vec![]),
                T(15, 19, vec![]),
            ],
        );
        assert_eq!(syntax(&root, src, &sizes(10, 20, 1)).len(), 1);
        // Max 2 tokens per chunk, target 2: two pieces of one token merge into each chunk.
        let c = syntax(&root, src, &sizes(2, 2, 1));
        let r: Vec<(u32, u32)> = c.iter().map(|s| (s.start, s.end)).collect();
        assert_eq!(
            r,
            [(0, 9), (9, 19)],
            "cut between the second and third node, the gap joining the next"
        );
    }

    #[test]
    fn oversized_nodes_recurse_and_leaves_fall_back_to_windows() {
        // A function (0..30) with three statements, too big for max 4; then a small node.
        let src = b"f1 f2 f3 f4\ng1 g2 g3 g4\nh1 h2\nz9";
        let f = T(
            0,
            29,
            vec![T(0, 11, vec![]), T(12, 23, vec![]), T(24, 29, vec![])],
        );
        let root = T(0, 32, vec![f, T(30, 32, vec![])]);
        let c = syntax(&root, src, &sizes(4, 4, 1));
        let r: Vec<(u32, u32)> = c.iter().map(|s| (s.start, s.end)).collect();
        assert_eq!(r, [(0, 11), (11, 23), (23, 32)], "{c:?}");
        // Chunks tile the file.
        assert_eq!(c[0].start, 0);
        assert!(c.windows(2).all(|w| w[0].end == w[1].start));
        // A leaf larger than the maximum becomes overlapping line windows.
        let big = "line one two\n".repeat(40);
        let leaf = T(0, big.len(), vec![]);
        let w = syntax(&T(0, big.len(), vec![leaf]), big.as_bytes(), &sizes(12, 16, 4));
        assert!(w.len() > 3 && w.iter().all(|s| s.kind == ChunkKind::Window));
        assert!(w.windows(2).all(|p| p[1].start < p[0].end), "windows overlap");
        assert_eq!(w.last().unwrap().end as usize, big.len());
    }

    #[test]
    fn text_chunks_follow_headings_then_blocks_then_windows() {
        let mut md = String::from("# Intro\n\nshort.\n\n");
        md.push_str("## Install\n\n");
        for i in 0..30 {
            md.push_str(&format!("Paragraph {i} explains a step of the install.\n\n"));
        }
        md.push_str("```\n# not a heading\n```\n");
        let s = sizes(60, 100, 10);
        let c = text(md.as_bytes(), true, &s);
        let first = &md[c[0].start as usize..c[0].end as usize];
        assert!(first.starts_with("# Intro"));
        assert!(
            c[1..].iter().all(|x| x.kind == ChunkKind::Block),
            "the long section split into blocks"
        );
        assert!(
            c.iter()
                .all(|x| tokens(&md.as_bytes()[x.start as usize..x.end as usize]) <= s.max)
        );
        assert!(
            !c.iter().any(|x| md[x.start as usize..].starts_with("# not")),
            "fenced lines are not headings"
        );
        assert_eq!(c.last().unwrap().end as usize, md.len());
    }

    #[test]
    fn headers_are_deterministic_and_truncate_imports() {
        let imports: Vec<String> = (0..15).map(|i| format!("pkg{i}")).collect();
        let enclosing = vec!["class Server".to_string(), "def handle(self, req)".to_string()];
        let h = Header {
            path: "app/server.py",
            language: Some("python"),
            namespace: None,
            enclosing: &enclosing,
            imports: &imports,
        };
        let r = h.render();
        assert_eq!(
            r,
            "path: app/server.py\nlanguage: python\nin: class Server\nin: def handle(self, req)\nimports: pkg0, pkg1, pkg2, pkg3, pkg4, pkg5, pkg6, pkg7, pkg8, pkg9, pkg10, pkg11 (+3 more)\n"
        );
        assert!(h.indexed().contains("def handle(self, req)") && !h.indexed().contains("app/server.py"));
        assert!(embedding_text(&h, "body").ends_with("\nbody"));
        assert_eq!(chunk_id("b", 0, 10), chunk_id("b", 0, 10));
        assert_ne!(chunk_id("b", 0, 10), chunk_id("b", 0, 11));
    }
}
