//! Fact extraction from a tree-sitter parse (ING-020, ING-021).
//!
//! One pass over the tree collects identifiers, comments, strings and errors; the language's
//! `tags.scm`, `imports.scm` and `locals.scm` queries supply definitions, references, imports and
//! local bindings. The outline is nested by containment, and every occurrence is resolved, where
//! possible, to a binding in its innermost enclosing scope. Error-tolerant parsing means a file with
//! syntax errors still yields symbols for its well-formed regions.

use crate::registry::{Language, VisibilityRule};
use cerag_facts::{
    Binding, FACTS_VERSION, FactSegment, Import, Occurrence, ParseStatus, Precision, Range, Role, Scope,
    Symbol, SymbolKind, Visibility, line_table,
};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tree_sitter::{Node, Parser, Query, QueryCursor, StreamingIterator};

/// Extraction limits and switches (SEC-051).
#[derive(Debug, Clone, Copy)]
pub struct ExtractOptions {
    /// Parse and query time budget. Over it, the parse stops and the segment is marked incomplete.
    pub timeout: Duration,
    /// Deepest tree level visited.
    pub max_depth: u32,
    /// Keep identifier occurrences (off for oversize, generated and vendored files).
    pub occurrences: bool,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(2),
            max_depth: 1_000,
            occurrences: true,
        }
    }
}

/// Extraction failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    /// The language has no grammar or patterns.
    Unsupported(String),
    /// A query or grammar failed to load.
    Pack(String),
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExtractError::Unsupported(l) => write!(f, "no extractor for `{l}`"),
            ExtractError::Pack(e) => write!(f, "query pack: {e}"),
        }
    }
}

impl std::error::Error for ExtractError {}

/// A language's grammar and compiled queries.
pub(crate) struct Compiled {
    pub(crate) ts: tree_sitter::Language,
    tags: Query,
    imports: Option<Query>,
    locals: Option<Query>,
    ident: HashSet<u16>,
    strings: HashSet<u16>,
    bodies: HashSet<u16>,
    body_field: Option<std::num::NonZeroU16>,
}

fn kind_ids(
    ts: &tree_sitter::Language,
    kinds: &[String],
    what: &str,
    lang: &str,
) -> Result<HashSet<u16>, ExtractError> {
    let mut out = HashSet::new();
    for k in kinds {
        let id = ts.id_for_node_kind(k, true);
        if id == 0 {
            return Err(ExtractError::Pack(format!(
                "{lang}: {what} kind `{k}` does not exist in the grammar"
            )));
        }
        out.insert(id);
        // Some grammars have several ids for one kind name (aliases); collect them all.
        for i in 0..ts.node_kind_count() as u16 {
            if ts.node_kind_is_named(i) && ts.node_kind_for_id(i) == Some(k.as_str()) {
                out.insert(i);
            }
        }
    }
    Ok(out)
}

fn query(
    ts: &tree_sitter::Language,
    src: Option<&str>,
    file: &str,
    lang: &str,
) -> Result<Option<Query>, ExtractError> {
    match src {
        None => Ok(None),
        Some(s) => Query::new(ts, s)
            .map(Some)
            .map_err(|e| ExtractError::Pack(format!("{lang}/{file}: {e}"))),
    }
}

impl Compiled {
    pub(crate) fn new(lang: &Language) -> Result<Compiled, ExtractError> {
        let g = lang
            .grammar
            .as_deref()
            .ok_or_else(|| ExtractError::Unsupported(lang.name.clone()))?;
        let grammar = crate::grammars::grammar(g).ok_or_else(|| ExtractError::Unsupported(g.to_string()))?;
        let ts = (grammar.language)();
        let tags = query(&ts, lang.tags, "tags.scm", &lang.name)?
            .ok_or_else(|| ExtractError::Pack(format!("{}: no tags.scm", lang.name)))?;
        for name in tags.capture_names() {
            if let Some(k) = name.strip_prefix("definition.")
                && SymbolKind::parse(k).is_none()
            {
                return Err(ExtractError::Pack(format!(
                    "{}/tags.scm: `@{name}` is not a symbol kind (ING-022)",
                    lang.name
                )));
            }
            if let Some(r) = name.strip_prefix("reference.")
                && !["call", "impl", "type"].contains(&r)
            {
                return Err(ExtractError::Pack(format!(
                    "{}/tags.scm: unknown reference capture `@{name}`",
                    lang.name
                )));
            }
        }
        Ok(Compiled {
            imports: query(&ts, lang.imports, "imports.scm", &lang.name)?,
            locals: query(&ts, lang.locals, "locals.scm", &lang.name)?,
            ident: kind_ids(&ts, &lang.identifier_kinds, "identifier", &lang.name)?,
            strings: kind_ids(&ts, &lang.string_kinds, "string", &lang.name)?,
            bodies: kind_ids(&ts, &lang.body_kinds, "body", &lang.name)?,
            body_field: ts.field_id_for_name("body"),
            tags,
            ts,
        })
    }
}

