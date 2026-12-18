//! Graph accuracy against compiler-grade ground truth (BP-21, GRA-080, GRA-081, EVAL-024).
//!
//! The unit is a use site: a position in a file where a name is used. CERAG's edges carry the site as
//! evidence (file, line, byte range); a SCIP index from a compiler-grade indexer records, at the same
//! position, the symbol the compiler resolved the name to, and where that symbol is defined.
//!
//! - **Precision**, per tier and edge kind: of CERAG's edges whose site SCIP also records, the share
//!   whose target is the definition SCIP names. An edge whose site SCIP resolves to a local variable or
//!   to code outside the repository is wrong. Sites SCIP does not record are counted as unjudged.
//! - **Recall**: of SCIP's references to definitions in the repository (local variables excluded), the
//!   share at whose site CERAG has an edge to that definition: at `resolved` tier, and at any tier.
//!   Broken down by the symbol's kind (method, type, term, namespace, macro).
//! - **Candidate sets**: at sites CERAG resolves only to candidates, how often the set contains the
//!   right target, and its mean size.
//! - **Impact** (EVAL-024): for sampled definitions, the files that use them (depth 1) by CERAG's graph
//!   (`resolved` tier, and with candidates) and by a lexical-only baseline (files that contain the name
//!   as a word), against the files SCIP says use them; and the share of SCIP's use sites CERAG misses.
//!
//! A definition matches when the file is the same and the line of its name is the same (the line of
//! SCIP's definition occurrence). A file node matches a definition anywhere in that file, and a module
//! declaration (`mod spans;`) matches a module that SCIP defines at its file (`spans.rs`,
//! `spans/mod.rs`). Import edges are recorded on the whole import statement, so they are judged by the
//! SCIP occurrences inside the statement, and an imported name counts as found when an import edge
//! covering it reaches its definition. Supertype edges are judged by the occurrences on the type's
//! header line. A reference whose full symbol has no definition here is matched by its descriptors
//! alone (an indexer may name it after an installed copy of the same package). A local symbol whose
//! declaration is CERAG's target node (a module-level `const f = require(...)`) is a match. A target linked to SCIP's definition by `OVERRIDES` is counted
//! apart (`related`), and precision is reported with and without it.

use crate::model::{EdgeKind, Tier};
use crate::scip;
use crate::table::LinkTable;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Precision counts for one group of edges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Judged {
    /// The target is the definition SCIP names.
    pub correct: u64,
    /// SCIP names another definition in the repository.
    pub wrong_target: u64,
    /// SCIP names another definition that the target overrides or is overridden by: a trait or
    /// interface method where CERAG chose an implementation, or the reverse.
    pub related: u64,
    /// SCIP resolves the site outside the repository.
    pub external: u64,
    /// SCIP resolves the site to a local variable or parameter.
    pub local: u64,
    /// SCIP records nothing at the site.
    pub unjudged: u64,
}

impl Judged {
    /// Edges judged.
    pub fn judged(&self) -> u64 {
        self.correct + self.wrong_target + self.related + self.external + self.local
    }

    /// Precision over judged edges: only the exact definition counts.
    pub fn precision(&self) -> Option<f64> {
        let n = self.judged();
        (n > 0).then(|| self.correct as f64 / n as f64)
    }

    /// Precision that also accepts a definition related by `OVERRIDES`.
    pub fn precision_lenient(&self) -> Option<f64> {
        let n = self.judged();
        (n > 0).then(|| (self.correct + self.related) as f64 / n as f64)
    }

    fn add(&mut self, o: &Judged) {
        self.correct += o.correct;
        self.wrong_target += o.wrong_target;
        self.related += o.related;
        self.external += o.external;
        self.local += o.local;
        self.unjudged += o.unjudged;
    }
}

/// Recall counts for one group of SCIP references.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Found {
    /// SCIP references to definitions in the repository.
    pub gold: u64,
    /// With a `resolved` (or `exact`) CERAG edge to the right definition.
    pub resolved: u64,
    /// With an edge of any tier to the right definition.
    pub any: u64,
}

impl Found {
    /// Recall at `resolved` tier.
    pub fn recall_resolved(&self) -> Option<f64> {
        (self.gold > 0).then(|| self.resolved as f64 / self.gold as f64)
    }

