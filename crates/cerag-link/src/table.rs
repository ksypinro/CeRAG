//! The per-generation link table (GRA-003, GRA-005): columnar nodes and edges, edges sorted by source
//! with a reverse index by destination.

use crate::model::{EdgeKind, NodeKind, Rule, Tier};
use cerag_facts::SymbolKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Format version of a stored [`LinkTable`]. It changes with the table's layout; [`crate::LINK_VERSION`]
/// changes with what the link step computes (and keys its caches).
pub const TABLE_VERSION: u32 = 6;

/// Counts for a link.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkStats {
    /// Files linked.
    pub files: u32,
    /// Symbols.
    pub symbols: u32,
    /// Edges.
    pub edges: u32,
    /// Edges by tier: resolved, candidate.
    pub resolved_edges: u32,
    /// Candidate edges.
    pub candidate_edges: u32,
    /// References and calls considered.
    pub refs: u32,
    /// Resolved to one target.
    pub refs_resolved: u32,
    /// Resolved to a candidate set.
    pub refs_candidate: u32,
    /// Bound to a local or parameter.
    pub refs_local: u32,
    /// To an external module.
    pub refs_external: u32,
    /// Not resolved.
    pub refs_unresolved: u32,
    /// Import cycles found (GRA-030).
    pub import_cycles: u32,
    /// Test files.
    pub test_files: u32,
    /// Test cases.
    pub test_cases: u32,
    /// `TESTS` edges.
    pub tests_edges: u32,
    /// `DOCUMENTS` edges.
    pub docs_edges: u32,
    /// Configuration-key uses by code.
    pub config_uses: u32,
    /// Projects.
    pub projects: u32,
}

/// Columnar nodes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nodes {
    /// Stable keys.
    pub key: Vec<String>,
    /// 0 for files, else 1 + the symbol kind's position in `SymbolKind::ALL`.
    pub kind: Vec<u8>,
    /// File index.
    pub file: Vec<u32>,
    /// Name.
    pub name: Vec<String>,
    /// Qualified name.
    pub qualified: Vec<String>,
    /// 1-based line of the name.
    pub line: Vec<u32>,
}

/// Columnar edges, sorted by (source, kind, destination).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edges {
    /// Source node.
    pub src: Vec<u32>,
    /// Destination node.
    pub dst: Vec<u32>,
    /// Kind, as its position in `EdgeKind::ALL`.
    pub kind: Vec<u8>,
    /// Tier (0 inferred, 1 candidate, 2 resolved, 3 exact).
    pub tier: Vec<u8>,
    /// Evidence file.
    pub file: Vec<u32>,
    /// Evidence byte start.
    pub start: Vec<u32>,
    /// Evidence byte end.
    pub end: Vec<u32>,
    /// Evidence line.
    pub line: Vec<u32>,
    /// The rule that produced the edge, as its position in `Rule::ALL` (GRA-082).
    pub rule: Vec<u8>,
}

/// An import of a module outside the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct External {
    /// Importing file.
    pub file: u32,
    /// The module specifier as written.
    pub specifier: String,
    /// Line of the import.
    pub line: u32,
}

/// An unresolved call site (GRA-031).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unresolved {
    /// Calling node.
    pub src: u32,
    /// Called name.
    pub name: String,
    /// Its qualifier.
    pub qualifier: String,
    /// Why.
    pub reason: String,
    /// File.
    pub file: u32,
    /// Line.
    pub line: u32,
}

/// A definition-use pair for a local or parameter (GRA-034).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flow {
    /// File.
    pub file: u32,
    /// Definition line.
    pub def_line: u32,
    /// Definition byte start.
    pub def_start: u32,
    /// Use line.
    pub use_line: u32,
    /// Use byte start.
    pub use_start: u32,
}

