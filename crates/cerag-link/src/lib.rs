//! The link step: symbol table, module resolvers, link tables and graph traversal (BP-14).
//!
//! The link step turns per-file facts (BP-08) into a graph of definitions, references, calls, imports
//! and type hierarchy, with a precision tier on every edge (GRA-010), and keeps it incremental:
//!
//! 1. **Summaries** ([`summary`]): what other files can see of each file, with an interface hash per
//!    symbol. Cached in the segment store under the facts key.
//! 2. **Symbol table** ([`symtab`]) over every summary, plus the module resolvers ([`modules`]).
//! 3. **Hierarchy pass**: each type's declared supertypes, from class headers.
//! 4. **Resolution** ([`resolve`]), per file. Results are cached with the queries they made and the
//!    answers they got. A cached result is reused while the file's facts are unchanged and every query
//!    still has the same answer, so a body-only edit re-resolves only the edited file (INC-011, INC-092).
//! 5. **Link table** ([`table`]): columnar, per generation, with a reverse index; [`traverse`] walks it.
//! 6. **Global passes** over the table: tests, documentation, ownership, importance ([`rank`]) and
//!    near-duplicate clusters ([`similar`]).

pub mod accuracy;
pub mod callsites;
pub mod communities;
pub mod docs;
pub mod export;
pub mod model;
pub mod modules;
pub mod owners;
pub mod precise;
pub mod rank;
pub mod resolve;
pub mod sarif;
pub mod scip;
pub mod similar;
pub mod stats;
pub mod summary;
pub mod symtab;
pub mod table;
pub mod taint;
pub mod tests;
pub mod traverse;

pub use model::{EdgeKind, Evidence, LINK_VERSION, NodeKind, Tier};
pub use modules::{Family, ModuleIndex, is_manifest};
pub use table::{LinkStats, LinkTable};

use cerag_cas::{SegmentKey, SegmentStore};
use cerag_facts::{FactSegment, ParseStatus, Precision};
use resolve::{FileLinks, Resolver};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};
use summary::{FileSummary, summarise};
use symtab::{Ctx, Query, SymbolTable};
use table::{EdgeRow, External, Flow, Nodes, Unresolved, node_kind_code};

/// A file to link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInput {
    /// Path.
    pub path: String,
    /// Key of its facts segment.
    pub facts: SegmentKey,
    /// The classifier marked it as a test (BP-07); path conventions are applied as well.
    pub test: bool,
}

/// Errors.
#[derive(Debug)]
pub enum LinkError {
    /// The segment store failed.
    Store(cerag_cas::CasError),
    /// A facts segment is missing.
    MissingFacts(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Store(e) => write!(f, "segment store: {e}"),
            LinkError::MissingFacts(p) => write!(f, "facts segment missing for {p}"),
        }
    }
}

impl std::error::Error for LinkError {}

impl From<cerag_cas::CasError> for LinkError {
    fn from(e: cerag_cas::CasError) -> Self {
        LinkError::Store(e)
    }
}

/// What a link did.
#[derive(Debug, Clone)]
pub struct LinkReport {
    /// The table.
    pub table: LinkTable,
    /// Files whose references were resolved (cache misses).
    pub resolved_files: u32,
    /// Files whose cached resolution was reused.
    pub reused_files: u32,
    /// Summaries built (the rest came from the cache).
    pub summaries_built: u32,
    /// The cache segments this link used (summaries and memos): kept alive by the generation so that
    /// garbage collection does not make the next link a full one.
    pub cache: Vec<SegmentKey>,
    /// Time taken.
    pub elapsed: Duration,
}

/// A cached file resolution with the queries it depends on.
#[derive(Debug, Serialize, Deserialize)]
struct Memo {
    deps: Vec<(Query, u64)>,
    links: FileLinks,
}

fn summary_key(input: &FileInput, pkg: &summary::PackageId) -> SegmentKey {
    let pkg = format!("{}|{}|{}|{}", pkg.manager, pkg.name, pkg.version, pkg.root);
    SegmentKey::of_content(
        "cerag-link summary v1",
        &[
            input.path.as_bytes(),
            b"\0",
            &input.facts.0,
            pkg.as_bytes(),
            &LINK_VERSION.to_le_bytes(),
        ]
        .concat(),
    )
}

