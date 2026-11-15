//! Stages 1 to 4: seeds, expansion along graph edges, deduplication and scoring (CTX-010 to CTX-023).

use crate::rules::{Edge, Render, Rules, SeedKind};
use crate::{Category, Level, Request, SeedTarget, Source, TaskClass, cite};
use cerag_facts::{FactSegment, SymbolKind};
use cerag_link::{EdgeKind, LinkTable, NodeKind, Tier};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Most targets of one use site for its candidate-tier edges to be followed (CTX-012).
const MAX_CANDIDATES_PER_SITE: usize = 3;

/// Relevance kept by an item reached through a candidate-tier edge (a name match).
const CANDIDATE_PENALTY: f64 = 0.3;

/// A candidate's identity: a node (file or symbol), or lines of a file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// A link-table node.
    Node(u32),
    /// Lines of a file: path, first line, last line.
    Lines(String, u32, u32),
}

/// What a candidate shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    /// A symbol's definition.
    Symbol,
    /// A whole file.
    File,
    /// Lines of a file: a use site, a configuration line, a documentation section, an owner rule.
    Lines,
}

/// One candidate item.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// Identity.
    pub key: Key,
    /// What it shows.
    pub shape: Shape,
    /// Its node, for symbols and files; for lines, the symbol they are in, when known.
    pub node: Option<u32>,
    /// For symbols: the index in the file's outline.
    pub outline: Option<u32>,
    /// Path.
    pub path: String,
    /// First line (1-based).
    pub start: u32,
    /// Last line.
    pub end: u32,
    /// Lines of interest inside the range (use sites), for the signature level of lines.
    pub focus_lines: Vec<u32>,
    /// `file`, a symbol kind, `use`, `config`, `doc`, `owner` or `lines`.
    pub kind: String,
    /// Display-safe name.
    pub name: String,
    /// Symbol handle, `path#qualified`, accepted by `open` and `symbol`.
    pub id: Option<String>,
    /// Budget category.
    pub category: Category,
    /// Why it is here: `seed`, `router`, or the relation and the item it came from.
    pub reason: String,
    /// The rule that added it: `seed`, `<seed kind>.<EDGE>`, `uses` or `required`.
    pub rule: String,
    /// The weakest tier on the path from the seed.
    pub tier: Tier,
    /// Steps from the seed.
    pub depth: u32,
    /// Relevance to the task.
    pub relevance: f64,
    /// Rule priority.
    pub priority: f64,
    /// Centrality: 1 + ln(1 + importance) / 4.
    pub centrality: f64,
    /// The richest level allowed.
    pub cap: Level,
    /// A definition capped at elided may be shown in full when it is this short.
    pub full_if_short: bool,
    /// Candidates that must be included at signature level or richer whenever this one is (CTX-033).
    pub requires: Vec<usize>,
    /// Symbols this one uses, added at signature level when it is shown with its body, budget
    /// permitting (CTX-033).
    pub uses: Vec<usize>,
    /// Citations of near-duplicates (CTX-020 to CTX-022).
    pub similar: Vec<String>,
    /// Labels: `candidate edge`, `generated`, `vendored`, `hub`, `in focus`, `content withheld`.
    pub labels: Vec<String>,
    /// Excluded before fitting, and why.
    pub dropped: Option<String>,
    /// A seed.
    pub seed: bool,
}

impl Candidate {
    /// Utility for the task (CTX-032): relevance × rule priority × centrality.
    pub fn utility(&self) -> f64 {
        self.relevance * self.priority * self.centrality
    }
}

/// The result of stages 1 to 4.
#[derive(Debug, Default)]
pub struct Expansion {
    /// Candidates; seeds first.
    pub cands: Vec<Candidate>,
    /// Notes on what happened: caps reached, degraded seeds.
    pub notes: Vec<String>,
    /// The candidate cap stopped expansion.
    pub truncated: bool,
}

/// A symbol's facts, resolved from its node.
#[derive(Debug, Clone)]
pub(crate) struct SymInfo {
    pub facts: Arc<FactSegment>,
    pub index: usize,
    pub start: u32,
    pub end: u32,
}

pub(crate) struct Ctx<'a> {
    pub src: &'a dyn Source,
    pub t: &'a LinkTable,
    pub rules: &'a Rules,
    pub class: TaskClass,
    first_sym: Vec<u32>,
    hub_threshold: u32,
    facts: HashMap<String, Option<Arc<FactSegment>>>,
    focus: BTreeSet<String>,
    index: HashMap<Key, usize>,
    pub cands: Vec<Candidate>,
    pub truncated: bool,
}

fn is_type(k: SymbolKind) -> bool {
    matches!(
        k,
        SymbolKind::Class
            | SymbolKind::Interface
            | SymbolKind::Trait
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::TypeAlias
    )
}

fn is_callable(k: SymbolKind) -> bool {
    matches!(
        k,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
    )
}

fn dir(p: &str) -> &str {
    p.rfind('/').map(|i| &p[..i]).unwrap_or("")
}

/// Shared leading path components.
pub(crate) fn closeness(a: &str, b: &str) -> usize {
    a.split('/').zip(b.split('/')).take_while(|(x, y)| x == y).count()
}

/// How neighbours are ordered: tier, nearness to the seed, importance, node, line.
type RankKey = (Tier, usize, f64, u32, u32);

/// Where a neighbour is.
#[derive(Debug, Clone)]
enum Target {
    /// A node.
    Node(u32),
    /// A use site: file, line, and the symbol it is in.
    Site { file: u32, line: u32, owner: u32 },
    /// Lines of any file (configuration definitions, owner rules): path, line, kind, name.
    At {
        path: String,
        line: u32,
        kind: &'static str,
        name: String,
    },
    /// A documentation section around a line of a document.
    Doc { file: u32, line: u32 },
}