    /// Recall at any tier.
    pub fn recall_any(&self) -> Option<f64> {
        (self.gold > 0).then(|| self.any as f64 / self.gold as f64)
    }

    fn add(&mut self, o: &Found) {
        self.gold += o.gold;
        self.resolved += o.resolved;
        self.any += o.any;
    }
}

/// Candidate sets at sites CERAG resolves only to candidates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct CandidateSets {
    /// Judged sites.
    pub sites: u64,
    /// Sites whose set contains the right target.
    pub contains_truth: u64,
    /// Targets over all judged sites.
    pub targets: u64,
}

/// One language's accuracy.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Language {
    /// Files compared.
    pub files: u64,
    /// Precision of `resolved`-tier edges, by edge kind (`CALLS`, `REFERENCES`, ...).
    pub resolved_by_kind: BTreeMap<String, Judged>,
    /// Precision of `resolved`-tier edges, all kinds.
    pub resolved: Judged,
    /// Precision of candidate-tier edges, edge by edge.
    pub candidate: Judged,
    /// Precision of `inferred`-tier use edges (model-resolved call sites, GRA-091), edge by edge.
    /// Judged on their own, never mixed with the stronger tiers at the same site.
    pub inferred: Judged,
    /// Candidate sets, site by site.
    pub candidate_sets: CandidateSets,
    /// Recall by the symbol kind SCIP names.
    pub recall_by_symbol: BTreeMap<String, Found>,
    /// Recall over methods, functions and types (the definition-resolution figure of GRA-081).
    pub recall_code: Found,
    /// Recall over every non-local reference.
    pub recall_all: Found,
    /// Agreement of exact use-site and target-position pairs against raw SCIP references.
    pub exact: Retrieval,
    /// Judged exact use edges, by graph kind.
    pub exact_by_kind: BTreeMap<String, Retrieval>,
}

/// Impact of one method of finding the files that use a definition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Retrieval {
    /// Files found that SCIP agrees use the definition.
    pub tp: u64,
    /// Files found that SCIP says do not.
    pub fp: u64,
    /// Files SCIP says use it that were not found.
    pub fn_: u64,
}

impl Retrieval {
    /// Precision.
    pub fn precision(&self) -> Option<f64> {
        let n = self.tp + self.fp;
        (n > 0).then(|| self.tp as f64 / n as f64)
    }

    /// Recall.
    pub fn recall(&self) -> Option<f64> {
        let n = self.tp + self.fn_;
        (n > 0).then(|| self.tp as f64 / n as f64)
    }

    /// F1.
    pub fn f1(&self) -> Option<f64> {
        let (p, r) = (self.precision()?, self.recall()?);
        (p + r > 0.0).then(|| 2.0 * p * r / (p + r))
    }

    /// Share of observed or expected pairs the two graphs have in common.
    pub fn agreement(&self) -> Option<f64> {
        let n = self.tp + self.fp + self.fn_;
        (n > 0).then(|| self.tp as f64 / n as f64)
    }

    fn merge(&mut self, other: &Self) {
        self.tp += other.tp;
        self.fp += other.fp;
        self.fn_ += other.fn_;
    }

    fn add(&mut self, found: &BTreeSet<&str>, gold: &BTreeSet<&str>) {
        self.tp += found.intersection(gold).count() as u64;
        self.fp += found.difference(gold).count() as u64;
        self.fn_ += gold.difference(found).count() as u64;
    }
}

/// Impact analysis against ground truth (EVAL-024).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Impact {
    /// Definitions sampled (with uses in other files, and a node in CERAG's graph).
    pub symbols: u64,
    /// CERAG, `resolved` edges only.
    pub resolved: Retrieval,
    /// CERAG, with candidate edges.
    pub with_candidates: Retrieval,
    /// Files that contain the name as a word.
    pub lexical: Retrieval,
    /// SCIP use sites of the sampled definitions.
    pub sites: u64,
    /// Of those, sites with no `resolved` CERAG edge to the definition.
    pub missed_sites_resolved: u64,
    /// Of those, sites with no edge of any tier.
    pub missed_sites_any: u64,
}