/// The link table of one generation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LinkTable {
    /// Format version.
    pub version: u32,
    /// Extractor recorded on every edge (GRA-003).
    pub extractor: String,
    /// File paths; node `i < files.len()` is file `i`.
    pub files: Vec<String>,
    /// Nodes.
    pub nodes: Nodes,
    /// Edges.
    pub edges: Edges,
    /// `out[n]..out[n + 1]` are node `n`'s outgoing edges.
    pub out: Vec<u32>,
    /// Edge indices sorted by (destination, kind, source).
    pub rev: Vec<u32>,
    /// `inc[n]..inc[n + 1]` index `rev` for node `n`'s incoming edges.
    pub inc: Vec<u32>,
    /// Unresolved call sites.
    pub unresolved: Vec<Unresolved>,
    /// Definition-use pairs.
    pub flows: Vec<Flow>,
    /// Import cycles: each a list of file indices (GRA-030).
    pub cycles: Vec<Vec<u32>>,
    /// Imports of modules outside the repository.
    pub externals: Vec<External>,
    /// Manifest packages (`<manager> <name>`); index 0 is "none".
    pub packages: Vec<String>,
    /// The package of each file, an index into `packages`.
    pub file_package: Vec<u32>,
    /// Test discovery (BP-16).
    pub tests: crate::tests::TestIndex,
    /// Ownership (BP-16).
    pub ownership: crate::owners::Ownership,
    /// Projects, dependencies, build targets, visibility rules, configuration keys (BP-17).
    pub projects: cerag_projects::ProjectGraph,
    /// Configuration keys used by code (`CONFIGURES`, BP-17).
    pub configures: Vec<crate::docs::ConfigUse>,
    /// Importance of files and nodes (ING-051, BP-18).
    pub importance: crate::rank::Importance,
    /// Near-duplicate clusters (ING-052, BP-19).
    pub similar: crate::similar::Similarity,
    /// Repository feature-flag overrides from `.cerag.yaml` (query-time flags read them).
    pub flags: std::collections::BTreeMap<String, bool>,
    /// Counts.
    pub stats: LinkStats,
    #[serde(skip)]
    index: HashMap<String, u32>,
    #[serde(skip)]
    hidden: HashSet<u32>,
    #[serde(skip)]
    precise_extractors: BTreeMap<u32, String>,
}

/// One edge, read from the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeView {
    /// Edge index.
    pub id: u32,
    /// Source node.
    pub src: u32,
    /// Destination node.
    pub dst: u32,
    /// Kind.
    pub kind: EdgeKind,
    /// Tier.
    pub tier: Tier,
    /// Evidence file index.
    pub file: u32,
    /// Evidence line.
    pub line: u32,
    /// Evidence byte range start.
    pub start: u32,
    /// Evidence byte range end.
    pub end: u32,
    /// The rule that produced it.
    pub rule: Rule,
}

/// An edge before assembly: (source, destination, kind, tier, file, start, end, line, rule).
pub(crate) type EdgeRow = (u32, u32, EdgeKind, Tier, u32, u32, u32, u32, Rule);

/// An edge in an independent generation layer, addressed by stable node keys.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LayerEdge {
    /// Source key.
    pub from: String,
    /// Destination key.
    pub to: String,
    /// Relation.
    pub kind: EdgeKind,
    /// Confidence tier.
    pub tier: Tier,
    /// Evidence file path.
    pub path: String,
    /// Evidence range start, in bytes.
    pub start: u32,
    /// Evidence range end, in bytes.
    pub end: u32,
    /// First line of the evidence.
    pub line: u32,
    /// Producing rule.
    pub rule: Rule,
}

/// A named entity added by an independent generation layer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LayerNode {
    /// Stable entity key.
    pub key: String,
    /// Repository file defining the entity.
    pub path: String,
    /// Displayed and qualified name.
    pub name: String,
    /// Line of the definition.
    pub line: u32,
    /// Kind of entity.
    pub kind: SymbolKind,
}

fn tier_code(t: Tier) -> u8 {
    t as u8
}

fn tier_of(c: u8) -> Tier {
    [Tier::Inferred, Tier::Candidate, Tier::Resolved, Tier::Exact][c.min(3) as usize]
}

/// Encodes a node kind.
pub fn node_kind_code(k: NodeKind) -> u8 {
    match k {
        NodeKind::File => 0,
        NodeKind::Symbol(s) => 1 + SymbolKind::ALL.iter().position(|(x, _)| *x == s).unwrap_or(0) as u8,
    }
}

impl LinkTable {
    /// Builds the indexes that are not stored (call after decoding).
    pub fn with_index(mut self) -> Self {
        self.index = self
            .nodes
            .key
            .iter()
            .enumerate()
            .map(|(i, k)| (k.clone(), i as u32))
            .collect();
        let exact_sites: HashSet<_> = self
            .edges
            .tier
            .iter()
            .enumerate()
            .filter(|&(_, tier)| *tier == tier_code(Tier::Exact))
            .map(|(i, _)| self.edge(i as u32))
            .filter(|e| e.rule.evidence_extractor().is_none())
            .map(site)
            .collect();
        if !exact_sites.is_empty() {
            self.hidden = (0..self.edges.src.len() as u32)
                .filter(|&i| {
                    let e = self.edge(i);
                    e.tier < Tier::Exact
                        && e.rule.evidence_extractor().is_none()
                        && exact_sites.contains(&site(e))
                })
                .collect();
        } else {
            self.hidden.clear();
        }
        self
    }