impl<'a> Ctx<'a> {
    pub fn new(src: &'a dyn Source, rules: &'a Rules, req: &Request) -> Self {
        let t = src.table();
        let mut first_sym = vec![u32::MAX; t.files.len() + 1];
        for n in t.files.len()..t.len() {
            let f = t.nodes.file[n] as usize;
            if first_sym[f] == u32::MAX {
                first_sym[f] = n as u32;
            }
        }
        // Hub threshold: the inbound-edge percentile over symbols with any inbound edge.
        let mut deg: Vec<u32> = (t.files.len()..t.len())
            .map(|n| t.inc[n + 1] - t.inc[n])
            .filter(|&d| d > 0)
            .collect();
        let hub_threshold = if deg.is_empty() {
            u32::MAX
        } else {
            let k = (((rules.hub_percentile / 100.0) * deg.len() as f64) as usize).min(deg.len() - 1);
            let (_, v, _) = deg.select_nth_unstable(k);
            (*v).max(rules.hub_min_uses)
        };
        Ctx {
            src,
            t,
            rules,
            class: req.class,
            first_sym,
            hub_threshold,
            facts: HashMap::new(),
            focus: req
                .focus
                .iter()
                .map(|f| f.trim_start_matches("./").to_string())
                .collect(),
            index: HashMap::new(),
            cands: Vec::new(),
            truncated: false,
        }
    }

    pub fn facts(&mut self, path: &str) -> Option<Arc<FactSegment>> {
        if let Some(f) = self.facts.get(path) {
            return f.clone();
        }
        let f = self.src.facts(path);
        self.facts.insert(path.to_string(), f.clone());
        f
    }

    pub fn is_hub(&self, n: u32) -> bool {
        n as usize >= self.t.files.len()
            && self.t.inc[n as usize + 1] - self.t.inc[n as usize] >= self.hub_threshold
    }

    fn importance(&self, n: u32) -> f64 {
        let imp = &self.t.importance;
        if (n as usize) < self.t.files.len() {
            imp.file.get(n as usize).copied().unwrap_or(1.0) as f64
        } else {
            imp.node.get(n as usize).copied().unwrap_or(1.0) as f64
        }
    }

    fn centrality(&self, n: u32) -> f64 {
        1.0 + (1.0 + self.importance(n)).ln() / 4.0
    }

    /// A symbol node's facts and line range.
    pub fn sym(&mut self, n: u32) -> Option<SymInfo> {
        let t = self.t;
        if (n as usize) < t.files.len() {
            return None;
        }
        let file = t.nodes.file[n as usize] as usize;
        let first = *self.first_sym.get(file)?;
        let facts = self.facts(&t.files[file])?;
        let k = (n - first) as usize;
        let q = &t.nodes.qualified[n as usize];
        let index = if facts.outline.get(k).is_some_and(|s| &s.qualified_name == q) {
            k
        } else {
            let line = t.nodes.line[n as usize];
            facts
                .outline
                .iter()
                .position(|s| &s.qualified_name == q && facts.line_of(s.name_range.start) == line)?
        };
        let s = &facts.outline[index];
        let start = facts.line_of(s.body_range.start);
        let end = facts.line_of(s.body_range.end.saturating_sub(1).max(s.body_range.start));
        Some(SymInfo {
            facts: facts.clone(),
            index,
            start,
            end: end.max(start),
        })
    }

    fn symbol_kind(&self, n: u32) -> Option<SymbolKind> {
        match self.t.node_kind(n) {
            NodeKind::Symbol(k) => Some(k),
            NodeKind::File => None,
        }
    }

    /// A node's handle as the other tools write it.
    fn handle(&self, n: u32) -> String {
        let t = self.t;
        let path = t.node_path(n);
        if (n as usize) < t.files.len() {
            return self.src.visible(path);
        }
        let q = &t.nodes.qualified[n as usize];
        let file = t.nodes.file[n as usize];
        let first = self.first_sym.get(file as usize).copied().unwrap_or(n);
        let nth = (first..n)
            .filter(|&m| t.nodes.file[m as usize] == file && t.nodes.qualified[m as usize] == *q)
            .count()
            + 1;
        let id = if nth <= 1 {
            format!("{path}#{q}")
        } else {
            format!("{path}#{q}~{nth}")
        };
        self.src.visible(&id)
    }

    fn in_focus(&self, path: &str) -> bool {
        self.focus.contains(path)
    }

    /// The seed kind of a node.
    pub fn seed_kind(&self, n: u32) -> SeedKind {
        match self.t.node_kind(n) {
            NodeKind::File => SeedKind::File,
            NodeKind::Symbol(k) => {
                if self.t.tests.is_case(n) || k == SymbolKind::Test {
                    SeedKind::Test
                } else if is_callable(k) {
                    SeedKind::Function
                } else if is_type(k) {
                    SeedKind::Type
                } else if k == SymbolKind::ConfigKey {
                    SeedKind::Config
                } else {
                    SeedKind::Other
                }
            }
        }
    }

    /// Adds or merges a candidate; returns its index.
    fn add(&mut self, mut c: Candidate) -> Option<usize> {
        if let Some(&i) = self.index.get(&c.key) {
            let e = &mut self.cands[i];
            if c.relevance * c.priority > e.relevance * e.priority && !e.seed {
                e.relevance = c.relevance;
                e.priority = c.priority;
                e.reason = c.reason;
                e.rule = c.rule;
                e.category = c.category;
                e.depth = c.depth;
            }
            if c.cap < e.cap {
                e.cap = c.cap;
            }
            e.full_if_short |= c.full_if_short;
            if c.tier > e.tier {
                e.tier = c.tier;
                e.labels.retain(|l| l != "candidate edge");
            }
            for l in c.focus_lines {
                if !e.focus_lines.contains(&l) {
                    e.focus_lines.push(l);
                }
            }
            e.focus_lines.sort_unstable();
            return Some(i);
        }
        if self.cands.len() >= self.rules.limits.max_candidates {
            self.truncated = true;
            return None;
        }
        if c.tier < Tier::Resolved && !c.seed {
            c.labels.push("candidate edge".into());
        }
        let i = self.cands.len();
        self.index.insert(c.key.clone(), i);
        self.cands.push(c);
        Some(i)
    }