/// Compiled packs, one per registry language, built on first use.
pub(crate) fn compiled(lang: &Language) -> Result<&'static Compiled, ExtractError> {
    static CACHE: OnceLock<Vec<OnceLock<Result<Compiled, ExtractError>>>> = OnceLock::new();
    let reg = crate::Registry::builtin();
    let cache = CACHE.get_or_init(|| reg.languages().iter().map(|_| OnceLock::new()).collect());
    let i = reg
        .languages()
        .iter()
        .position(|l| l.name == lang.name)
        .ok_or_else(|| ExtractError::Unsupported(lang.name.clone()))?;
    cache[i]
        .get_or_init(|| Compiled::new(&reg.languages()[i]))
        .as_ref()
        .map_err(Clone::clone)
}

fn rng(n: &Node, base: usize) -> Range {
    Range::new(n.start_byte() + base, n.end_byte() + base)
}

fn text<'a>(src: &'a [u8], n: &Node) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

/// An import statement and its captures: (pattern index, node, capture name).
type ImportStatement<'t, 'q> = (Range, String, Vec<(usize, Node<'t>, &'q str)>);

struct Def {
    node: Range,
    name: Range,
    name_text: String,
    kind: SymbolKind,
    pattern: usize,
    body_start: usize,
    docstring: Option<String>,
    /// Where a preceding doc comment may end: the outermost wrapper starting on the same line or
    /// ending with the definition (`export`, decorators, `type`/`const` declarations).
    anchor: u32,
    /// Qualifier from a `@receiver` capture (Go receivers, Rust `impl` types) or `@qualified` text.
    receiver: Option<String>,
    qualified: Option<String>,
    /// First comment between the name and the body; the signature stops there.
    comment_in_header: Option<usize>,
}

/// An empty segment for a language.
pub(crate) fn empty_segment(
    lang: &str,
    tier: u8,
    extractor: &str,
    precision: Precision,
    bytes: &[u8],
) -> FactSegment {
    FactSegment {
        version: FACTS_VERSION,
        language: lang.to_string(),
        tier,
        extractor: extractor.to_string(),
        precision,
        outline: Vec::new(),
        occurrences: Vec::new(),
        imports: Vec::new(),
        scopes: vec![Scope {
            range: Range::new(0, bytes.len()),
            parent: None,
            bindings: Vec::new(),
        }],
        comments: Vec::new(),
        strings: Vec::new(),
        regions: Vec::new(),
        parse_status: ParseStatus::default(),
        line_table: line_table(bytes),
        licence: None,
        sections: Vec::new(),
        links: Vec::new(),
        keys: Vec::new(),
        fingerprints: Vec::new(),
        chunks: Vec::new(),
    }
}