    /// Number of nodes.
    pub fn len(&self) -> usize {
        self.nodes.key.len()
    }

    /// Whether the table has no nodes.
    pub fn is_empty(&self) -> bool {
        self.nodes.key.is_empty()
    }

    /// A node by key.
    pub fn find(&self, key: &str) -> Option<u32> {
        self.index.get(key).copied()
    }

    /// Nodes whose name or qualified name equals `name`.
    pub fn find_name(&self, name: &str) -> Vec<u32> {
        (0..self.len() as u32)
            .filter(|&i| self.nodes.name[i as usize] == name || self.nodes.qualified[i as usize] == name)
            .collect()
    }

    /// A node's kind.
    pub fn node_kind(&self, n: u32) -> NodeKind {
        match self.nodes.kind[n as usize] {
            0 => NodeKind::File,
            k => NodeKind::Symbol(SymbolKind::ALL[(k - 1) as usize].0),
        }
    }

    /// A node's path.
    pub fn node_path(&self, n: u32) -> &str {
        &self.files[self.nodes.file[n as usize] as usize]
    }

    /// The owners of a file and the rule that names them (`CODEOWNERS` or `OWNERS`).
    pub fn owners_of(&self, file: u32) -> Option<(&crate::owners::OwnerRule, Vec<&str>)> {
        self.ownership.of(file)
    }

    /// The project of a file (GRA-072): its name in the project graph, or, for tables without one, the
    /// manifest package (`<manager> <name>`); empty when none.
    pub fn file_project(&self, file: u32) -> &str {
        if !self.projects.projects.is_empty() {
            return self
                .files
                .get(file as usize)
                .and_then(|p| self.projects.project_of(p))
                .map(|p| self.projects.projects[p as usize].name.as_str())
                .unwrap_or("");
        }
        self.file_package
            .get(file as usize)
            .and_then(|&p| self.packages.get(p as usize))
            .map(String::as_str)
            .unwrap_or("")
    }

    /// A repository flag: its `.cerag.yaml` override, else its registered default.
    pub fn flag(&self, name: &str) -> bool {
        self.flags
            .get(name)
            .copied()
            .unwrap_or_else(|| cerag_core_flag_default(name))
    }

    /// The project index of a file, in [`Self::projects`].
    pub fn project_index(&self, file: u32) -> Option<u32> {
        self.files
            .get(file as usize)
            .and_then(|p| self.projects.project_of(p))
    }

    /// One edge.
    pub fn edge(&self, e: u32) -> EdgeView {
        let i = e as usize;
        EdgeView {
            id: e,
            src: self.edges.src[i],
            dst: self.edges.dst[i],
            kind: EdgeKind::ALL[self.edges.kind[i] as usize],
            tier: tier_of(self.edges.tier[i]),
            file: self.edges.file[i],
            line: self.edges.line[i],
            start: self.edges.start[i],
            end: self.edges.end[i],
            rule: Rule::from_code(self.edges.rule.get(i).copied().unwrap_or(0)),
        }
    }

    /// Sets the SCIP tool and version for each file with exact evidence.
    pub fn set_precise_extractors(&mut self, extractors: BTreeMap<u32, String>) {
        self.precise_extractors = extractors;
    }

    /// The extractor that produced this edge.
    pub fn edge_extractor(&self, e: EdgeView) -> &str {
        if let Some(extractor) = e.rule.evidence_extractor() {
            return extractor;
        }
        if e.tier == Tier::Exact
            && let Some(tool) = self.precise_extractors.get(&e.file)
        {
            return tool;
        }
        &self.extractor
    }