/// The accuracy report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Report {
    /// The indexer that wrote the ground truth.
    pub tool: String,
    /// Per language (as the indexer names it).
    pub languages: BTreeMap<String, Language>,
    /// Impact analysis over every language.
    pub impact: Impact,
    /// SCIP documents with no file in CERAG's graph.
    pub documents_not_in_graph: u64,
    /// Up to `Options::examples` sites per outcome (`wrong_target`, `unjudged`, `missed`, ...), for
    /// checking the method by hand: `path:line:col name -> CERAG target | SCIP symbol @ definition`.
    pub examples: BTreeMap<String, Vec<String>>,
}

/// What the comparison needs besides the two graphs.
pub struct Options {
    /// Definitions sampled for impact analysis.
    pub impact_sample: usize,
    /// Files of the repository that the lexical baseline searches (path, text). `None`: those of the
    /// graph that the texts callback returns.
    pub corpus: Option<Vec<String>>,
    /// Examples kept per outcome.
    pub examples: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            impact_sample: 300,
            corpus: None,
            examples: 0,
        }
    }
}

/// An edge judged by a byte range (an import statement, a type header line): start, end, target,
/// tier, kind.
type RangeEdge = (usize, usize, u32, Tier, EdgeKind);

fn site_kind(k: EdgeKind) -> bool {
    matches!(
        k,
        EdgeKind::Calls
            | EdgeKind::Instantiates
            | EdgeKind::References
            | EdgeKind::Imports
            | EdgeKind::Extends
            | EdgeKind::Implements
    )
}

fn compare_exact(
    t: &LinkTable,
    index: &scip::Index,
    texts: &HashMap<String, (String, Vec<usize>)>,
    languages: &HashMap<&str, String>,
    report: &mut Report,
) {
    // Use raw SCIP occurrences, keyed by exact start bytes at both endpoints. Keep
    // multiple global symbols at the same occurrence. The precise graph omits SCIP locals.
    let mut defs = HashMap::<_, BTreeSet<_>>::new();
    let mut uses = Vec::new();
    for doc in &index.documents {
        let path = doc.path.as_str();
        let Some((text, lines)) = texts.get(path) else {
            continue;
        };
        for occ in doc
            .occurrences
            .iter()
            .filter(|o| !o.symbol.is_empty() && !scip::is_local(&o.symbol))
        {
            let line = occ.line as usize;
            let Some(&start) = lines.get(line) else { continue };
            let end = lines.get(line + 1).copied().unwrap_or(text.len());
            let column = scip::byte_column(
                text[start..end].trim_end_matches(['\n', '\r']),
                occ.start,
                doc.encoding,
            );
            let pos = (path, start + column);
            let identity = occ.symbol.as_str();
            if occ.is_definition() {
                defs.entry(identity).or_default().insert(pos);
            } else {
                uses.push((pos, identity));
            }
        }
    }
    let mut gold = BTreeSet::new();
    for (source, identity) in uses {
        if let Some(targets) = defs.get(&identity) {
            gold.extend(targets.iter().map(|&target| (source, target)));
        }
    }
    let edges = (0..t.edges.src.len() as u32)
        .map(|i| t.edge(i))
        .filter(|e| e.tier == Tier::Exact);
    let mut locations = HashMap::<u32, BTreeSet<_>>::new();
    for edge in edges.clone().filter(|e| e.kind == EdgeKind::Defines) {
        locations
            .entry(edge.dst)
            .or_default()
            .insert((t.files[edge.file as usize].as_str(), edge.start as usize));
    }
    let mut observed = BTreeSet::new();
    for edge in edges.filter(|e| {
        matches!(
            e.kind,
            EdgeKind::Calls | EdgeKind::Instantiates | EdgeKind::References | EdgeKind::Imports
        )
    }) {
        let path = t.files[edge.file as usize].as_str();
        let Some(lang) = languages.get(path) else { continue };
        let counts = report.languages.get_mut(lang).expect("language");
        let stats = counts
            .exact_by_kind
            .entry(edge.kind.name().to_string())
            .or_default();
        let source = (path, edge.start as usize);
        let file = t.node_path(edge.dst);
        let mut target = locations.get(&edge.dst).into_iter().flatten().peekable();
        let matched = if target.peek().is_none() {
            let pair = (source, (file, 0));
            observed.insert(pair);
            gold.contains(&pair)
        } else {
            let mut matched = false;
            for &target in target {
                let pair = (source, target);
                observed.insert(pair);
                matched |= gold.contains(&pair);
            }
            matched
        };
        if matched {
            stats.tp += 1;
        } else {
            stats.fp += 1;
        }
    }
    for pair in &observed {
        let language = &languages[pair.0.0];
        let counts = &mut report.languages.get_mut(language).expect("language").exact;
        if gold.contains(pair) {
            counts.tp += 1;
        } else {
            counts.fp += 1;
        }
    }
    for pair in gold.difference(&observed) {
        let language = &languages[pair.0.0];
        report.languages.get_mut(language).expect("language").exact.fn_ += 1;
    }
}