/// Parses `src` (a slice of the blob starting at byte `base`) and extracts facts with offsets into the
/// blob. `full` is the whole blob, for the line table.
pub(crate) fn extract_tree(
    lang: &Language,
    full: &[u8],
    base: usize,
    src: &[u8],
    opts: &ExtractOptions,
) -> Result<FactSegment, ExtractError> {
    let c = compiled(lang)?;
    let mut seg = empty_segment(&lang.name, lang.tier, &lang.extractor, Precision::Syntax, full);
    let mut parser = Parser::new();
    parser
        .set_language(&c.ts)
        .map_err(|e| ExtractError::Pack(e.to_string()))?;
    let deadline = Instant::now() + opts.timeout;
    let mut progress = |_: &tree_sitter::ParseState| {
        if Instant::now() > deadline {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let options = tree_sitter::ParseOptions::new().progress_callback(&mut progress);
    let len = src.len();
    let Some(tree) = parser.parse_with_options(
        &mut |i, _| if i < len { &src[i..] } else { &[] },
        None,
        Some(options),
    ) else {
        seg.parse_status.incomplete = Some(format!(
            "parse exceeded the {} ms time budget",
            opts.timeout.as_millis()
        ));
        return Ok(seg);
    };
    let root = tree.root_node();

    // One pass: identifiers, comments, strings, errors.
    // (range, text, in member position: `a.b`, `a->b`, `obj.method()`), never resolved against local scopes.
    // (range, text, qualifier): the qualifier is `Some` for a name in member position, holding the text
    // of what it is accessed on (`self`, `os.path`, `Foo`), empty when that is not a simple expression.
    let mut idents: Vec<(Range, String, Option<String>)> = Vec::new();
    let mut cursor = root.walk();
    let mut depth = 0u32;
    loop {
        let n = cursor.node();
        let mut descend = true;
        if n.is_error() || n.is_missing() {
            seg.parse_status.error_count += 1;
            if seg.parse_status.error_ranges.len() < 100 {
                seg.parse_status.error_ranges.push(rng(&n, base));
            }
        }
        if n.is_named() {
            let k = n.kind_id();
            if n.kind().contains("comment") {
                seg.comments.push(rng(&n, base));
                descend = false;
            } else if c.strings.contains(&k) {
                seg.strings.push(rng(&n, base));
                descend = false;
            } else if c.ident.contains(&k) {
                idents.push((
                    rng(&n, base),
                    text(src, &n).to_string(),
                    member_qualifier(cursor.field_name(), &n, src),
                ));
                descend = false;
            }
        }
        if depth >= opts.max_depth {
            seg.parse_status.depth_truncated = true;
            descend = false;
        }
        if descend && cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break;
            }
            depth -= 1;
        }
        if cursor.node() == root {
            break;
        }
        if Instant::now() > deadline {
            seg.parse_status.incomplete = Some("extraction exceeded the time budget".into());
            break;
        }
    }

    // Definitions and references.
    let mut defs: HashMap<(Range, Range), Def> = HashMap::new();
    let mut refs: Vec<(Range, Role, String)> = Vec::new();
    tag_matches(c, lang, root, src, base, &mut defs, &mut refs);

    // Error recovery: re-parse each top-level chunk that overlaps an error on its own, and keep the
    // definitions the full parse lost (ING-020). A chunk starts at a column-0 statement line.
    if seg.parse_status.error_count > 0 {
        let known: HashSet<Range> = defs.keys().map(|k| k.1).collect();
        let errors: Vec<Range> = seg.parse_status.error_ranges.clone();
        for (cs, ce) in chunks(src) {
            let overlaps = errors
                .iter()
                .any(|r| (r.start as usize) < base + ce && (r.end as usize) > base + cs);
            if !overlaps || Instant::now() > deadline {
                continue;
            }
            let chunk = &src[cs..ce];
            let mut p = Parser::new();
            if p.set_language(&c.ts).is_err() {
                continue;
            }
            let mut cb = |_: &tree_sitter::ParseState| {
                if Instant::now() > deadline {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            };
            let o = tree_sitter::ParseOptions::new().progress_callback(&mut cb);
            let len = chunk.len();
            let Some(t2) =
                p.parse_with_options(&mut |i, _| if i < len { &chunk[i..] } else { &[] }, None, Some(o))
            else {
                continue;
            };
            let mut found = HashMap::new();
            let mut ignored = Vec::new();
            tag_matches(
                c,
                lang,
                t2.root_node(),
                chunk,
                base + cs,
                &mut found,
                &mut ignored,
            );
            let mut added = false;
            for (k, d) in found {
                if !known.contains(&k.1) && !defs.keys().any(|x| x.1 == k.1) {
                    defs.insert(k, d);
                    added = true;
                }
            }
            if added {
                // A broken definition that swallowed this chunk ends where the chunk starts.
                let cut = (base + cs) as u32;
                for d in defs.values_mut() {
                    let broken = errors.iter().any(|r| d.node.contains(r));
                    if broken
                        && d.node.start < cut
                        && d.node.end > cut
                        && !known_contains_name_in(&d.name, cut)
                    {
                        d.node.end = cut;
                    }
                }
            }
        }
    }

    // Outline, nested by containment.
    let mut defs: Vec<Def> = defs.into_values().filter(|d| !d.name_text.is_empty()).collect();
    defs.sort_by(|a, b| {
        a.node
            .start
            .cmp(&b.node.start)
            .then(b.node.end.cmp(&a.node.end))
            .then(a.name.cmp(&b.name))
    });
    let mut stack: Vec<usize> = Vec::new();
    for (i, d) in defs.iter().enumerate() {
        while let Some(&top) = stack.last() {
            if defs[top].node.contains(&d.node) && defs[top].node != d.node {
                break;
            }
            stack.pop();
        }
        let parent = stack.last().copied();
        let qualified = match (&d.qualified, parent, &d.receiver) {
            (Some(q), _, _) => q.clone(),
            (None, Some(p), _) => format!(
                "{}{}{}",
                seg.outline[p].qualified_name, lang.separator, d.name_text
            ),
            (None, None, Some(r)) => format!("{r}{}{}", lang.separator, d.name_text),
            (None, None, None) => d.name_text.clone(),
        };
        let start = d.node.start as usize - base;
        let sig_end = (d.comment_in_header.unwrap_or(d.body_start).min(d.body_start) - base).max(start);
        let parent_kind = parent.map(|p| seg.outline[p].kind);
        let vis = match (d.kind, parent_kind, lang.visibility) {
            (
                SymbolKind::Package | SymbolKind::Module | SymbolKind::Namespace | SymbolKind::EnumMember,
                _,
                _,
            ) => None,
            (_, Some(SymbolKind::Trait | SymbolKind::Interface), VisibilityRule::RustPub) => None,
            _ => visibility(
                lang.visibility,
                &src[start..(d.name.start as usize - base).max(start)],
                &d.name_text,
            ),
        };
        seg.outline.push(Symbol {
            id: i as u32,
            kind: d.kind,
            name: d.name_text.clone(),
            qualified_name: qualified,
            signature: signature(&src[start..sig_end.min(src.len())]),
            visibility: vis,
            doc: d
                .docstring
                .clone()
                .or_else(|| doc_comment(full, &seg.comments, d.anchor.min(d.node.start))),
            name_range: d.name,
            body_range: d.node,
            parent: parent.map(|p| p as u32),
            region: None,
        });
        stack.push(i);
    }

    // Imports.
    if let Some(q) = &c.imports {
        let qn = q.capture_names();
        let mut by_stmt: Vec<ImportStatement> = Vec::new();
        let mut qc = QueryCursor::new();
        let mut ms = qc.matches(q, root, src);
        while let Some(m) = ms.next() {
            let Some(stmt) = m.captures().iter().find(|c| qn[c.index as usize] == "import") else {
                continue;
            };
            let r = rng(&stmt.node, base);
            let entry = match by_stmt.iter_mut().position(|(x, _, _)| *x == r) {
                Some(i) => &mut by_stmt[i],
                None => {
                    by_stmt.push((r, stmt.node.kind().to_string(), Vec::new()));
                    by_stmt.last_mut().expect("pushed")
                }
            };
            for cap in m.captures() {
                let cn = qn[cap.index as usize];
                if cn != "import" && !cn.starts_with('_') {
                    entry.2.push((m.pattern_index, cap.node, cn));
                }
            }
        }
        for (range, kind, mut caps) in by_stmt {
            caps.sort_by_key(|(p, n, _)| (*p, n.start_byte()));
            let mut imp = Import {
                range,
                kind,
                specifier: String::new(),
                names: Vec::new(),
                alias: None,
                wildcard: false,
                reexport: false,
            };
            for (_, n, cn) in &caps {
                match *cn {
                    "import.source" if imp.specifier.is_empty() => imp.specifier = unquote(text(src, n)),
                    "import.name" => {
                        let t = text(src, n).to_string();
                        if !imp.names.contains(&t) {
                            imp.names.push(t);
                        }
                    }
                    "import.alias" if imp.alias.is_none() => imp.alias = Some(text(src, n).to_string()),
                    "import.wildcard" => imp.wildcard = true,
                    "import.reexport" => imp.reexport = true,
                    _ => {}
                }
            }
            seg.imports.push(imp);
        }
        seg.imports.sort_by_key(|i| i.range);
    }

    // Scopes: the file, every outline symbol, and `@local.scope` nodes.
    let mut local_defs: Vec<(Range, String)> = Vec::new();
    let mut scope_ranges: Vec<(Range, Option<u32>)> =
        seg.outline.iter().map(|s| (s.body_range, Some(s.id))).collect();
    if let Some(q) = &c.locals {
        let qn = q.capture_names();
        let mut qc = QueryCursor::new();
        let mut ms = qc.matches(q, root, src);
        while let Some(m) = ms.next() {
            for cap in m.captures() {
                match qn[cap.index as usize] {
                    "local.definition" => {
                        local_defs.push((rng(&cap.node, base), text(src, &cap.node).to_string()))
                    }
                    "local.scope" => scope_ranges.push((rng(&cap.node, base), None)),
                    _ => {}
                }
            }
        }
    }
    scope_ranges.sort_by(|a, b| a.0.start.cmp(&b.0.start).then(b.0.end.cmp(&a.0.end)));
    scope_ranges.dedup_by(|a, b| a.0 == b.0 && (b.1.is_some() || a.1.is_none()));
    let mut symbol_scope: HashMap<u32, u32> = HashMap::new();
    let mut stack: Vec<u32> = vec![0];
    for (r, sym) in &scope_ranges {
        while stack.len() > 1
            && !seg.scopes[*stack.last().expect("non-empty") as usize]
                .range
                .contains(r)
        {
            stack.pop();
        }
        let idx = seg.scopes.len() as u32;
        seg.scopes.push(Scope {
            range: *r,
            parent: stack.last().copied(),
            bindings: Vec::new(),
        });
        if let Some(s) = sym {
            symbol_scope.insert(*s, idx);
        }
        stack.push(idx);
    }
    // Each symbol binds its name in its parent's scope; local definitions in their innermost scope.
    for s in seg.outline.iter().filter(|s| s.kind != SymbolKind::Constructor) {
        let scope = s.parent.and_then(|p| symbol_scope.get(&p).copied()).unwrap_or(0);
        seg.scopes[scope as usize].bindings.push(Binding {
            name: s.name.clone(),
            name_range: s.name_range,
            symbol: Some(s.id),
        });
    }
    local_defs.sort();
    local_defs.dedup();
    let def_names: HashSet<Range> = seg.outline.iter().map(|s| s.name_range).collect();
    let local_scopes = innermost_sorted(&seg.scopes, local_defs.iter().map(|(r, _)| *r));
    for ((r, name), scope) in local_defs.iter().zip(local_scopes) {
        if def_names.contains(r) {
            continue;
        }
        seg.scopes[scope as usize].bindings.push(Binding {
            name: name.clone(),
            name_range: *r,
            symbol: None,
        });
    }

    // Occurrences: identifiers plus every captured name, with roles.
    if opts.occurrences {
        let mut role: HashMap<Range, Role> = HashMap::new();
        for (r, rl, _) in &refs {
            let e = role.entry(*r).or_insert(*rl);
            if rank(*rl) < rank(*e) {
                *e = *rl;
            }
        }
        for imp in &seg.imports {
            for (r, _, _) in idents.iter().filter(|(r, _, _)| imp.range.contains(r)) {
                role.insert(*r, Role::Import);
            }
        }
        let members: HashSet<Range> = idents.iter().filter(|i| i.2.is_some()).map(|i| i.0).collect();
        let qualifiers: HashMap<Range, String> = idents
            .iter()
            .filter_map(|(r, _, q)| q.clone().map(|q| (*r, q)))
            .collect();
        for s in &seg.outline {
            role.insert(s.name_range, Role::Def);
        }
        for (r, _) in &local_defs {
            role.insert(*r, Role::Def);
        }
        let mut all: HashMap<Range, String> = idents.into_iter().map(|(r, s, _)| (r, s)).collect();
        for (r, _, t) in refs {
            all.entry(r).or_insert(t);
        }
        for s in &seg.outline {
            all.entry(s.name_range).or_insert_with(|| s.name.clone());
        }
        let mut occ: Vec<Occurrence> = all
            .into_iter()
            .map(|(r, name)| Occurrence {
                range: r,
                role: role.get(&r).copied(),
                name,
                enclosing: None,
                binding: None,
                qualifier: qualifiers.get(&r).cloned(),
            })
            .collect();
        occ.sort_by_key(|o| o.range);
        enclosing(&seg.outline, &mut occ);
        resolve(&seg.scopes, &mut occ, &members);
        seg.occurrences = occ;
    }
    seg.comments.sort();
    seg.strings.sort();
    // Chunk boundaries while the tree is at hand (RET-030, BP-28): offsets into the blob, tiling it.
    seg.chunks = cerag_chunk::syntax(&ChunkNode(root), src, &cerag_chunk::Sizes::default())
        .into_iter()
        .map(|mut c| {
            if c.start > 0 {
                c.start += base as u32;
            }
            c.end += base as u32;
            c
        })
        .collect();
    Ok(seg)
}

/// A syntax node as the chunker sees it.
struct ChunkNode<'t>(tree_sitter::Node<'t>);