fn memo_key(input: &FileInput, manifest_hash: u64) -> SegmentKey {
    SegmentKey::of_content(
        "cerag-link memo v1",
        &[
            input.path.as_bytes(),
            b"\0",
            &input.facts.0,
            &manifest_hash.to_le_bytes(),
            &LINK_VERSION.to_le_bytes(),
        ]
        .concat(),
    )
}

fn empty_facts(language: &str) -> FactSegment {
    FactSegment {
        version: cerag_facts::FACTS_VERSION,
        language: language.to_string(),
        tier: 0,
        extractor: String::new(),
        precision: Precision::Syntax,
        outline: Vec::new(),
        occurrences: Vec::new(),
        imports: Vec::new(),
        scopes: Vec::new(),
        comments: Vec::new(),
        strings: Vec::new(),
        regions: Vec::new(),
        parse_status: ParseStatus::default(),
        line_table: vec![0],
        licence: None,
        sections: Vec::new(),
        links: Vec::new(),
        keys: Vec::new(),
        fingerprints: Vec::new(),
        chunks: Vec::new(),
    }
}

fn parallel<T: Send, R: Send>(items: Vec<T>, threads: usize, f: impl Fn(T) -> R + Sync) -> Vec<R> {
    let threads = threads.max(1);
    if threads == 1 || items.len() < 64 {
        return items.into_iter().map(f).collect();
    }
    let chunk = items.len().div_ceil(threads);
    let mut parts: Vec<Vec<T>> = Vec::new();
    let mut items = items;
    while !items.is_empty() {
        let rest = items.split_off(chunk.min(items.len()));
        parts.push(items);
        items = rest;
    }
    std::thread::scope(|s| {
        let handles: Vec<_> = parts
            .into_iter()
            .map(|p| {
                let f = &f;
                s.spawn(move || p.into_iter().map(f).collect::<Vec<R>>())
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("link worker panicked"))
            .collect()
    })
}

/// Links a generation's files. `manifests` holds the content of manifest files ([`is_manifest`]);
/// `projects` is the generation's project graph (BP-17), stored with the table.
pub fn link<S: SegmentStore>(
    store: &S,
    inputs: &[FileInput],
    manifests: &BTreeMap<String, Vec<u8>>,
    project_graph: &cerag_projects::ProjectGraph,
) -> Result<LinkReport, LinkError> {
    let started = Instant::now();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let modules = ModuleIndex::new(inputs.iter().map(|i| i.path.as_str()), manifests);
    // 1. Summaries.
    let summaries = parallel(
        inputs.to_vec(),
        threads,
        |input| -> Result<(FileSummary, bool, SegmentKey), LinkError> {
            // The family needs the language, which needs the facts; the package needs the family. Try the
            // likely families' keys first, from the extension, to avoid loading facts on a cache hit.
            let ext_family = match input.path.rsplit('.').next().unwrap_or("") {
                "py" | "pyi" => Family::Python,
                "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Family::Js,
                "go" => Family::Go,
                "rs" => Family::Rust,
                "java" | "kt" | "kts" => Family::Jvm,
                "cs" => Family::CSharp,
                "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Family::C,
                _ => Family::Other,
            };
            let pkg = modules.package_of(&input.path, ext_family);
            let key = summary_key(&input, &pkg);
            if let Some(s) = store.get::<FileSummary>(&key)? {
                return Ok((s, false, key));
            }
            let facts: FactSegment = store
                .get(&input.facts)?
                .ok_or_else(|| LinkError::MissingFacts(input.path.clone()))?;
            let s = summarise(&input.path, &facts, &pkg);
            store.put(&key, &s)?;
            Ok((s, true, key))
        },
    );
    let mut files = Vec::with_capacity(summaries.len());
    let mut summaries_built = 0;
    let mut cache = Vec::with_capacity(inputs.len() * 2);
    for r in summaries {
        let (s, built, key) = r?;
        summaries_built += built as u32;
        files.push(s);
        cache.push(key);
    }
    let facts_of: HashMap<String, SegmentKey> = inputs.iter().map(|i| (i.path.clone(), i.facts)).collect();
    let mut table = SymbolTable::new(files, modules);
    // 2. Hierarchy pass.
    let mut supers = HashMap::new();
    {
        let ctx = Ctx::new(&table);
        for fi in 0..table.files.len() as u32 {
            if table.files[fi as usize].syms.iter().all(|s| s.supers.is_empty()) {
                continue;
            }
            let empty = empty_facts(&table.files[fi as usize].language);
            let r = Resolver::new(&ctx, fi, &empty);
            for (ty, sups) in r.supertypes() {
                supers.insert(ty, sups);
            }
        }
    }
    table.set_hierarchy(supers);
    // 3. Nodes: every file and every symbol, known from the summaries before resolution.
    let mut nodes = Nodes::default();
    let paths: Vec<String> = table.files.iter().map(|f| f.path.clone()).collect();
    for (fi, f) in table.files.iter().enumerate() {
        nodes.key.push(f.key());
        nodes.kind.push(0);
        nodes.file.push(fi as u32);
        nodes
            .name
            .push(f.path.rsplit('/').next().unwrap_or(&f.path).to_string());
        nodes.qualified.push(f.path.clone());
        nodes.line.push(1);
    }
    for (fi, f) in table.files.iter().enumerate() {
        for s in &f.syms {
            nodes.key.push(s.key.clone());
            nodes.kind.push(node_kind_code(NodeKind::Symbol(s.kind)));
            nodes.file.push(fi as u32);
            nodes.name.push(s.name.clone());
            nodes.qualified.push(s.qualified.clone());
            nodes.line.push(s.at.line);
        }
    }
    let index: HashMap<&str, u32> = nodes
        .key
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i as u32))
        .collect();
    // 4. Resolution, memoised with early cutoff. Each worker turns its file's result into compact rows
    // at once, so per-file results (with their key strings) never accumulate in memory.
    let manifest_hash = table.modules.manifest_hash;
    let jobs: Vec<u32> = (0..table.files.len() as u32).collect();
    type Rows = (Vec<EdgeRow>, Vec<Unresolved>, Vec<Flow>, Vec<External>);
    let rows = |fi: u32, l: &FileLinks| -> Rows {
        let ids: Vec<Option<u32>> = l.keys.iter().map(|k| index.get(k.as_str()).copied()).collect();
        let edges = l
            .edges
            .iter()
            .filter_map(|e| {
                let (s, d) = (ids[e.src as usize]?, ids[e.dst as usize]?);
                Some((
                    s,
                    d,
                    e.kind,
                    e.tier,
                    fi,
                    e.at.range.start,
                    e.at.range.end,
                    e.at.line,
                    e.rule,
                ))
            })
            .collect();
        let unresolved = l
            .unresolved
            .iter()
            .filter_map(|u| {
                Some(Unresolved {
                    src: ids[u.src as usize]?,
                    name: u.name.clone(),
                    qualifier: u.qualifier.clone(),
                    reason: u.reason.clone(),
                    file: fi,
                    line: u.at.line,
                })
            })
            .collect();
        let flows = l
            .flows
            .iter()
            .map(|(d, u)| Flow {
                file: fi,
                def_line: d.line,
                def_start: d.range.start,
                use_line: u.line,
                use_start: u.range.start,
            })
            .collect();
        let externals = l
            .externals
            .iter()
            .map(|(spec, at)| External {
                file: fi,
                specifier: spec.clone(),
                line: at.line,
            })
            .collect();
        (edges, unresolved, flows, externals)
    };
    type Out = (Rows, resolve::ResolveStats, bool, SegmentKey);
    let results = parallel(jobs, threads, |fi| -> Result<Out, LinkError> {
        let path = &table.files[fi as usize].path;
        let input = FileInput {
            path: path.clone(),
            facts: facts_of[path],
            test: false,
        };
        let mk = memo_key(&input, manifest_hash);
        if let Some(m) = store.get::<Memo>(&mk)?
            && table.still_valid(&m.deps)
        {
            return Ok((rows(fi, &m.links), m.links.stats, false, mk));
        }
        let facts: FactSegment = store
            .get(&input.facts)?
            .ok_or_else(|| LinkError::MissingFacts(path.clone()))?;
        let ctx = Ctx::new(&table);
        let links = Resolver::new(&ctx, fi, &facts).run();
        let memo = Memo {
            deps: ctx.into_deps(),
            links,
        };
        // A changed answer means a new memo under the same key; the store keeps the first write, so the
        // memo is replaced by deleting it first.
        store.delete(&mk)?;
        store.put(&mk, &memo)?;
        Ok((rows(fi, &memo.links), memo.links.stats, true, mk))
    });
    let (mut resolved_files, mut reused_files) = (0, 0);
    let mut edges = Vec::new();
    let mut unresolved = Vec::new();
    let mut flows = Vec::new();
    let mut externals = Vec::new();
    let mut stats = LinkStats {
        files: table.files.len() as u32,
        symbols: (nodes.key.len() - table.files.len()) as u32,
        ..LinkStats::default()
    };
    for r in results {
        let ((e, u, f, x), st, fresh, mk) = r?;
        cache.push(mk);
        if fresh {
            resolved_files += 1;
        } else {
            reused_files += 1;
        }
        stats.refs += st.refs;
        stats.refs_resolved += st.resolved;
        stats.refs_candidate += st.candidate;
        stats.refs_local += st.local;
        stats.refs_external += st.external;
        stats.refs_unresolved += st.unresolved;
        edges.extend(e);
        unresolved.extend(u);
        flows.extend(f);
        externals.extend(x);
    }
    drop(index);
    // 5. Tests (GRA-050): from the summaries and the resolved edges.
    let flagged_of: HashMap<&str, bool> = inputs.iter().map(|i| (i.path.as_str(), i.test)).collect();
    let flagged: Vec<bool> = table
        .files
        .iter()
        .map(|f| flagged_of.get(f.path.as_str()).copied().unwrap_or(false))
        .collect();
    let (test_index, test_edges) = tests::derive(&table.files, &flagged, &nodes.file, &edges);
    stats.test_files = test_index.file_test.iter().filter(|&&k| k > 0).count() as u32;
    stats.test_cases = test_index.cases.len() as u32;
    stats.tests_edges = test_edges.len() as u32;
    edges.extend(test_edges);
    // 6. Documentation links and configuration-key uses (BP-17).
    let config_keys: std::collections::HashSet<&str> =
        project_graph.config_keys.iter().map(|k| k.key.as_str()).collect();
    let (doc_edges, configures) = docs::derive(&table.files, &config_keys);
    stats.docs_edges = doc_edges.len() as u32;
    stats.config_uses = configures.len() as u32;
    stats.projects = project_graph.projects.len() as u32;
    edges.extend(doc_edges);
    let projects: Vec<String> = table.files.iter().map(|f| f.project.clone()).collect();
    let mut t = LinkTable::assemble(
        model::extractor(),
        paths,
        nodes,
        edges,
        unresolved,
        flows,
        externals,
        projects,
        stats,
    );
    t.tests = test_index;
    // 7. Ownership (ING-042).
    t.ownership = owners::evaluate(&t.files, manifests);
    t.projects = project_graph.clone();
    t.configures = configures;
    // 8. Importance (ING-051).
    let rank_started = Instant::now();
    t.importance = rank::compute(&t);
    tracing::debug!(
        elapsed_ms = rank_started.elapsed().as_millis() as u64,
        rounds = ?t.importance.rounds,
        "importance"
    );
    // 9. Near-duplicate clusters (ING-052).
    let similar_started = Instant::now();
    t.similar = similar::cluster(&table.files);
    tracing::debug!(
        elapsed_ms = similar_started.elapsed().as_millis() as u64,
        fingerprinted = t.similar.fingerprinted,
        clusters = t.similar.clusters.len(),
        "near-duplicate clusters"
    );
    Ok(LinkReport {
        table: t,
        resolved_files,
        reused_files,
        summaries_built,
        cache,
        elapsed: started.elapsed(),
    })
}

/// Stores a link table and returns its key (content-addressed).
pub fn store_table<S: SegmentStore>(store: &S, t: &LinkTable) -> Result<SegmentKey, LinkError> {
    let bytes = cerag_cas::payload(t)?;
    let key = SegmentKey::of_content("cerag-link table v1", &bytes);
    store.put(&key, t)?;
    Ok(key)
}

/// Loads a link table.
///
/// A table written by an older link step does not decode; it reads as no table, so callers ask for a
/// new index instead of failing.
pub fn load_table<S: SegmentStore>(store: &S, key: &SegmentKey) -> Result<Option<LinkTable>, LinkError> {
    match store.get::<LinkTable>(key) {
        Ok(t) => Ok(t
            .map(LinkTable::with_index)
            .filter(|t| t.version == table::TABLE_VERSION)),
        Err(cerag_cas::CasError::Codec(_)) => Ok(None),
        Err(e) => Err(e.into()),
    }
}