    fn base(&self, key: Key, shape: Shape, path: &str, start: u32, end: u32) -> Candidate {
        Candidate {
            key,
            shape,
            node: None,
            outline: None,
            path: path.to_string(),
            start,
            end,
            focus_lines: Vec::new(),
            kind: String::new(),
            name: String::new(),
            id: None,
            category: Category::Definitions,
            reason: String::new(),
            rule: String::new(),
            tier: Tier::Resolved,
            depth: 0,
            relevance: 1.0,
            priority: 1.0,
            centrality: 1.0,
            cap: Level::Full,
            full_if_short: false,
            requires: Vec::new(),
            uses: Vec::new(),
            similar: Vec::new(),
            labels: Vec::new(),
            dropped: None,
            seed: false,
        }
    }

    /// A candidate for a node: a symbol's definition, or a file.
    pub fn node_candidate(&mut self, n: u32) -> Option<Candidate> {
        let t = self.t;
        let path = t.node_path(n).to_string();
        let vpath = self.src.visible(&path);
        if (n as usize) < t.files.len() {
            let end = match self.src.lines(&path) {
                Some(l) => l.len() as u32,
                None => self.facts(&path).map(|f| f.line_table.len() as u32).unwrap_or(1),
            };
            let mut c = self.base(Key::Node(n), Shape::File, &path, 1, end.max(1));
            c.node = Some(n);
            c.kind = "file".into();
            c.name = vpath.rsplit('/').next().unwrap_or(&vpath).to_string();
            c.centrality = self.centrality(n);
            return Some(c);
        }
        let s = self.sym(n)?;
        let sym = &s.facts.outline[s.index];
        let mut c = self.base(Key::Node(n), Shape::Symbol, &path, s.start, s.end);
        c.node = Some(n);
        c.outline = Some(s.index as u32);
        c.kind = sym.kind.name().to_string();
        c.name = self.src.visible(&sym.qualified_name);
        c.id = Some(self.handle(n));
        c.centrality = self.centrality(n);
        Some(c)
    }

    /// The parent symbol of a node (`CONTAINS`, reversed).
    fn parent(&self, n: u32) -> Option<u32> {
        self.t
            .in_edges(n)
            .find(|e| e.kind == EdgeKind::Contains && (e.src as usize) >= self.t.files.len())
            .map(|e| e.src)
    }

    /// Edges of one relation from `n`: at each use site, only the best tier found there (CTX-012), so
    /// candidate edges are followed only where nothing better exists. (other end, tier, evidence file,
    /// evidence line).
    fn edges(&self, n: u32, kinds: &[EdgeKind], incoming: bool) -> Vec<(u32, Tier, u32, u32)> {
        let all: Vec<(u32, Tier, u32, u32, u32)> = if incoming {
            self.t
                .in_edges(n)
                .filter(|e| kinds.contains(&e.kind) && e.src != n)
                .map(|e| (e.src, e.tier, e.file, e.line, e.start))
                .collect()
        } else {
            self.t
                .out_edges(n)
                .filter(|e| kinds.contains(&e.kind) && e.dst != n)
                .map(|e| (e.dst, e.tier, e.file, e.line, e.start))
                .collect()
        };
        let mut best: HashMap<(u32, u32), (Tier, usize)> = HashMap::new();
        for e in &all {
            let b = best.entry((e.2, e.4)).or_insert((e.1, 0));
            if e.1 > b.0 {
                *b = (e.1, 0);
            }
            if e.1 == b.0 {
                b.1 += 1;
            }
        }
        // A site resolved only to candidates is followed when the name match is narrow: at most
        // `MAX_CANDIDATES_PER_SITE` targets, none a hub (`len`, `map`, `new` match everything).
        all.into_iter()
            .filter(|e| {
                best.get(&(e.2, e.4)).is_some_and(|b| {
                    e.1 >= b.0
                        && (e.1 >= Tier::Resolved
                            || (b.1 <= MAX_CANDIDATES_PER_SITE
                                && !self.is_hub(if incoming { n } else { e.0 })))
                })
            })
            .map(|e| (e.0, e.1, e.2, e.3))
            .collect()
    }

    /// The line where a declaration's signature ends: the first line from the name with `{`, `:` at
    /// the end, `=>` or `=`, within six lines.
    fn signature_end(&self, path: &str, name_line: u32, end: u32) -> u32 {
        let Some(lines) = self.src.lines(path) else {
            return name_line;
        };
        for l in name_line..=end.min(name_line + 5) {
            let Some(text) = lines.get(l as usize - 1) else {
                break;
            };
            let t = text.trim_end();
            if t.contains('{') || t.ends_with(':') || t.contains("=>") || t.ends_with('=') {
                return l;
            }
        }
        name_line
    }