fn lines_of(text: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    v
}

/// Compares a link table with a SCIP index. `text` returns a file's content (at the commit both
/// were built from); paths are relative to the repository root, as in both indexes.
pub fn compare(
    t: &LinkTable,
    idx: &scip::Index,
    mut text: impl FnMut(&str) -> Option<String>,
    opts: &Options,
) -> Report {
    let mut report = Report {
        tool: idx.tool.clone(),
        ..Report::default()
    };
    let file_of: HashMap<&str, u32> = t
        .files
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i as u32))
        .collect();
    // Texts and line starts of compared files.
    let mut texts: HashMap<String, (String, Vec<usize>)> = HashMap::new();
    let mut load = |p: &str, texts: &mut HashMap<String, (String, Vec<usize>)>| {
        if !texts.contains_key(p)
            && let Some(s) = text(p)
        {
            let l = lines_of(&s);
            texts.insert(p.to_string(), (s, l));
        }
    };
    // SCIP: definitions, and occurrences by site.
    let mut defs: HashMap<&str, Vec<(&str, u32)>> = HashMap::new();
    // Local symbols' definitions, per document: a module-level binding (`const f = require(...)` in
    // CommonJS) is a local symbol to some indexers and a node to CERAG.
    let mut local_defs: HashMap<(&str, &str), u32> = HashMap::new();
    type Site<'a> = (&'a str, u32, usize);
    let mut at: HashMap<Site<'_>, (&str, i32)> = HashMap::new();
    let mut doc_lang: HashMap<&str, String> = HashMap::new();
    for d in &idx.documents {
        if !file_of.contains_key(d.path.as_str()) {
            report.documents_not_in_graph += 1;
            continue;
        }
        load(&d.path, &mut texts);
        let lang = if d.language.is_empty() {
            d.path.rsplit('.').next().unwrap_or("").to_string()
        } else {
            d.language.to_lowercase()
        };
        report.languages.entry(lang.clone()).or_default().files += 1;
        doc_lang.insert(&d.path, lang);
        let Some((src, starts)) = texts.get(&d.path) else {
            continue;
        };
        for o in &d.occurrences {
            if o.symbol.is_empty() {
                continue;
            }
            let Some(&ls) = starts.get(o.line as usize) else {
                continue;
            };
            let le = starts.get(o.line as usize + 1).copied().unwrap_or(src.len());
            let line = src[ls..le].trim_end_matches(['\n', '\r']);
            let col = scip::byte_column(line, o.start, d.encoding);
            if o.is_definition() {
                if scip::is_local(&o.symbol) {
                    local_defs.entry((&d.path, &o.symbol)).or_insert(o.line);
                } else {
                    defs.entry(&o.symbol).or_default().push((&d.path, o.line));
                }
            } else {
                at.entry((&d.path, o.line, col)).or_insert((&o.symbol, o.roles));
            }
        }
    }
    compare_exact(t, idx, &texts, &doc_lang, &mut report);
    // Definitions by descriptors alone (the symbol without scheme, manager, package and version): an
    // indexer may name a reference after an installed distribution of the same package (scip-python
    // does when the sample shadows an installed package), so the full symbol has no definition here.
    let descriptors = |sym: &str| -> Option<String> {
        let mut it = sym.splitn(5, ' ');
        let (_, _, _, _, d) = (it.next()?, it.next()?, it.next()?, it.next()?, it.next()?);
        Some(d.to_string())
    };
    let mut by_desc: HashMap<String, Vec<(&str, u32)>> = HashMap::new();
    for (sym, d) in &defs {
        if let Some(k) = descriptors(sym) {
            by_desc.entry(k).or_default().extend(d.iter().copied());
        }
    }
    let lookup = |sym: &str| -> Option<Vec<(&str, u32)>> {
        defs.get(sym)
            .cloned()
            .or_else(|| descriptors(sym).and_then(|k| by_desc.get(&k).cloned()))
    };
    // SCIP occurrences by file and absolute byte offset, for import statements.
    let mut occ_by_file: HashMap<&str, Vec<(usize, &str)>> = HashMap::new();
    for (site, (sym, _)) in &at {
        if let Some((_, starts)) = texts.get(site.0)
            && let Some(&ls) = starts.get(site.1 as usize)
        {
            occ_by_file.entry(site.0).or_default().push((ls + site.2, sym));
        }
    }
    for v in occ_by_file.values_mut() {
        v.sort_unstable();
    }
    // CERAG: edges by site; import edges by statement range.
    let mut sites: BTreeMap<Site<'_>, Vec<(u32, Tier, EdgeKind)>> = BTreeMap::new();
    let mut imports: BTreeMap<&str, Vec<RangeEdge>> = BTreeMap::new();
    for e in 0..t.edges.src.len() as u32 {
        let v = t.edge(e);
        if !site_kind(v.kind) || v.tier == Tier::Exact {
            continue;
        }
        let path = t.files[v.file as usize].as_str();
        let Some((_, starts)) = texts.get(path) else {
            continue;
        };
        let line0 = v.line.saturating_sub(1);
        let Some(&ls) = starts.get(line0 as usize) else {
            continue;
        };
        if v.kind == EdgeKind::Imports {
            imports
                .entry(path)
                .or_default()
                .push((v.start as usize, v.end as usize, v.dst, v.tier, v.kind));
            continue;
        }
        // A supertype edge is recorded at the declared type; its supertypes are on the header line.
        if matches!(v.kind, EdgeKind::Extends | EdgeKind::Implements) {
            let le = starts.get(line0 as usize + 1).copied().unwrap_or(usize::MAX);
            imports
                .entry(path)
                .or_default()
                .push((ls, le, v.dst, v.tier, v.kind));
            continue;
        }
        let col = (v.start as usize).saturating_sub(ls);
        sites
            .entry((path, line0, col))
            .or_default()
            .push((v.dst, v.tier, v.kind));
    }
    // The file stem a module is named after: `a/spans.rs` and `a/spans/mod.rs` are `spans`.
    let module_name = |p: &str| -> String {
        let mut parts: Vec<&str> = p.split('/').collect();
        let file = parts.pop().unwrap_or("");
        let stem = file.rsplit_once('.').map_or(file, |x| x.0);
        if matches!(stem, "mod" | "lib" | "main" | "__init__" | "index") {
            parts.pop().unwrap_or(stem).to_string()
        } else {
            stem.to_string()
        }
    };
    let matches = |dst: u32, sym_defs: &[(&str, u32)]| -> bool {
        let path = t.node_path(dst);
        if (dst as usize) < t.files.len() {
            return sym_defs.iter().any(|(p, _)| *p == path);
        }
        let line = t.nodes.line[dst as usize];
        if sym_defs.iter().any(|(p, l)| *p == path && l + 1 == line) {
            return true;
        }
        // A module declaration and the module's file are one module.
        matches!(
            t.node_kind(dst),
            crate::model::NodeKind::Symbol(cerag_facts::SymbolKind::Module)
        ) && sym_defs
            .iter()
            .any(|(p, l)| *l == 0 && module_name(p) == t.nodes.name[dst as usize])
    };
    let node_at: HashMap<(&str, u32), u32> = (t.files.len() as u32..t.len() as u32)
        .map(|n| ((t.node_path(n), t.nodes.line[n as usize]), n))
        .collect();
    // Linked by OVERRIDES, either way.
    let related = |dst: u32, sym_defs: &[(&str, u32)]| -> bool {
        sym_defs.iter().any(|(p, l)| {
            node_at.get(&(*p, l + 1)).is_some_and(|&n| {
                t.out_edges(dst)
                    .any(|e| e.kind == EdgeKind::Overrides && e.dst == n)
                    || t.in_edges(dst)
                        .any(|e| e.kind == EdgeKind::Overrides && e.src == n)
            })
        })
    };
    // Import edges covering a byte offset.
    let covering = |path: &str, abs: usize| -> Vec<(u32, Tier)> {
        imports
            .get(path)
            .map(|v| {
                v.iter()
                    .filter(|(s, e, _, _, _)| *s <= abs && abs < *e)
                    .map(|(_, _, d, t, _)| (*d, *t))
                    .collect()
            })
            .unwrap_or_default()
    };
    // Precision.
    for (site, all) in &sites {
        let Some(lang) = doc_lang.get(site.0) else {
            continue;
        };
        let truth = at.get(site);
        let (inferred, edges): (Vec<_>, Vec<_>) = all.iter().copied().partition(|e| e.1 == Tier::Inferred);
        let best = edges.iter().map(|e| e.1).max().unwrap_or(Tier::Candidate);
        let at_best: Vec<&(u32, Tier, EdgeKind)> = edges.iter().filter(|e| e.1 == best).collect();
        let judge = |dst: u32| -> Judged {
            let mut j = Judged::default();
            match truth {
                None => j.unjudged = 1,
                // The local's own declaration, when CERAG has it as a node, is the right target.
                Some((sym, _))
                    if scip::is_local(sym)
                        && local_defs.get(&(site.0, *sym)).is_some_and(|l| {
                            t.node_path(dst) == site.0 && t.nodes.line[dst as usize] == l + 1
                        }) =>
                {
                    j.correct = 1
                }
                Some((sym, _)) if scip::is_local(sym) => j.local = 1,
                Some((sym, _)) => match lookup(sym) {
                    None => j.external = 1,
                    Some(d) if matches(dst, &d) => j.correct = 1,
                    Some(d) if related(dst, &d) => j.related = 1,
                    Some(_) => j.wrong_target = 1,
                },
            }
            j
        };
        if !inferred.is_empty() {
            let lr = report.languages.get_mut(lang).expect("language");
            for e in &inferred {
                lr.inferred.add(&judge(e.0));
            }
        }
        if edges.is_empty() {
            continue;
        }
        let name_at = |site: &Site<'_>| -> String {
            texts
                .get(site.0)
                .and_then(|(s, st)| {
                    let a = st.get(site.1 as usize)? + site.2;
                    let rest = s.get(a..)?;
                    let end = rest
                        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .unwrap_or(rest.len());
                    Some(rest[..end].to_string())
                })
                .unwrap_or_default()
        };
        let note = |outcome: &str, dst: u32, report: &mut Report| {
            if opts.examples == 0 {
                return;
            }
            let v = report.examples.entry(outcome.to_string()).or_default();
            if v.len() < opts.examples {
                let truth_s = truth.map(|(s, _)| {
                    let d = lookup(s)
                        .and_then(|d| d.first().copied())
                        .map(|(p, l)| format!("{p}:{}", l + 1))
                        .unwrap_or_default();
                    format!("{s} @ {d}")
                });
                v.push(format!(
                    "{}:{}:{} {} -> {}:{} {} | {}",
                    site.0,
                    site.1 + 1,
                    site.2,
                    name_at(site),
                    t.node_path(dst),
                    t.nodes.line[dst as usize],
                    t.nodes.qualified[dst as usize],
                    truth_s.unwrap_or_else(|| "nothing at this site".into())
                ));
            }
        };
        if best >= Tier::Resolved {
            for e in at_best {
                let j = judge(e.0);
                let outcome = if j.correct > 0 {
                    None
                } else if j.related > 0 {
                    Some("related")
                } else if j.wrong_target > 0 {
                    Some("wrong_target")
                } else if j.external > 0 {
                    Some("external")
                } else if j.local > 0 {
                    Some("local")
                } else {
                    Some("unjudged")
                };
                if let Some(o) = outcome {
                    note(&format!("{o} {}", e.2.name()), e.0, &mut report);
                }
                let lr = report.languages.get_mut(lang).expect("language");
                lr.resolved.add(&j);
                lr.resolved_by_kind
                    .entry(e.2.name().to_string())
                    .or_default()
                    .add(&j);
            }
        } else {
            let lr = report.languages.get_mut(lang).expect("language");
            for e in &at_best {
                lr.candidate.add(&judge(e.0));
            }
            if let Some((sym, _)) = truth
                && let Some(d) = lookup(sym)
            {
                lr.candidate_sets.sites += 1;
                lr.candidate_sets.targets += at_best.len() as u64;
                if at_best.iter().any(|e| matches(e.0, &d)) {
                    lr.candidate_sets.contains_truth += 1;
                }
            }
        }
    }
    // Import and supertype edges, by the occurrences inside their statement or header line.
    for (path, edges) in &imports {
        let Some(lang) = doc_lang.get(path) else { continue };
        let occs = occ_by_file.get(path).map(Vec::as_slice).unwrap_or(&[]);
        for &(s0, e0, dst, tier, kind) in edges {
            let lo = occs.partition_point(|o| o.0 < s0);
            let hi = occs.partition_point(|o| o.0 < e0);
            let inside = &occs[lo..hi];
            let mut j = Judged::default();
            let in_repo: Vec<Vec<(&str, u32)>> = inside
                .iter()
                .filter(|o| !scip::is_local(o.1))
                .filter_map(|o| lookup(o.1))
                .collect();
            if in_repo.iter().any(|d| matches(dst, d)) {
                j.correct = 1;
            } else if in_repo.iter().any(|d| related(dst, d)) {
                j.related = 1;
            } else if !in_repo.is_empty() {
                j.wrong_target = 1;
            } else if !inside.is_empty() {
                j.external = 1;
            } else {
                j.unjudged = 1;
            }
            let lr = report.languages.get_mut(lang).expect("language");
            if tier >= Tier::Resolved {
                lr.resolved.add(&j);
                lr.resolved_by_kind
                    .entry(kind.name().to_string())
                    .or_default()
                    .add(&j);
            } else {
                lr.candidate.add(&j);
            }
        }
    }
    // Recall.
    for (site, (sym, _)) in &at {
        if scip::is_local(sym) {
            continue;
        }
        let Some(d) = lookup(sym) else { continue };
        let d = d.as_slice();
        let Some(lang) = doc_lang.get(site.0) else {
            continue;
        };
        let edges = sites.get(site);
        let abs = texts
            .get(site.0)
            .and_then(|(_, st)| st.get(site.1 as usize))
            .map(|ls| ls + site.2);
        let via_import = abs.map(|a| covering(site.0, a)).unwrap_or_default();
        let hit = |min: Tier| {
            edges.is_some_and(|es| es.iter().any(|e| e.1 >= min && matches(e.0, d)))
                || via_import.iter().any(|(dst, t)| *t >= min && matches(*dst, d))
        };
        let f = Found {
            gold: 1,
            resolved: hit(Tier::Resolved) as u64,
            any: hit(Tier::Inferred) as u64,
        };
        let kind = scip::kind(sym);
        if f.resolved == 0 && opts.examples > 0 && matches!(kind, "method" | "type") {
            let v = report.examples.entry(format!("missed {kind}")).or_default();
            if v.len() < opts.examples {
                let d = d
                    .first()
                    .map(|(p, l)| format!("{p}:{}", l + 1))
                    .unwrap_or_default();
                let have: Vec<String> = edges
                    .map(|es| {
                        es.iter()
                            .map(|e| format!("{} {}", e.2.name(), e.1.name()))
                            .collect()
                    })
                    .unwrap_or_default();
                v.push(format!(
                    "{}:{}:{} {sym} @ {d}; CERAG at site: {have:?}",
                    site.0,
                    site.1 + 1,
                    site.2
                ));
            }
        }
        let lr = report.languages.get_mut(lang).expect("language");
        lr.recall_by_symbol.entry(kind.to_string()).or_default().add(&f);
        lr.recall_all.add(&f);
        if matches!(kind, "method" | "type") {
            lr.recall_code.add(&f);
        }
    }
    // Impact: definitions of methods and types used in other files.
    let mut uses: BTreeMap<&str, Vec<Site<'_>>> = BTreeMap::new();
    for (site, (sym, _)) in &at {
        if !scip::is_local(sym) && lookup(sym).is_some() {
            uses.entry(sym).or_default().push(*site);
        }
    }
    let mut candidates: Vec<(&str, u32, &str, u32)> = Vec::new();
    for (sym, sites_of) in &uses {
        let Some(d) = lookup(sym) else { continue };
        if d.len() != 1 || !matches!(scip::kind(sym), "method" | "type") {
            continue;
        }
        let (dp, dl) = d[0];
        if !sites_of.iter().any(|s| s.0 != dp) {
            continue;
        }
        if let Some(&n) = node_at.get(&(dp, dl + 1)) {
            candidates.push((sym, n, dp, dl));
        }
    }
    let step = (candidates.len() / opts.impact_sample.max(1)).max(1);
    let sample: Vec<_> = candidates
        .into_iter()
        .step_by(step)
        .take(opts.impact_sample)
        .collect();
    // The corpus the lexical baseline searches: every compared file.
    let corpus: Vec<String> = opts
        .corpus
        .clone()
        .unwrap_or_else(|| doc_lang.keys().map(|p| p.to_string()).collect());
    for p in &corpus {
        load(p, &mut texts);
    }
    for (sym, n, dp, dl) in sample {
        let gold_sites = &uses[sym];
        let gold: BTreeSet<&str> = gold_sites.iter().map(|s| s.0).filter(|p| *p != dp).collect();
        let found = |min: Tier| -> BTreeSet<&str> {
            t.in_edges(n)
                .filter(|e| site_kind(e.kind) && e.tier >= min)
                .map(|e| t.files[e.file as usize].as_str())
                .filter(|p| *p != dp)
                .collect()
        };
        // The name: the text of the definition occurrence's line around the symbol's display name.
        let name = t.nodes.name[n as usize].as_str();
        let lexical: BTreeSet<&str> = corpus
            .iter()
            .filter(|p| p.as_str() != dp)
            .filter(|p| texts.get(p.as_str()).is_some_and(|(s, _)| contains_word(s, name)))
            .map(String::as_str)
            .collect();
        let imp = &mut report.impact;
        imp.symbols += 1;
        imp.resolved.add(&found(Tier::Resolved), &gold);
        imp.with_candidates.add(&found(Tier::Inferred), &gold);
        imp.lexical.add(&lexical, &gold);
        for s in gold_sites {
            imp.sites += 1;
            let es = sites.get(s);
            let d = [(dp, dl)];
            let abs = texts
                .get(s.0)
                .and_then(|(_, st)| st.get(s.1 as usize))
                .map(|ls| ls + s.2);
            let via = abs.map(|a| covering(s.0, a)).unwrap_or_default();
            let hit = |min: Tier| {
                es.is_some_and(|es| es.iter().any(|e| e.1 >= min && matches(e.0, &d)))
                    || via.iter().any(|(dst, t)| *t >= min && matches(*dst, &d))
            };
            if !hit(Tier::Resolved) {
                imp.missed_sites_resolved += 1;
            }
            if !hit(Tier::Inferred) {
                imp.missed_sites_any += 1;
            }
        }
    }
    report
}