impl cerag_chunk::Node for ChunkNode<'_> {
    fn range(&self) -> (usize, usize) {
        (self.0.start_byte(), self.0.end_byte())
    }
    fn children(&self) -> Vec<Self> {
        let mut c = self.0.walk();
        self.0.children(&mut c).map(ChunkNode).collect()
    }
}

/// Fields that hold what a member is accessed on, across grammars.
const QUALIFIER_FIELDS: [&str; 9] = [
    "package",
    "object",
    "receiver",
    "operand",
    "value",
    "expression",
    "scope",
    "path",
    "argument",
];

/// The node before `n` in one of [`QUALIFIER_FIELDS`] of its parent.
fn qualifier_node<'t>(n: &Node<'t>) -> Option<Node<'t>> {
    let p = n.parent()?;
    QUALIFIER_FIELDS
        .iter()
        .filter_map(|f| p.child_by_field_name(f))
        .find(|c| c.end_byte() <= n.start_byte())
}

/// For an identifier in member position (the field of `a.b`, the method name of a call with a
/// receiver, the name of `Foo::bar`), the text it is accessed on: `Some("")` when that is not a short
/// simple expression. `None` when the identifier is not a member. Members are not looked up in local
/// scopes; the link step resolves them through their qualifier (BP-14).
fn member_qualifier(field: Option<&str>, n: &Node, src: &[u8]) -> Option<String> {
    let clean = |q: String| -> String {
        let simple = q.len() <= 120
            && q.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$' | '\\' | '@'));
        if simple { q } else { String::new() }
    };
    // Swift: `a.b` is (navigation_expression a (navigation_suffix b)); Kotlin: (navigation_expression a b).
    if let Some(p) = n.parent() {
        let receiver = match p.kind() {
            "navigation_suffix" => p.prev_named_sibling(),
            "navigation_expression" => n.prev_named_sibling(),
            _ => None,
        };
        if let Some(q) = receiver {
            return Some(clean(text(src, &q).split_whitespace().collect::<String>()));
        }
    }
    let member = match field {
        Some("attribute" | "property" | "field") => true,
        Some("method" | "name") => qualifier_node(n).is_some(),
        _ => false,
    };
    if !member {
        return None;
    }
    let q = qualifier_node(n)
        .map(|q| text(src, &q).split_whitespace().collect::<String>())
        .unwrap_or_default();
    Some(clean(q))
}