    /// A node's visible outgoing edges.
    pub fn out_edges(&self, n: u32) -> impl Iterator<Item = EdgeView> + '_ {
        self.out_edges_with_hidden(n, false)
    }

    /// A node's outgoing edges, optionally including lower-tier alternatives at exact sites.
    pub fn out_edges_with_hidden(&self, n: u32, show_hidden: bool) -> impl Iterator<Item = EdgeView> + '_ {
        let (a, b) = (self.out[n as usize], self.out[n as usize + 1]);
        (a..b)
            .filter(move |e| show_hidden || !self.hidden.contains(e))
            .map(move |e| self.edge(e))
    }

    /// A node's visible incoming edges.
    pub fn in_edges(&self, n: u32) -> impl Iterator<Item = EdgeView> + '_ {
        self.in_edges_with_hidden(n, false)
    }

    /// A node's incoming edges, optionally including lower-tier alternatives at exact sites.
    pub fn in_edges_with_hidden(&self, n: u32, show_hidden: bool) -> impl Iterator<Item = EdgeView> + '_ {
        let (a, b) = (self.inc[n as usize], self.inc[n as usize + 1]);
        (a..b)
            .map(|i| self.rev[i as usize])
            .filter(move |e| show_hidden || !self.hidden.contains(e))
            .map(move |e| self.edge(e))
    }

    /// Adds indexed entities while keeping existing node keys and per-file identities.
    pub fn with_entities(mut self, entities: &[LayerNode]) -> Self {
        fn insert<T>(column: &mut Vec<T>, at: usize, values: impl IntoIterator<Item = T>) {
            column.splice(at..at, values);
        }
        let missing: std::collections::BTreeSet<_> = entities
            .iter()
            .map(|e| &e.path)
            .filter(|p| self.find(&crate::model::file_key(p)).is_none())
            .collect();
        let old_files = self.files.len();
        let shift = missing.len();
        let remap = |n: u32| {
            if n >= old_files as u32 {
                n + shift as u32
            } else {
                n
            }
        };
        let prior: Vec<EdgeRow> = (0..self.edges.src.len() as u32)
            .map(|i| {
                let e = self.edge(i);
                (
                    remap(e.src),
                    remap(e.dst),
                    e.kind,
                    e.tier,
                    e.file,
                    e.start,
                    e.end,
                    e.line,
                    e.rule,
                )
            })
            .collect();
        if shift > 0 {
            insert(
                &mut self.nodes.key,
                old_files,
                missing.iter().map(|p| crate::model::file_key(p)),
            );
            insert(&mut self.nodes.kind, old_files, std::iter::repeat_n(0, shift));
            insert(
                &mut self.nodes.file,
                old_files,
                (old_files as u32)..((old_files + shift) as u32),
            );
            insert(
                &mut self.nodes.name,
                old_files,
                missing
                    .iter()
                    .map(|p| p.rsplit('/').next().unwrap_or(p).to_string()),
            );
            insert(
                &mut self.nodes.qualified,
                old_files,
                missing.iter().map(|p| p.to_string()),
            );
            insert(&mut self.nodes.line, old_files, std::iter::repeat_n(0, shift));
            self.files.extend(missing.into_iter().cloned());
            self.file_package.resize(self.files.len(), 0);
            self.tests.file_test.resize(self.files.len(), 0);
            self.importance.file.resize(self.files.len(), 1.0);
            if self.importance.node.len() >= old_files {
                insert(
                    &mut self.importance.node,
                    old_files,
                    std::iter::repeat_n(1.0, shift),
                );
            }
            for node in &mut self.tests.cases {
                *node = remap(*node);
            }
            for edge in &mut self.unresolved {
                edge.src = remap(edge.src);
            }
            for use_ in &mut self.configures {
                use_.node = remap(use_.node);
            }
            for cluster in &mut self.similar.clusters {
                for node in cluster {
                    *node = remap(*node);
                }
            }
            for (node, _) in &mut self.similar.of {
                *node = remap(*node);
            }
        }
        let files: BTreeMap<_, _> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, p)| (p, i as u32))
            .collect();
        let mut keys: HashSet<_> = self.nodes.key.iter().cloned().collect();
        for entity in entities {
            if keys.insert(entity.key.clone()) {
                self.nodes.key.push(entity.key.clone());
                self.nodes.file.push(files[&entity.path]);
                self.nodes.name.push(entity.name.clone());
                self.nodes.qualified.push(entity.name.clone());
                self.nodes.line.push(entity.line);
                self.nodes
                    .kind
                    .push(node_kind_code(NodeKind::Symbol(entity.kind)));
            }
        }
        self.importance.node.resize(self.nodes.key.len(), 1.0);
        self.stats.files = self.files.len() as u32;
        self.stats.symbols = (self.nodes.key.len() - self.files.len()) as u32;
        self.set_edges(prior);
        self.with_index()
    }

    /// Adds a generation layer without shadowing syntactic or precise evidence.
    pub fn with_layer(self, evidence: &[LayerEdge]) -> Self {
        let rows = evidence
            .iter()
            .filter_map(|e| {
                let src = self.find(&e.from)?;
                let dst = self.find(&e.to)?;
                let file = self.find(&crate::model::file_key(&e.path))?;
                Some((src, dst, e.kind, e.tier, file, e.start, e.end, e.line, e.rule))
            })
            .collect();
        self.extend_exact(rows)
    }

    pub(crate) fn extend_exact(mut self, mut exact: Vec<EdgeRow>) -> Self {
        exact.extend((0..self.edges.src.len() as u32).map(|i| {
            let e = self.edge(i);
            (
                e.src, e.dst, e.kind, e.tier, e.file, e.start, e.end, e.line, e.rule,
            )
        }));
        self.set_edges(exact);
        self.with_index()
    }

    /// Assembles a table from nodes and unsorted edges.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn assemble(
        extractor: String,
        files: Vec<String>,
        nodes: Nodes,
        edges: Vec<EdgeRow>,
        unresolved: Vec<Unresolved>,
        flows: Vec<Flow>,
        externals: Vec<External>,
        projects: Vec<String>,
        stats: LinkStats,
    ) -> Self {
        let mut t = LinkTable {
            version: TABLE_VERSION,
            extractor,
            files,
            nodes,
            edges: Default::default(),
            out: Vec::new(),
            rev: Vec::new(),
            inc: Vec::new(),
            unresolved,
            flows,
            cycles: Vec::new(),
            externals,
            packages: Vec::new(),
            file_package: Vec::new(),
            tests: Default::default(),
            ownership: Default::default(),
            projects: Default::default(),
            configures: Vec::new(),
            importance: Default::default(),
            similar: Default::default(),
            flags: Default::default(),
            stats,
            index: HashMap::new(),
            hidden: HashSet::new(),
            precise_extractors: BTreeMap::new(),
        };
        let mut packages = vec![String::new()];
        for p in &projects {
            if !packages.contains(p) {
                packages.push(p.clone());
            }
        }
        t.file_package = projects
            .iter()
            .map(|p| packages.iter().position(|x| x == p).unwrap_or(0) as u32)
            .collect();
        t.packages = packages;
        t.set_edges(edges);
        t.cycles = crate::traverse::import_cycles(&t);
        t.stats.import_cycles = t.cycles.len() as u32;
        t.with_index()
    }
    fn set_edges(&mut self, mut edges: Vec<EdgeRow>) {
        edges.sort_by_key(|e| {
            (
                e.0,
                e.2,
                e.1,
                e.4,
                e.5,
                e.3 == Tier::Exact,
                e.8.evidence_extractor().map(|_| e.8),
                if e.8 == Rule::Coverage { e.6 } else { 0 },
            )
        });
        edges.dedup_by_key(|e| {
            (
                e.0,
                e.1,
                e.2,
                e.4,
                e.5,
                e.3 == Tier::Exact,
                e.8.evidence_extractor().map(|_| e.8),
                if e.8 == Rule::Coverage { e.6 } else { 0 },
            )
        });
        let n = self.nodes.key.len();
        let mut cols = Edges::default();
        let mut out = vec![0u32; n + 1];
        for e in &edges {
            out[e.0 as usize + 1] += 1;
            cols.src.push(e.0);
            cols.dst.push(e.1);
            cols.kind
                .push(EdgeKind::ALL.iter().position(|k| *k == e.2).unwrap_or(0) as u8);
            cols.tier.push(tier_code(e.3));
            cols.file.push(e.4);
            cols.start.push(e.5);
            cols.end.push(e.6);
            cols.line.push(e.7);
            cols.rule.push(e.8.code());
        }
        for i in 0..n {
            out[i + 1] += out[i];
        }
        let mut rev: Vec<u32> = (0..edges.len() as u32).collect();
        rev.sort_by_key(|&e| (cols.dst[e as usize], cols.kind[e as usize], cols.src[e as usize]));
        let mut inc = vec![0u32; n + 1];
        for &e in &rev {
            inc[cols.dst[e as usize] as usize + 1] += 1;
        }
        for i in 0..n {
            inc[i + 1] += inc[i];
        }
        self.stats.edges = edges.len() as u32;
        self.stats.resolved_edges = cols
            .tier
            .iter()
            .filter(|&&t| t == tier_code(Tier::Resolved))
            .count() as u32;
        self.stats.candidate_edges = cols
            .tier
            .iter()
            .filter(|&&t| t == tier_code(Tier::Candidate))
            .count() as u32;
        self.edges = cols;
        self.out = out;
        self.rev = rev;
        self.inc = inc;
    }
}