/// Whether `name` occurs in `text` as a whole identifier.
fn contains_word(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + name.len()..].chars().next();
        !before.is_some_and(ident) && !after.is_some_and(ident)
    })
}

impl Report {
    /// Totals over languages.
    pub fn totals(&self) -> Language {
        let mut t = Language::default();
        for l in self.languages.values() {
            t.files += l.files;
            t.resolved.add(&l.resolved);
            t.candidate.add(&l.candidate);
            t.inferred.add(&l.inferred);
            t.recall_code.add(&l.recall_code);
            t.recall_all.add(&l.recall_all);
            t.exact.merge(&l.exact);
            for (kind, counts) in &l.exact_by_kind {
                t.exact_by_kind.entry(kind.clone()).or_default().merge(counts);
            }
            t.candidate_sets.sites += l.candidate_sets.sites;
            t.candidate_sets.contains_truth += l.candidate_sets.contains_truth;
            t.candidate_sets.targets += l.candidate_sets.targets;
            for (k, v) in &l.resolved_by_kind {
                t.resolved_by_kind.entry(k.clone()).or_default().add(v);
            }
            for (k, v) in &l.recall_by_symbol {
                t.recall_by_symbol.entry(k.clone()).or_default().add(v);
            }
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_whole_identifiers() {
        assert!(contains_word("let x = run(1);", "run"));
        assert!(!contains_word("let x = rerun(1);", "run"));
        assert!(!contains_word("running", "run"));
        assert!(contains_word("é run", "run"));
    }

    #[test]
    fn retrieval_metrics() {
        let mut r = Retrieval::default();
        let found: BTreeSet<&str> = ["a", "b"].into();
        let gold: BTreeSet<&str> = ["b", "c"].into();
        r.add(&found, &gold);
        assert_eq!((r.tp, r.fp, r.fn_), (1, 1, 1));
        assert_eq!(r.f1(), Some(0.5));
    }
}
