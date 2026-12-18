//! The inference layer (BP-54): edges static analysis cannot give, each labelled with its tier, rule
//! and origin, attached to a generation beside the static graph and never in place of it.
//!
//! - **Analyser flows** (GRA-025, GRA-035): SARIF from CodeQL, Joern or Semgrep becomes `FLOWS_TO`
//!   edges between the symbols that enclose consecutive steps, and, for security queries, a `TAINTS`
//!   edge from the source's symbol to the sink's. The tier follows the analyser's guarantee
//!   ([`cerag_link::sarif::guarantee`]).
//! - **Model-resolved calls** (GRA-091): a model's choice among the candidates static analysis kept,
//!   tier `inferred`, with the model identifier. They are stored as soon as they are made but applied
//!   to the graph only for a language whose measured precision against compiler-grade ground truth
//!   passed ([`Precision::enabled`]).
//! - **Inferred taint** (GRA-094): model-proposed source, sink and sanitiser specifications, and the
//!   `TAINTS` edges of tier `inferred` they imply; findings for review, never proof of safety.

use crate::runtime::Source;
use crate::{GenerationKind, GenerationRecord, Index, IndexError, Result, graph};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_git::Repo;
use cerag_link::model::Rule;
use cerag_link::table::LayerEdge;
use cerag_link::taint::{self, Spec};
use cerag_link::{EdgeKind, LinkTable, Tier, sarif};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The generation index the layer is published under.
pub const INDEX: &str = "inference-v1";
/// Most edges of each kind in the layer.
pub const MAX_EDGES: usize = 200_000;
/// Precision a language must reach before model-resolved calls are applied to its graph.
pub const THRESHOLD: f64 = 0.9;
/// Judged sites a language needs before its precision counts.
pub const MIN_JUDGED: u64 = 50;

/// One analyser run imported.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Import {
    /// Analyser name.
    pub tool: String,
    /// Its version.
    pub version: String,
    /// Languages the run declares.
    pub languages: Vec<String>,
    /// Tier its flows were recorded at.
    pub tier: Tier,
    /// Code flows read.
    pub flows: usize,
    /// Edges added.
    pub edges: usize,
    /// Results without a code flow.
    pub without_flow: usize,
    /// Flows with a location that could not be read or is outside the repository.
    pub unreadable: usize,
    /// Flows with a step in a file the generation does not index.
    pub unanchored: usize,
}

/// An analyser's edge, with where it came from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AnalyserEdge {
    /// The edge.
    pub edge: LayerEdge,
    /// Analyser name.
    pub tool: String,
    /// The analyser's rule (query) identifier.
    pub rule: String,
}

/// A model-resolved call.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ModelCall {
    /// The edge (tier `inferred`, rule `ModelResolved`).
    pub edge: LayerEdge,
    /// The model that chose it.
    pub model: String,
    /// The language of the calling file.
    pub language: String,
}

/// Measured precision of one model's choices for one language (GRA-091, EXIT: reported before
/// any is enabled).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Precision {
    /// Language.
    pub language: String,
    /// Model.
    pub model: String,
    /// The ground truth: the SCIP indexer and version.
    pub ground_truth: String,
    /// Commit measured.
    pub commit: String,
    /// Open sites asked about.
    pub sites: u64,
    /// Sites where the model chose a candidate.
    pub chosen: u64,
    /// Sites where it abstained.
    pub abstained: u64,
    /// Chosen edges whose site the ground truth records.
    pub judged: u64,
    /// The choice is the definition the ground truth names.
    pub correct: u64,
    /// The ground truth names another definition in the repository.
    pub wrong_target: u64,
    /// The ground truth names a definition the choice overrides or is overridden by.
    pub related: u64,
    /// The ground truth resolves the site outside the repository or to a local.
    pub outside: u64,
    /// Chosen edges at sites the ground truth does not record.
    pub unjudged: u64,
    /// `correct / judged`.
    pub precision: Option<f64>,
    /// At the open sites the ground truth judges, how often the candidate set held the right target.
    pub candidate_set_contains_truth: Option<f64>,
    /// The threshold applied.
    pub threshold: f64,
    /// Judged sites required.
    pub min_judged: u64,
    /// Whether model-resolved calls for this language are applied to the graph.
    pub enabled: bool,
}

impl Precision {
    /// Decides enablement: enough judged sites, and precision at or above the threshold.
    pub fn decide(mut self) -> Self {
        self.precision = (self.judged > 0).then(|| self.correct as f64 / self.judged as f64);
        self.enabled = self.judged >= self.min_judged && self.precision.is_some_and(|p| p >= self.threshold);
        self
    }
}