/// The body of a definition: its `body` field, or a child or grandchild of a body kind.
fn find_body<'t>(c: &Compiled, node: &Node<'t>) -> Option<Node<'t>> {
    if let Some(b) = c.body_field.and_then(|f| node.child_by_field_id(f.get())) {
        return Some(b);
    }
    let mut w = node.walk();
    let children: Vec<Node<'t>> = node.named_children(&mut w).collect();
    if let Some(b) = children.iter().find(|ch| c.bodies.contains(&ch.kind_id())) {
        return Some(*b);
    }
    children.iter().find_map(|ch| {
        let mut w2 = ch.walk();
        ch.named_children(&mut w2)
            .find(|g| c.bodies.contains(&g.kind_id()))
    })
}

/// The first comment node between the name and the body, if any.
fn header_comment(node: &Node, after: usize, before: usize) -> Option<usize> {
    let mut w = node.walk();
    let found = node
        .children(&mut w)
        .find(|ch| ch.kind().contains("comment") && ch.start_byte() >= after && ch.start_byte() < before);
    found.map(|ch| ch.start_byte())
}

/// Climbs from a definition to the outermost wrapper that starts on the same line or ends with it,
/// stopping at bodies and the root.
fn doc_anchor(c: &Compiled, node: &Node) -> usize {
    let mut cur = *node;
    while let Some(p) = cur.parent() {
        if p.parent().is_none() || c.bodies.contains(&p.kind_id()) {
            break;
        }
        let same_row = p.start_position().row == cur.start_position().row;
        if !(same_row || p.end_byte() == cur.end_byte()) {
            break;
        }
        cur = p;
    }
    cur.start_byte()
}