    /// Neighbours of `n` along `edge`, ordered best first.
    fn neighbours(&mut self, edge: Edge, n: u32, seed_path: &str) -> Vec<(Target, Tier)> {
        let t = self.t;
        let mut out: Vec<(Target, Tier)> = Vec::new();
        let node_list = |v: Vec<(u32, Tier, u32, u32)>| -> Vec<(Target, Tier)> {
            let mut seen = BTreeSet::new();
            v.into_iter()
                .filter(|e| seen.insert(e.0))
                .map(|e| (Target::Node(e.0), e.1))
                .collect()
        };
        let sites = |v: Vec<(u32, Tier, u32, u32)>| -> Vec<(Target, Tier)> {
            let mut seen = BTreeSet::new();
            v.into_iter()
                .filter(|e| seen.insert((e.2, e.3)))
                .map(|e| {
                    (
                        Target::Site {
                            file: e.2,
                            line: e.3,
                            owner: e.0,
                        },
                        e.1,
                    )
                })
                .collect()
        };
        use EdgeKind as K;
        match edge {
            Edge::EnclosedBy => {
                if let Some(p) = self.parent(n) {
                    out.push((Target::Node(p), Tier::Exact));
                }
            }
            Edge::Contains => out = node_list(self.edges(n, &[K::Contains], false)),
            Edge::Calls => {
                // A name match that lands on a field or a variable is not a callee.
                let v: Vec<_> = self
                    .edges(n, &[K::Calls, K::Instantiates], false)
                    .into_iter()
                    .filter(|e| {
                        e.1 >= Tier::Resolved
                            || self
                                .symbol_kind(e.0)
                                .is_some_and(|k| is_callable(k) || is_type(k) || k == SymbolKind::Macro)
                    })
                    .collect();
                out = node_list(v);
            }
            Edge::CalledBy => out = sites(self.edges(n, &[K::Calls, K::Instantiates], true)),
            Edge::References => out = node_list(self.edges(n, &[K::References], false)),
            Edge::ReferencedBy => {
                out = sites(self.edges(n, &[K::References, K::Calls, K::Instantiates, K::Imports], true))
            }
            Edge::SignatureTypes => {
                if let Some(s) = self.sym(n) {
                    let name_line = t.nodes.line[n as usize];
                    let sig_end = self.signature_end(t.node_path(n), name_line, s.end);
                    let v: Vec<_> = self
                        .edges(n, &[K::References], false)
                        .into_iter()
                        .filter(|e| e.3 >= s.start && e.3 <= sig_end)
                        .filter(|e| self.symbol_kind(e.0).is_some_and(is_type))
                        .collect();
                    out = node_list(v);
                }
            }
            Edge::Supertypes => out = node_list(self.edges(n, &[K::Extends, K::Implements], false)),
            Edge::Subtypes => out = node_list(self.edges(n, &[K::Extends, K::Implements], true)),
            Edge::Overrides => out = node_list(self.edges(n, &[K::Overrides], false)),
            Edge::OverriddenBy => out = node_list(self.edges(n, &[K::Overrides], true)),
            Edge::InstantiatedBy => out = sites(self.edges(n, &[K::Instantiates], true)),
            Edge::TestedBy => {
                // A test case is more precise than its file: the file is a target only when none of
                // its cases is.
                let v = node_list(self.edges(n, &[K::Tests], true));
                let case_files: BTreeSet<u32> = v
                    .iter()
                    .filter_map(|(tg, _)| match tg {
                        Target::Node(m) if (*m as usize) >= t.files.len() => Some(t.nodes.file[*m as usize]),
                        _ => None,
                    })
                    .collect();
                out = v
                    .into_iter()
                    .filter(|(tg, _)| !matches!(tg, Target::Node(m) if (*m as usize) < t.files.len() && case_files.contains(m)))
                    .collect();
            }
            Edge::Tests => out = node_list(self.edges(n, &[K::Tests], false)),
            Edge::ReadsConfig => {
                let file = t.nodes.file[n as usize];
                let range = self.sym(n).map(|s| (s.start, s.end));
                let keys: BTreeSet<&str> = t
                    .configures
                    .iter()
                    .filter(|u| {
                        u.file == file
                            && (u.node == n || range.is_some_and(|(a, b)| u.line >= a && u.line <= b))
                    })
                    .map(|u| u.key.as_str())
                    .collect();
                for k in t
                    .projects
                    .config_keys
                    .iter()
                    .filter(|k| keys.contains(k.key.as_str()))
                {
                    out.push((
                        Target::At {
                            path: k.file.clone(),
                            line: k.line,
                            kind: "config",
                            name: k.key.clone(),
                        },
                        Tier::Resolved,
                    ));
                }
            }
            Edge::Readers => {}
            Edge::DocumentedBy => {
                // Documentation that names the definition, then documentation that links to its file.
                let mut v = self.edges(n, &[K::Documents], true);
                let file = t.nodes.file[n as usize];
                if file != n {
                    v.extend(self.edges(file, &[K::Documents], true));
                }
                let mut seen = BTreeSet::new();
                out = v
                    .into_iter()
                    .filter(|e| seen.insert((e.2, e.3)))
                    .map(|e| (Target::Doc { file: e.2, line: e.3 }, e.1))
                    .collect();
            }
            Edge::Imports | Edge::ImportedBy => {
                let file = t.nodes.file[n as usize];
                let incoming = edge == Edge::ImportedBy;
                let mut files = BTreeMap::new();
                for e in self.edges(file, &[K::Imports], incoming) {
                    let f = t.nodes.file[e.0 as usize];
                    if f != file {
                        files.entry(f).or_insert(e.1);
                    }
                }
                out = files
                    .into_iter()
                    .map(|(f, tier)| (Target::Node(f), tier))
                    .collect();
            }
            Edge::SiblingImpl => {
                let kind = self.symbol_kind(n);
                let (ty, member) = match kind {
                    Some(k) if is_type(k) => (Some(n), None),
                    _ => (self.parent(n), Some(t.nodes.name[n as usize].clone())),
                };
                if let Some(ty) = ty {
                    let mut sibs = BTreeSet::new();
                    for (sup, _, _, _) in self.edges(ty, &[K::Extends, K::Implements], false) {
                        for (sub, tier, _, _) in self.edges(sup, &[K::Extends, K::Implements], true) {
                            if sub != ty {
                                sibs.insert((sub, tier));
                            }
                        }
                    }
                    for (sib, tier) in sibs {
                        let target = match &member {
                            Some(m) => t
                                .out_edges(sib)
                                .filter(|e| e.kind == K::Contains)
                                .map(|e| e.dst)
                                .find(|&c| t.nodes.name[c as usize] == *m)
                                .unwrap_or(sib),
                            None => sib,
                        };
                        out.push((Target::Node(target), tier));
                    }
                }
            }
            Edge::Owners => {
                let file = t.nodes.file[n as usize];
                if let Some((rule, owners)) = t.owners_of(file) {
                    out.push((
                        Target::At {
                            path: rule.source.clone(),
                            line: rule.line,
                            kind: "owner",
                            name: owners.join(" "),
                        },
                        Tier::Resolved,
                    ));
                }
            }
        }
        // Best first: tier, then nearness to the seed, then importance.
        let rank = |tg: &Target| -> (usize, u32, u32) {
            let (path, node, line) = match tg {
                Target::Node(m) => (t.node_path(*m).to_string(), *m, 0),
                Target::Site { file, line, owner } => (t.files[*file as usize].clone(), *owner, *line),
                Target::Doc { file, line } => (t.files[*file as usize].clone(), *file, *line),
                Target::At { path, line, .. } => (path.clone(), u32::MAX, *line),
            };
            let near = if path == seed_path {
                2
            } else if dir(&path) == dir(seed_path) {
                1
            } else {
                0
            };
            let _ = line;
            (near, node, line)
        };
        let mut keyed: Vec<(RankKey, (Target, Tier))> = out
            .into_iter()
            .map(|(tg, tier)| {
                let (near, node, line) = rank(&tg);
                let imp = if node == u32::MAX {
                    0.0
                } else {
                    self.importance(node)
                };
                ((tier, near, imp, node, line), (tg, tier))
            })
            .collect();
        keyed.sort_by(|a, b| {
            b.0.0
                .cmp(&a.0.0)
                .then(b.0.1.cmp(&a.0.1))
                .then(b.0.2.total_cmp(&a.0.2))
                .then(a.0.3.cmp(&b.0.3))
                .then(a.0.4.cmp(&b.0.4))
        });
        keyed.into_iter().map(|(_, v)| v).collect()
    }