fn site(e: EdgeView) -> (u32, u32, u8) {
    let class = match e.kind {
        EdgeKind::Defines => 0,
        EdgeKind::Contains => 5,
        EdgeKind::References | EdgeKind::Calls | EdgeKind::Instantiates => 1,
        EdgeKind::Imports => 6,
        EdgeKind::Extends | EdgeKind::Implements | EdgeKind::Overrides => 2,
        EdgeKind::Tests => 3,
        EdgeKind::Documents => 4,
        EdgeKind::Covers
        | EdgeKind::Service
        | EdgeKind::TestSupport
        | EdgeKind::Configures
        | EdgeKind::DataStore
        | EdgeKind::Binding
        | EdgeKind::FlowsTo
        | EdgeKind::Taints => 5,
    };
    (e.file, e.start, class)
}

fn cerag_core_flag_default(name: &str) -> bool {
    cerag_core::flags::spec(name).map(|s| s.default).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_reference_does_not_shadow_a_syntactic_import() {
        let mut nodes = Nodes::default();
        for name in ["source", "original", "exact"] {
            nodes.key.push(name.into());
            nodes.kind.push(0);
            nodes.file.push(0);
            nodes.name.push(name.into());
            nodes.qualified.push(name.into());
            nodes.line.push(1);
        }
        let assemble = |kind| {
            LinkTable::assemble(
                "fixture".into(),
                vec!["source.py".into()],
                nodes.clone(),
                vec![
                    (0, 1, EdgeKind::Imports, Tier::Resolved, 0, 0, 2, 1, Rule::Import),
                    (0, 2, kind, Tier::Exact, 0, 0, 2, 1, Rule::Scip),
                ],
                vec![],
                vec![],
                vec![],
                vec![],
                LinkStats::default(),
            )
        };
        assert_eq!(assemble(EdgeKind::References).out_edges(0).count(), 2);
        let graph = assemble(EdgeKind::Imports);
        assert_eq!(graph.out_edges(0).count(), 1);
        assert_eq!(graph.out_edges_with_hidden(0, true).count(), 2);
    }

    #[test]
    fn observed_calls_coexist_with_other_evidence_at_the_same_site() {
        let mut nodes = Nodes::default();
        for name in ["file source.py", "syntactic", "scip", "observed"] {
            nodes.key.push(name.into());
            nodes.kind.push(0);
            nodes.file.push(0);
            nodes.name.push(name.into());
            nodes.qualified.push(name.into());
            nodes.line.push(1);
        }
        let site = |dst, tier, rule| (0, dst, EdgeKind::Calls, tier, 0, 3, 5, 1, rule);
        let table = LinkTable::assemble(
            "fixture".into(),
            vec!["source.py".into()],
            nodes,
            vec![
                site(1, Tier::Resolved, Rule::SameFile),
                site(2, Tier::Exact, Rule::Scip),
                (0, 1, EdgeKind::Calls, Tier::Resolved, 0, 8, 11, 2, Rule::SameFile),
            ],
            vec![],
            vec![],
            vec![],
            vec![],
            LinkStats::default(),
        );
        let table = table.extend_exact(vec![
            site(1, Tier::Exact, Rule::Observed),
            site(2, Tier::Exact, Rule::Observed),
            site(3, Tier::Exact, Rule::Observed),
            (0, 1, EdgeKind::Calls, Tier::Exact, 0, 8, 11, 2, Rule::Observed),
        ]);
        let all = table.out_edges_with_hidden(0, true).collect::<Vec<_>>();
        assert_eq!(all.len(), 7);
        assert_eq!(table.out_edges(0).count(), 6);
        assert_eq!(all.iter().filter(|e| e.rule == Rule::Observed).count(), 4);
        assert!(
            table
                .out_edges(0)
                .any(|e| e.rule == Rule::SameFile && e.line == 2)
        );
    }
}