/// `*Server`, `&mut Store<T>` and `Store<T>` all give `Store`/`Server`.
fn clean_receiver(s: &str) -> String {
    let s = s
        .trim()
        .trim_start_matches(['*', '&'])
        .trim_start_matches("mut ")
        .trim();
    s.split('<').next().unwrap_or(s).trim().to_string()
}

/// Runs the tags query over `root` (a parse of `src`, which starts at blob byte `base`).
fn tag_matches(
    c: &Compiled,
    lang: &Language,
    root: Node,
    src: &[u8],
    base: usize,
    defs: &mut HashMap<(Range, Range), Def>,
    refs: &mut Vec<(Range, Role, String)>,
) {
    let names = c.tags.capture_names();
    let mut qc = QueryCursor::new();
    let mut matches = qc.matches(&c.tags, root, src);
    while let Some(m) = matches.next() {
        let mut def: Option<(Node, SymbolKind)> = None;
        let mut reference: Option<Role> = None;
        let mut name: Option<Node> = None;
        let mut receiver: Option<String> = None;
        let mut qualified: Option<String> = None;
        for cap in m.captures() {
            let cn = names[cap.index as usize];
            if cn == "name" {
                name = Some(cap.node);
            } else if cn == "receiver" {
                receiver = Some(clean_receiver(text(src, &cap.node)));
            } else if cn == "qualified" {
                qualified = Some(text(src, &cap.node).split_whitespace().collect());
            } else if let Some(k) = cn.strip_prefix("definition.") {
                def = SymbolKind::parse(k).map(|k| (cap.node, k));
            } else if let Some(r) = cn.strip_prefix("reference.") {
                reference = Some(match r {
                    "call" => Role::Call,
                    "impl" => Role::Impl,
                    _ => Role::Ref,
                });
            }
        }
        let Some(name) = name else { continue };
        if let Some((node, kind)) = def {
            let key = (rng(&node, base), rng(&name, base));
            let keep = defs.get(&key).is_none_or(|d| m.pattern_index < d.pattern);
            if keep {
                let body = find_body(c, &node);
                let docstring = if lang.docstrings {
                    body.and_then(|b| python_docstring(src, &b))
                } else {
                    None
                };
                let body_start = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
                let comment_in_header = header_comment(&node, name.end_byte(), body_start).map(|x| x + base);
                defs.insert(
                    key,
                    Def {
                        node: key.0,
                        name: key.1,
                        name_text: text(src, &name).to_string(),
                        kind,
                        pattern: m.pattern_index,
                        body_start: body_start + base,
                        docstring,
                        anchor: (doc_anchor(c, &node) + base) as u32,
                        receiver,
                        qualified,
                        comment_in_header,
                    },
                );
            }
        } else if let Some(role) = reference {
            refs.push((rng(&name, base), role, text(src, &name).to_string()));
        }
    }
}