    /// The candidate for a neighbour.
    fn target_candidate(&mut self, tg: &Target) -> Option<Candidate> {
        let t = self.t;
        match tg {
            Target::Node(m) => self.node_candidate(*m),
            Target::Site { file, line, owner } => {
                let path = t.files[*file as usize].clone();
                let (lo, hi) = match self.sym(*owner) {
                    Some(s) => (s.start, s.end),
                    None => (1, u32::MAX),
                };
                let start = line.saturating_sub(2).max(lo).max(1);
                let end = (line + 2).min(hi);
                let total = self.src.lines(&path).map(|l| l.len() as u32).unwrap_or(end);
                let end = end.min(total).max(start);
                let mut c = self.base(
                    Key::Lines(path.clone(), start, end),
                    Shape::Lines,
                    &path,
                    start,
                    end,
                );
                c.focus_lines = vec![*line];
                c.kind = "use".into();
                c.node = ((*owner as usize) >= t.files.len()).then_some(*owner);
                c.name = if (*owner as usize) >= t.files.len() {
                    self.src.visible(&t.nodes.qualified[*owner as usize])
                } else {
                    "module level".into()
                };
                c.centrality = self.centrality(*owner);
                Some(c)
            }
            Target::Doc { file, line } => {
                let path = t.files[*file as usize].clone();
                let facts = self.facts(&path);
                let (mut start, mut end) = (line.saturating_sub(3).max(1), line + 3);
                let mut name = String::new();
                if let Some(f) = &facts
                    && let Some(s) = f.sections.iter().rev().find(|s| {
                        f.line_of(s.range.start) <= *line && f.line_of(s.range.end.saturating_sub(1)) >= *line
                    })
                {
                    start = f.line_of(s.range.start);
                    end = f.line_of(s.range.end.saturating_sub(1).max(s.range.start));
                    name = self.src.visible(&s.title);
                    // At most 25 lines of a long section, around the link.
                    if end - start > 24 {
                        start = line.saturating_sub(8).max(start);
                        end = (start + 24).min(end);
                    }
                }
                let total = self.src.lines(&path).map(|l| l.len() as u32).unwrap_or(end);
                let end = end.min(total).max(start);
                let mut c = self.base(
                    Key::Lines(path.clone(), start, end),
                    Shape::Lines,
                    &path,
                    start,
                    end,
                );
                c.focus_lines = vec![*line];
                c.kind = "doc".into();
                c.name = name;
                Some(c)
            }
            Target::At {
                path,
                line,
                kind,
                name,
            } => {
                let start = line.saturating_sub(1).max(1);
                let total = self.src.lines(path).map(|l| l.len() as u32).unwrap_or(line + 1);
                let end = (line + 1).min(total).max(start);
                let mut c = self.base(
                    Key::Lines(path.clone(), start, end),
                    Shape::Lines,
                    path,
                    start,
                    end,
                );
                c.focus_lines = vec![*line];
                c.kind = (*kind).to_string();
                c.name = self.src.visible(name);
                Some(c)
            }
        }
    }
}

fn cap_of(render: Render, shape: Shape) -> (Level, bool) {
    match render {
        Render::Full => (Level::Full, false),
        Render::Elided => (Level::Elided, false),
        Render::Snippet if shape == Shape::Lines => (Level::Full, false),
        Render::Snippet => (Level::Elided, true),
        Render::Signature => (Level::Signature, false),
        Render::Name => (Level::Name, false),
    }
}