/// The inference evidence attached to a generation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    /// Analyser runs imported.
    pub imports: Vec<Import>,
    /// Analyser flows.
    pub flows: Vec<AnalyserEdge>,
    /// Model-resolved calls, applied only for enabled languages.
    pub calls: Vec<ModelCall>,
    /// Measured precision, by language and model.
    pub precision: Vec<Precision>,
    /// Accepted taint specifications.
    pub specs: Vec<Spec>,
    /// Inferred taint flows.
    pub taint: Vec<LayerEdge>,
}

impl Layer {
    /// Whether `model`'s calls are applied for `language`.
    pub fn enabled(&self, language: &str, model: &str) -> bool {
        self.precision
            .iter()
            .any(|p| p.language == language && p.model == model && p.enabled)
    }

    /// The edges this layer adds to a graph.
    pub fn edges(&self) -> Vec<LayerEdge> {
        let mut v: Vec<LayerEdge> = self.flows.iter().map(|f| f.edge.clone()).collect();
        v.extend(self.taint.iter().cloned());
        v.extend(
            self.calls
                .iter()
                .filter(|c| self.enabled(&c.language, &c.model))
                .map(|c| c.edge.clone()),
        );
        v
    }

    /// The graph with this layer's edges.
    pub fn apply(&self, table: LinkTable) -> LinkTable {
        let edges = self.edges();
        if edges.is_empty() {
            table
        } else {
            table.with_layer(&edges)
        }
    }
}

fn invalid(reason: &str) -> IndexError {
    IndexError::Corrupt(reason.into())
}

/// Reads the inference layer.
pub fn load<S: SegmentStore>(store: &S, generation: &GenerationRecord) -> Result<Option<Layer>> {
    let Some(keys) = generation.indexes.get(INDEX) else {
        return Ok(None);
    };
    let key = keys
        .first()
        .and_then(|h| SegmentKey::from_hex(h))
        .ok_or_else(|| invalid("invalid inference layer key"))?;
    store
        .get(&key)?
        .ok_or_else(|| invalid("missing inference layer"))
        .map(Some)
}

fn base_of(index: &Index, base: &GenerationRecord) -> Result<(LinkTable, Layer)> {
    if base.kind != GenerationKind::Base {
        return Err(invalid("inference evidence requires a committed generation"));
    }
    let table = graph::load_base(&index.store, base)?.ok_or_else(|| invalid("missing base graph"))?;
    let layer = load(&index.store, base)?.unwrap_or_default();
    Ok((table, layer))
}

fn publish(
    index: &Index,
    base: &GenerationRecord,
    reference: &str,
    mut layer: Layer,
) -> Result<GenerationRecord> {
    layer.flows.sort_unstable();
    layer.flows.dedup();
    layer.calls.sort_unstable();
    layer.calls.dedup();
    layer.taint.sort_unstable();
    layer.taint.dedup();
    layer.specs.sort_unstable();
    layer.specs.dedup();
    if layer.flows.len() > MAX_EDGES || layer.calls.len() > MAX_EDGES || layer.taint.len() > MAX_EDGES {
        return Err(invalid("inference layer exceeds the evidence limit"));
    }
    graph::attach(index, base, reference, INDEX, "cerag inference layer v1", &layer)
}