/// Whether a name range lies at or after `cut` (such a definition is inside the chunk, not cut by it).
fn known_contains_name_in(name: &Range, cut: u32) -> bool {
    name.start >= cut
}

/// Top-level chunks of a file: split before every column-0 line that starts a statement (a letter,
/// `_`, `@`, `#` or `$`), so closing braces and continuation lines stay with what they close.
fn chunks(src: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    for line in src.split_inclusive(|b| *b == b'\n') {
        let starts_statement = line
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'@' | b'#' | b'$'));
        if starts_statement && pos > start {
            out.push((start, pos));
            start = pos;
        }
        pos += line.len();
    }
    if pos > start {
        out.push((start, pos));
    }
    out
}

fn rank(r: Role) -> u8 {
    match r {
        Role::Def => 0,
        Role::Import => 1,
        Role::Call => 2,
        Role::Impl => 3,
        Role::Ref => 4,
    }
}

/// The innermost scope containing each range, for ranges sorted by start. Scopes are in pre-order, so
/// one sweep with a stack answers every query: O(scopes + ranges), not O(scopes × ranges).
fn innermost_sorted(scopes: &[Scope], ranges: impl IntoIterator<Item = Range>) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0;
    for r in ranges {
        while next < scopes.len() && scopes[next].range.start <= r.start {
            while let Some(&top) = stack.last() {
                if scopes[top].range.contains(&scopes[next].range) {
                    break;
                }
                stack.pop();
            }
            stack.push(next);
            next += 1;
        }
        while let Some(&top) = stack.last() {
            if scopes[top].range.contains(&r) {
                break;
            }
            stack.pop();
        }
        out.push(stack.last().map(|&i| i as u32).unwrap_or(0));
    }
    out
}

fn enclosing(outline: &[Symbol], occ: &mut [Occurrence]) {
    let mut stack: Vec<usize> = Vec::new();
    let mut si = 0;
    for o in occ.iter_mut() {
        while si < outline.len() && outline[si].body_range.start <= o.range.start {
            while let Some(&top) = stack.last() {
                if outline[top].body_range.contains(&outline[si].body_range) {
                    break;
                }
                stack.pop();
            }
            stack.push(si);
            si += 1;
        }
        while let Some(&top) = stack.last() {
            if outline[top].body_range.contains(&o.range) {
                break;
            }
            stack.pop();
        }
        o.enclosing = stack.last().map(|&i| outline[i].id);
    }
}

fn resolve(scopes: &[Scope], occ: &mut [Occurrence], members: &HashSet<Range>) {
    let index: Vec<HashMap<&str, u32>> = scopes
        .iter()
        .map(|s| {
            let mut m = HashMap::new();
            for (i, b) in s.bindings.iter().enumerate() {
                m.entry(b.name.as_str()).or_insert(i as u32);
            }
            m
        })
        .collect();
    let inner = innermost_sorted(scopes, occ.iter().map(|o| o.range));
    for (o, start) in occ.iter_mut().zip(inner) {
        if o.role != Some(Role::Def) && members.contains(&o.range) {
            continue;
        }
        let mut s = Some(start);
        while let Some(si) = s {
            if let Some(&b) = index[si as usize].get(o.name.as_str()) {
                o.binding = Some((si, b));
                break;
            }
            s = scopes[si as usize].parent;
        }
    }
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    let t = t.strip_prefix('<').and_then(|x| x.strip_suffix('>')).unwrap_or(t);
    t.trim_matches(|c| c == '"' || c == '\'' || c == '`').to_string()
}