/// Stages 1 to 4 for a request.
pub fn expand(src: &dyn Source, rules: &Rules, req: &Request) -> Expansion {
    let mut cx = Ctx::new(src, rules, req);
    let mut notes = Vec::new();
    let t = cx.t;
    // 1. Seeds.
    let mut seeds: Vec<(usize, SeedKind, Option<u32>)> = Vec::new();
    for s in &req.seeds {
        match &s.target {
            SeedTarget::Node(n) if (*n as usize) < t.len() => {
                let Some(mut c) = cx.node_candidate(*n) else {
                    notes.push("a seed has no facts and is left out".into());
                    continue;
                };
                c.seed = true;
                c.category = Category::Seeds;
                c.reason = s.origin.clone();
                c.rule = "seed".into();
                c.tier = Tier::Exact;
                c.relevance = s.weight;
                c.priority = 1.0;
                if let Some(i) = cx.add(c) {
                    cx.cands[i].seed = true;
                    let kind = cx.seed_kind(*n);
                    seeds.push((i, kind, Some(*n)));
                }
            }
            SeedTarget::Lines { file, start, end } if (*file as usize) < t.files.len() => {
                let path = t.files[*file as usize].clone();
                // The innermost definition that contains the lines.
                let inner = cx.facts(&path).and_then(|f| {
                    let first = cx.first_sym.get(*file as usize).copied().unwrap_or(u32::MAX);
                    f.outline
                        .iter()
                        .filter(|sym| {
                            f.line_of(sym.body_range.start) <= *start
                                && f.line_of(sym.body_range.end.saturating_sub(1)) >= *end
                        })
                        .max_by_key(|sym| sym.body_range.start)
                        .map(|sym| first + sym.id)
                });
                let span = end - start + 1;
                let whole = inner
                    .and_then(|n| cx.sym(n))
                    .is_some_and(|s| s.end - s.start < span + 10);
                if let Some(n) = inner.filter(|_| whole) {
                    let Some(mut c) = cx.node_candidate(n) else {
                        continue;
                    };
                    c.seed = true;
                    c.category = Category::Seeds;
                    c.reason = s.origin.clone();
                    c.rule = "seed".into();
                    c.tier = Tier::Exact;
                    c.relevance = s.weight;
                    if let Some(i) = cx.add(c) {
                        let kind = cx.seed_kind(n);
                        seeds.push((i, kind, Some(n)));
                    }
                    continue;
                }
                let total = src.lines(&path).map(|l| l.len() as u32).unwrap_or(*end);
                let (a, b) = ((*start).max(1), (*end).min(total.max(1)));
                let mut c = cx.base(Key::Lines(path.clone(), a, b), Shape::Lines, &path, a, b);
                c.seed = true;
                c.kind = "lines".into();
                c.name = format!("lines {a}-{b}");
                c.category = Category::Seeds;
                c.reason = s.origin.clone();
                c.rule = "seed".into();
                c.tier = Tier::Exact;
                c.relevance = s.weight;
                c.node = inner;
                if let Some(i) = cx.add(c) {
                    match inner {
                        Some(n) => {
                            // The enclosing definition is required and is expanded from.
                            let kind = cx.seed_kind(n);
                            seeds.push((i, kind, Some(n)));
                        }
                        None => seeds.push((i, SeedKind::File, Some(*file))),
                    }
                }
            }
            SeedTarget::Key(k) => {
                let defs: Vec<(String, u32)> = t
                    .projects
                    .config_keys
                    .iter()
                    .filter(|x| x.key == *k)
                    .map(|x| (x.file.clone(), x.line))
                    .collect();
                if defs.is_empty() && !t.configures.iter().any(|u| u.key == *k) {
                    notes.push(
                        "a `key:` seed names a key that is neither defined nor read in this snapshot".into(),
                    );
                    continue;
                }
                let mut first = None;
                for (path, line) in defs.into_iter().take(4) {
                    let tg = Target::At {
                        path,
                        line,
                        kind: "config",
                        name: k.clone(),
                    };
                    if let Some(mut c) = cx.target_candidate(&tg) {
                        c.seed = true;
                        c.category = Category::Seeds;
                        c.reason = s.origin.clone();
                        c.rule = "seed".into();
                        c.tier = Tier::Exact;
                        c.relevance = s.weight;
                        if let Some(i) = cx.add(c) {
                            first.get_or_insert(i);
                        }
                    }
                }
                // Readers come from the key, not from a node.
                let readers: Vec<(u32, u32, u32)> = t
                    .configures
                    .iter()
                    .filter(|u| u.key == *k)
                    .map(|u| (u.file, u.line, u.node))
                    .collect();
                let steps = rules.steps(SeedKind::Config, req.class);
                for st in steps.iter().filter(|s| s.edge == Edge::Readers) {
                    for (file, line, node) in readers.iter().take(st.max) {
                        let tg = Target::Site {
                            file: *file,
                            line: *line,
                            owner: *node,
                        };
                        if let Some(mut c) = cx.target_candidate(&tg) {
                            c.category = Edge::Readers.category();
                            c.reason = format!("reads `{}`", src.visible(k));
                            c.rule = "config.READERS".into();
                            c.depth = 1;
                            c.relevance = s.weight * rules.budget.depth_decay;
                            c.priority = st.priority;
                            (c.cap, c.full_if_short) = cap_of(st.render, Shape::Lines);
                            if let Some(i) = cx.add(c)
                                && let Some(f) = first
                                && i != f
                            {
                                cx.cands[i].requires.push(f);
                            }
                        }
                    }
                }
            }
            _ => notes.push("a seed outside this snapshot was ignored".into()),
        }
    }
    // 2. Expansion, seed by seed, step by step.
    for (si, kind, node) in seeds.clone() {
        let Some(n) = node else { continue };
        let seed_rel = cx.cands[si].relevance;
        let seed_path = cx.cands[si].path.clone();
        for st in rules.steps(kind, req.class) {
            let mut frontier = vec![(n, Tier::Exact)];
            let mut added = 0usize;
            for d in 1..=st.depth {
                let mut next = Vec::new();
                for (from, path_tier) in std::mem::take(&mut frontier) {
                    if added >= st.max {
                        break;
                    }
                    if d > 1 && cx.is_hub(from) {
                        continue;
                    }
                    let from_handle = cx.handle(from);
                    for (tg, tier) in cx.neighbours(st.edge, from, &seed_path) {
                        if added >= st.max {
                            break;
                        }
                        let Some(mut c) = cx.target_candidate(&tg) else {
                            continue;
                        };
                        let tier = tier.min(path_tier);
                        c.category = st.edge.category();
                        c.reason = format!("{} of {from_handle}", st.edge.name());
                        c.rule = format!("{}.{}", kind.name(), st.edge.name());
                        c.tier = tier;
                        c.depth = d;
                        c.relevance = seed_rel
                            * rules.budget.depth_decay.powi(d as i32)
                            * if tier < Tier::Resolved {
                                CANDIDATE_PENALTY
                            } else {
                                1.0
                            };
                        c.priority = st.priority;
                        let (cap, short) = cap_of(st.render, c.shape);
                        c.cap = cap;
                        c.full_if_short = short;
                        let shape = c.shape;
                        let Some(i) = cx.add(c) else { break };
                        if i == si {
                            continue;
                        }
                        added += 1;
                        // A call site or a test is never shown without what it uses or tests (CTX-033).
                        if matches!(
                            st.edge,
                            Edge::CalledBy | Edge::InstantiatedBy | Edge::ReferencedBy | Edge::TestedBy
                        ) {
                            let req_i = cx.index.get(&Key::Node(from)).copied().unwrap_or(si);
                            if req_i != i && !cx.cands[i].requires.contains(&req_i) {
                                cx.cands[i].requires.push(req_i);
                            }
                        }
                        let onward = match (&tg, shape) {
                            (Target::Node(m), _) => Some(*m),
                            (Target::Site { owner, .. }, _) => Some(*owner),
                            _ => None,
                        };
                        if let Some(m) = onward {
                            next.push((m, tier));
                        }
                    }
                }
                frontier = next;
            }
        }
    }
    // Used symbols of items that may show their bodies, and enclosing types (CTX-033).
    let mut i = 0;
    while i < cx.cands.len() {
        let c = &cx.cands[i];
        let (node, shape, cap, depth, rel, path) =
            (c.node, c.shape, c.cap, c.depth, c.relevance, c.path.clone());
        if let Some(n) = node
            && shape == Shape::Symbol
        {
            // The enclosing type's signature line.
            if let Some(p) = cx.parent(n)
                && cx.symbol_kind(p).is_some_and(is_type)
                && let Some(mut pc) = cx.node_candidate(p)
            {
                pc.category = Category::Definitions;
                pc.reason = format!("encloses {}", cx.handle(n));
                pc.rule = "required".into();
                pc.tier = Tier::Exact;
                pc.depth = depth + 1;
                pc.relevance = rel * rules.budget.depth_decay;
                pc.priority = 0.5;
                pc.cap = Level::Signature;
                if let Some(pi) = cx.add(pc)
                    && pi != i
                    && !cx.cands[i].requires.contains(&pi)
                {
                    cx.cands[i].requires.push(pi);
                }
            }
            if cap <= Level::Elided && depth <= 1 && rules.limits.uses_per_item > 0 {
                let range = (cx.cands[i].start, cx.cands[i].end);
                let mut used: Vec<(f64, u32)> = cx
                    .edges(
                        n,
                        &[EdgeKind::Calls, EdgeKind::Instantiates, EdgeKind::References],
                        false,
                    )
                    .into_iter()
                    .filter(|e| e.1 >= Tier::Resolved && (e.0 as usize) >= t.files.len() && !cx.is_hub(e.0))
                    .filter(|e| {
                        !(t.node_path(e.0) == path
                            && t.nodes.line[e.0 as usize] >= range.0
                            && t.nodes.line[e.0 as usize] <= range.1)
                    })
                    .map(|e| (cx.importance(e.0), e.0))
                    .collect();
                used.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
                used.dedup_by_key(|u| u.1);
                let handle = cx.handle(n);
                for (_, u) in used.into_iter().take(rules.limits.uses_per_item) {
                    if let Some(mut uc) = cx.node_candidate(u) {
                        uc.category = Category::Definitions;
                        uc.reason = format!("used by {handle}");
                        uc.rule = "uses".into();
                        uc.depth = depth + 1;
                        uc.relevance = rel * rules.budget.depth_decay;
                        uc.priority = 0.35;
                        uc.cap = Level::Signature;
                        if let Some(ui) = cx.add(uc)
                            && ui != i
                            && !cx.cands[i].uses.contains(&ui)
                        {
                            cx.cands[i].uses.push(ui);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    // A lines seed inside a definition needs the definition's signature.
    for (si, _, node) in &seeds {
        if cx.cands[*si].shape == Shape::Lines
            && let Some(n) = node
            && let Some(&pi) = cx.index.get(&Key::Node(*n))
            && pi != *si
            && !cx.cands[*si].requires.contains(&pi)
        {
            cx.cands[*si].requires.push(pi);
        }
    }
    if cx.truncated {
        notes.push(format!(
            "expansion stopped at {} candidates (limits.max_candidates)",
            rules.limits.max_candidates
        ));
    }
    let truncated = cx.truncated;
    dedup(&mut cx, req);
    label_classes(&mut cx);
    Expansion {
        cands: std::mem::take(&mut cx.cands),
        notes,
        truncated,
    }
}

/// Stage 3 (CTX-020 to CTX-022): overlapping lines merged, near-duplicates collapsed or listed.
fn dedup(cx: &mut Ctx<'_>, req: &Request) {
    let t = cx.t;
    let label = cx.src.label();
    // Overlapping or adjacent line ranges in one file merge into the first.
    let mut by_file: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, c) in cx.cands.iter().enumerate() {
        if c.shape == Shape::Lines {
            by_file.entry(c.path.clone()).or_default().push(i);
        }
    }
    for (_, mut v) in by_file {
        v.sort_by_key(|&i| (cx.cands[i].start, cx.cands[i].end, i));
        let mut keep: Option<usize> = None;
        for i in v {
            match keep {
                Some(k)
                    if cx.cands[i].start <= cx.cands[k].end + 1 && cx.cands[i].seed == cx.cands[k].seed =>
                {
                    let (s, e, lines, req_i, rel) = {
                        let c = &cx.cands[i];
                        (
                            c.start,
                            c.end,
                            c.focus_lines.clone(),
                            c.requires.clone(),
                            c.relevance * c.priority,
                        )
                    };
                    let target = cite(
                        &cx.src.visible(&cx.cands[k].path),
                        cx.cands[k].start,
                        cx.cands[k].end,
                        &label,
                    );
                    let kc = &mut cx.cands[k];
                    kc.start = kc.start.min(s);
                    kc.end = kc.end.max(e);
                    for l in lines {
                        if !kc.focus_lines.contains(&l) {
                            kc.focus_lines.push(l);
                        }
                    }
                    kc.focus_lines.sort_unstable();
                    for r in req_i {
                        if r != k && !kc.requires.contains(&r) {
                            kc.requires.push(r);
                        }
                    }
                    if rel > kc.relevance * kc.priority {
                        kc.relevance = rel / kc.priority.max(1e-9);
                    }
                    cx.cands[i].dropped = Some(format!("merged into {target}"));
                }
                _ => keep = Some(i),
            }
        }
    }
    // Requirements on merged candidates move to the candidate they merged into.
    let merged: HashMap<usize, usize> = cx
        .cands
        .iter()
        .enumerate()
        .filter(|(_, c)| c.dropped.as_deref().is_some_and(|d| d.starts_with("merged")))
        .filter_map(|(i, c)| {
            cx.cands
                .iter()
                .position(|k| {
                    k.shape == Shape::Lines
                        && k.dropped.is_none()
                        && k.path == c.path
                        && k.start <= c.start
                        && k.end >= c.end
                })
                .map(|k| (i, k))
        })
        .collect();
    for c in &mut cx.cands {
        for r in c.requires.iter_mut().chain(c.uses.iter_mut()) {
            if let Some(&k) = merged.get(r) {
                *r = k;
            }
        }
    }
    // Near-duplicate clusters (ING-052, CTX-021, CTX-022).
    let focus: Vec<String> = req.focus.clone();
    let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, c) in cx.cands.iter().enumerate() {
        if c.dropped.is_some() || c.shape == Shape::Lines {
            continue;
        }
        if let Some(n) = c.node
            && let Some(members) = t.similar.cluster_of(n)
        {
            groups.entry(members[0]).or_default().push(i);
        }
    }
    let meta = |cx: &Ctx<'_>, path: &str| cx.src.meta(path);
    for (_, idx) in groups {
        // Representative: a seed if there is one, else not generated, not vendored, not test, closest
        // to the focus files, most referenced.
        let score = |i: usize| {
            let c = &cx.cands[i];
            let m = meta(cx, &c.path);
            let generated = m.as_ref().is_some_and(|m| m.generated);
            let ven = m.as_ref().is_some_and(|m| m.vendored);
            let test = m.as_ref().is_some_and(|m| m.test);
            let near = focus.iter().map(|f| closeness(f, &c.path)).max().unwrap_or(0);
            let refs = c
                .node
                .map(|n| t.inc[n as usize + 1] - t.inc[n as usize])
                .unwrap_or(0);
            (c.seed, !generated, !ven, !test, near, refs, std::cmp::Reverse(i))
        };
        let rep = *idx.iter().max_by_key(|&&i| score(i)).unwrap_or(&idx[0]);
        let rep_cite = {
            let c = &cx.cands[rep];
            cite(&cx.src.visible(&c.path), c.start, c.end, &label)
        };
        for &i in &idx {
            if i == rep || cx.cands[i].seed {
                continue;
            }
            let c = &cx.cands[i];
            let cit = cite(&cx.src.visible(&c.path), c.start, c.end, &label);
            cx.cands[rep].similar.push(cit);
            cx.cands[i].dropped = Some(format!("near-duplicate of {rep_cite}"));
        }
    }
    // For T3, T4 and T6, every location of an included cluster is listed (CTX-022).
    if cx.class.lists_similar() {
        for i in 0..cx.cands.len() {
            let c = &cx.cands[i];
            if c.dropped.is_some() || c.shape == Shape::Lines {
                continue;
            }
            let Some(n) = c.node else { continue };
            let Some(members) = t.similar.cluster_of(n) else {
                continue;
            };
            let members: Vec<u32> = members.to_vec();
            for m in members {
                if m == n {
                    continue;
                }
                let cit = match cx.node_candidate(m) {
                    Some(mc) => cite(&cx.src.visible(&mc.path), mc.start, mc.end, &label),
                    None => continue,
                };
                if !cx.cands[i].similar.contains(&cit) {
                    cx.cands[i].similar.push(cit);
                }
            }
        }
    }
    for c in &mut cx.cands {
        c.similar.sort();
        c.similar.dedup();
    }
}

/// Caps that hold whatever rule added a candidate: files in focus and withheld content by name only
/// (CTX-075), hubs by signature (CTX-013), generated and vendored code by name (CTX-020).
fn label_classes(cx: &mut Ctx<'_>) {
    let mut metas: HashMap<String, Option<crate::FileMeta>> = HashMap::new();
    for i in 0..cx.cands.len() {
        let path = cx.cands[i].path.clone();
        let m = metas
            .entry(path.clone())
            .or_insert_with(|| cx.src.meta(&path))
            .clone();
        let withheld = cx.src.lines(&path).is_none();
        let focus = cx.in_focus(&path);
        let hub = cx.cands[i].shape == Shape::Symbol && cx.cands[i].node.is_some_and(|n| cx.is_hub(n));
        let c = &mut cx.cands[i];
        if focus {
            c.cap = Level::Name;
            c.labels.push("in focus".into());
        }
        if hub {
            c.cap = c.cap.max(Level::Signature);
            c.labels.push("hub".into());
        }
        if let Some(m) = m {
            if m.generated && !c.seed {
                c.cap = c.cap.max(Level::Name);
                c.labels.push("generated".into());
            }
            if m.vendored && !c.seed {
                c.cap = c.cap.max(Level::Name);
                c.labels.push("vendored".into());
            }
        }
        if withheld {
            c.cap = Level::Name;
            c.labels.push("content withheld".into());
        }
    }
}