/// Imports SARIF logs (their text). A new run of an analyser replaces that analyser's earlier flows.
pub fn import_sarif(
    index: &Index,
    repo: &Repo,
    base: &GenerationRecord,
    reference: &str,
    logs: &[String],
) -> Result<(GenerationRecord, Vec<Import>)> {
    let (table, mut layer) = base_of(index, base)?;
    let files: BTreeMap<_, _> = index.files(&base.id)?.into_iter().collect();
    let root = repo.path().to_string_lossy().into_owned();
    let mut sources: BTreeMap<String, Option<Source>> = BTreeMap::new();
    let mut imports: Vec<Import> = Vec::new();
    let mut added: Vec<AnalyserEdge> = Vec::new();
    for text in logs {
        let report = sarif::read(text, &root).map_err(|e| invalid(&format!("SARIF: {e}")))?;
        let mut by_tool: BTreeMap<(String, String), Import> = BTreeMap::new();
        for flow in &report.flows {
            let language = report
                .languages
                .first()
                .cloned()
                .unwrap_or_else(|| cerag_link::callsites::language(&flow.steps[0].path).to_string());
            let tier = sarif::guarantee(&flow.tool, Some(&language));
            let imp = by_tool
                .entry((flow.tool.clone(), flow.version.clone()))
                .or_insert_with(|| Import {
                    tool: flow.tool.clone(),
                    version: flow.version.clone(),
                    languages: report.languages.clone(),
                    tier,
                    flows: 0,
                    edges: 0,
                    without_flow: report.without_flow,
                    unreadable: report.unreadable,
                    unanchored: 0,
                });
            imp.flows += 1;
            // Anchor every step to its enclosing symbol.
            let mut anchored = Vec::with_capacity(flow.steps.len());
            for s in &flow.steps {
                if !sources.contains_key(&s.path) {
                    let src = match files.get(&s.path) {
                        Some(rec) if crate::runtime::eligible(rec) => {
                            Source::read(index, repo, &table, &s.path, rec)?
                        }
                        _ => None,
                    };
                    sources.insert(s.path.clone(), src);
                }
                let Some(Some(src)) = sources.get(&s.path) else {
                    break;
                };
                let Some(at) = src.offset(s.line, s.column) else {
                    break;
                };
                anchored.push((src.enclosing(s.line), s, at));
            }
            if anchored.len() != flow.steps.len() {
                imp.unanchored += 1;
                continue;
            }
            let edge = |from: u32, to: u32, kind: EdgeKind, s: &sarif::Step, at: u32| AnalyserEdge {
                edge: LayerEdge {
                    from: table.nodes.key[from as usize].clone(),
                    to: table.nodes.key[to as usize].clone(),
                    kind,
                    tier,
                    path: s.path.clone(),
                    start: at,
                    end: at,
                    line: s.line,
                    rule: Rule::AnalyserFlow,
                },
                tool: flow.tool.clone(),
                rule: flow.rule.clone(),
            };
            for w in anchored.windows(2) {
                if w[0].0 != w[1].0 {
                    added.push(edge(w[0].0, w[1].0, EdgeKind::FlowsTo, w[1].1, w[1].2));
                    imp.edges += 1;
                }
            }
            if flow.security {
                let (first, last) = (anchored[0], anchored[anchored.len() - 1]);
                added.push(edge(first.0, last.0, EdgeKind::Taints, last.1, last.2));
                imp.edges += 1;
            }
        }
        imports.extend(by_tool.into_values());
    }
    let tools: BTreeSet<&str> = imports.iter().map(|i| i.tool.as_str()).collect();
    layer.flows.retain(|f| !tools.contains(f.tool.as_str()));
    layer.imports.retain(|i| !tools.contains(i.tool.as_str()));
    layer.flows.extend(added);
    layer.imports.extend(imports.iter().cloned());
    Ok((publish(index, base, reference, layer)?, imports))
}

/// Records model-resolved calls and their measured precision. Calls and precision of the same model
/// replace the earlier ones for the languages given.
pub fn record_calls(
    index: &Index,
    base: &GenerationRecord,
    reference: &str,
    calls: Vec<ModelCall>,
    precision: Vec<Precision>,
) -> Result<GenerationRecord> {
    let (_, mut layer) = base_of(index, base)?;
    let replaced: BTreeSet<(String, String)> = calls
        .iter()
        .map(|c| (c.language.clone(), c.model.clone()))
        .chain(precision.iter().map(|p| (p.language.clone(), p.model.clone())))
        .collect();
    layer
        .calls
        .retain(|c| !replaced.contains(&(c.language.clone(), c.model.clone())));
    layer
        .precision
        .retain(|p| !replaced.contains(&(p.language.clone(), p.model.clone())));
    layer.calls.extend(calls);
    layer.precision.extend(precision);
    publish(index, base, reference, layer)
}

/// Records taint specifications (replacing earlier ones) and the flows they imply over the static
/// graph. Returns the generation, the specifications dropped as unknown, and the flows derived.
pub fn record_taint(
    index: &Index,
    base: &GenerationRecord,
    reference: &str,
    specs: &[Spec],
) -> Result<(GenerationRecord, usize, usize)> {
    let (table, mut layer) = base_of(index, base)?;
    let (ok, dropped) = taint::validate(&table, specs);
    layer.taint = taint::flows(&table, &ok);
    layer.specs = ok;
    let flows = layer.taint.len();
    Ok((publish(index, base, reference, layer)?, dropped, flows))
}