/// The declaration up to its body, whitespace collapsed, at most 240 characters.
fn signature(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]);
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_end_matches(['{', ' ', '=', ';']).to_string();
    if trimmed.chars().count() > 240 {
        trimmed.chars().take(239).collect::<String>() + "…"
    } else {
        trimmed
    }
}

fn visibility(rule: VisibilityRule, prefix: &[u8], name: &str) -> Option<Visibility> {
    match rule {
        VisibilityRule::None => None,
        VisibilityRule::GoExported => Some(if name.starts_with(|c: char| c.is_uppercase()) {
            Visibility::Public
        } else {
            Visibility::Private
        }),
        VisibilityRule::PythonUnderscore => Some(
            if name.starts_with('_') && !(name.starts_with("__") && name.ends_with("__")) {
                Visibility::Private
            } else {
                Visibility::Public
            },
        ),
        VisibilityRule::RustPub => {
            let p = String::from_utf8_lossy(prefix);
            let t = p.trim_start();
            if t.starts_with("pub(") || t.starts_with("pub (") {
                Some(Visibility::Internal)
            } else if t.starts_with("pub") {
                Some(Visibility::Public)
            } else {
                Some(Visibility::Private)
            }
        }
        VisibilityRule::Modifiers => {
            let p = String::from_utf8_lossy(prefix);
            for w in p.split(|c: char| !c.is_alphanumeric() && c != '_') {
                match w {
                    "public" | "export" | "open" => return Some(Visibility::Public),
                    "private" | "fileprivate" => return Some(Visibility::Private),
                    "protected" => return Some(Visibility::Protected),
                    "internal" => return Some(Visibility::Internal),
                    _ => {}
                }
            }
            None
        }
    }
}

/// Comments immediately before `start`: no blank line between them and the definition, and nothing
/// but attributes or decorators in the gap.
fn doc_comment(full: &[u8], comments: &[Range], start: u32) -> Option<String> {
    let gap_ok = |a: usize, b: usize| {
        let gap = String::from_utf8_lossy(&full[a..b]);
        let blank_line = gap
            .split('\n')
            .skip(1)
            .collect::<Vec<_>>()
            .iter()
            .rev()
            .skip(1)
            .any(|l| l.trim().is_empty());
        !blank_line
            && gap.lines().all(|l| {
                let t = l.trim();
                t.is_empty()
                    || t.starts_with("#[")
                    || t.starts_with('@')
                    || (t.starts_with('[') && t.ends_with(']'))
            })
    };
    let i = comments.partition_point(|c| c.end <= start);
    if i == 0 {
        return None;
    }
    let mut j = i;
    let mut end = start as usize;
    while j > 0 && gap_ok(comments[j - 1].end as usize, end) {
        j -= 1;
        end = comments[j].start as usize;
    }
    if j == i {
        return None;
    }
    static MARKERS: OnceLock<Regex> = OnceLock::new();
    let re =
        MARKERS.get_or_init(|| Regex::new(r"^\s*(?:///?!?|/\*\*?!?|\*+/?|#+|--+|;+)\s?").expect("valid"));
    let mut lines = Vec::new();
    for c in &comments[j..i] {
        for l in String::from_utf8_lossy(&full[c.start as usize..c.end as usize]).lines() {
            let l = re.replace(l, "");
            let l = l.trim_end().trim_end_matches("*/").trim_end();
            lines.push(l.to_string());
        }
    }
    let doc = lines.join("\n").trim().to_string();
    if doc.is_empty() {
        None
    } else {
        Some(doc.chars().take(2000).collect())
    }
}

fn python_docstring(src: &[u8], body: &Node) -> Option<String> {
    let first = body.named_child(0)?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let s = first.named_child(0)?;
    if s.kind() != "string" {
        return None;
    }
    let raw = text(src, &s);
    let t = raw.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let t = t
        .trim_start_matches("\"\"\"")
        .trim_start_matches("'''")
        .trim_end_matches("\"\"\"")
        .trim_end_matches("'''");
    let t = t.trim_matches(|c| c == '"' || c == '\'');
    let doc: Vec<&str> = t.lines().map(str::trim).collect();
    let doc = doc.join("\n").trim().to_string();
    if doc.is_empty() {
        None
    } else {
        Some(doc.chars().take(2000).collect())
    }
}
