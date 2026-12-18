//! A same-commit runtime layer built from CI coverage and isolated test samples.

use crate::manifest::FileRecord;
use crate::{GenerationKind, GenerationRecord, Index, IndexError, Result, graph};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_git::Repo;
use cerag_link::model::{Rule, file_key};
use cerag_link::table::LayerEdge;
use cerag_link::{EdgeKind, LinkTable, Tier};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::process::Stdio;

/// Generation index containing runtime evidence.
pub const INDEX: &str = "runtime-v2";
/// Maximum coverage lines and calls accepted in one attachment.
pub const MAX_POINTS: usize = 200_000;
const SOURCE_CAP: u64 = 2 << 20;
const SOURCE_BUDGET: u64 = 64 << 20;

/// A one-based position in a committed repository file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Point {
    /// Repository-relative path.
    pub path: String,
    /// One-based line.
    pub line: u32,
}

/// A Python call, located by the caller's live line and the callee's definition line.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Call {
    /// Calling frame and line.
    pub from: Point,
    /// Python code object name for the caller.
    pub caller: String,
    /// Entered function.
    pub to: Point,
    /// Python code object name for the callee.
    pub callee: String,
}

/// Evidence from running one explicitly selected test.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// Indexed test ID, `path#qualified` or test file path.
    pub test: String,
    /// Hit lines of this run.
    pub covered: Vec<Point>,
    /// Calls captured in this run.
    pub calls: Vec<Call>,
}

/// Inclusive line-range coverage. Aggregate coverage has no test identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Range {
    /// Stable test node key, when the test has been identified.
    pub test: Option<String>,
    /// File executed.
    pub path: String,
    /// First hit line.
    pub start: u32,
    /// Last hit line.
    pub end: u32,
}

/// The evidence attached to a generation.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Layer {
    /// Coverage normalized to this commit.
    pub ranges: Vec<Range>,
    /// Symbol-level coverage and reported calls.
    pub edges: Vec<LayerEdge>,
}

fn invalid(reason: &str) -> IndexError {
    IndexError::Corrupt(reason.into())
}

/// Reads the runtime layer.
pub fn load<S: SegmentStore>(store: &S, generation: &GenerationRecord) -> Result<Option<Layer>> {
    let Some(keys) = generation.indexes.get(INDEX) else {
        return Ok(None);
    };
    let key = keys
        .first()
        .and_then(|h| SegmentKey::from_hex(h))
        .ok_or_else(|| invalid("invalid runtime layer key"))?;
    store
        .get(&key)?
        .ok_or_else(|| invalid("missing runtime layer"))
        .map(Some)
}

/// Resolves a runtime test identity only when it has an unambiguous indexed case.
pub fn test_key(table: &LinkTable, name: &str) -> Option<String> {
    let mut choices = table.tests.cases.iter().copied().filter(|&node| {
        let n = node as usize;
        let path = table.node_path(node);
        let qualified = &table.nodes.qualified[n];
        let file_level = table.nodes.file[n] == node;
        let module = path
            .rsplit_once('.')
            .map_or(path, |(stem, _)| stem)
            .replace('/', ".");
        (file_level && path == name)
            || (!file_level
                && (qualified == name
                    || table.nodes.name[n] == name
                    || name.split_once('#') == Some((path, qualified.as_str()))
                    || name.split_once("::") == Some((module.as_str(), qualified.as_str()))))
    });
    let node = choices.next()?;
    choices
        .next()
        .is_none()
        .then(|| table.nodes.key[node as usize].clone())
}

/// Resolves a sample identity, rejecting individual cases for JavaScript file runs.
pub fn sample_test_key(table: &LinkTable, name: &str) -> Option<String> {
    let key = test_key(table, name)?;
    let node = table.find(&key)?;
    let path = table.node_path(node);
    let js = path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| matches!(ext, "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "mts" | "cts"));
    (!js || (path == name && table.node_kind(node) == cerag_link::NodeKind::File)).then_some(key)
}

#[derive(Clone, Copy)]
struct SymbolRange {
    node: u32,
    start: u32,
    end: u32,
}

pub(crate) struct Source {
    lines: Vec<u32>,
    bytes: u32,
    symbols: Vec<SymbolRange>,
    pub(crate) file: u32,
}

impl Source {
    pub(crate) fn read(
        index: &Index,
        repo: &Repo,
        table: &LinkTable,
        path: &str,
        rec: &FileRecord,
    ) -> Result<Option<Self>> {
        let Some(file) = table.find(&file_key(path)) else {
            return Ok(None);
        };
        let raw = repo.read_blob(&rec.blob_oid, SOURCE_CAP)?;
        let (_, Some(text)) = cerag_classify::scan::decode(&raw) else {
            return Ok(None);
        };
        let mut lines = vec![0];
        lines.extend(
            text.bytes()
                .enumerate()
                .filter_map(|(i, b)| (b == b'\n' && i + 1 < text.len()).then_some((i + 1) as u32)),
        );
        let symbols = if let Some(facts) = crate::precise::facts(&index.store, rec)? {
            let mut at = BTreeMap::new();
            let mut pending = vec![file];
            while let Some(n) = pending.pop() {
                for edge in table.out_edges_with_hidden(n, true).filter(|e| {
                    matches!(e.kind, EdgeKind::Defines | EdgeKind::Contains) && e.tier != Tier::Exact
                }) {
                    if at.insert(edge.start, edge.dst).is_none() {
                        pending.push(edge.dst);
                    }
                }
            }
            facts
                .outline
                .iter()
                .filter_map(|s| {
                    Some(SymbolRange {
                        node: *at.get(&s.name_range.start)?,
                        start: lines.partition_point(|&b| b <= s.body_range.start) as u32,
                        end: lines.partition_point(|&b| b <= s.body_range.end.saturating_sub(1)) as u32,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Some(Self {
            lines,
            bytes: text.len() as u32,
            symbols,
            file,
        }))
    }

    /// The innermost symbol whose body spans `line`; the file when none does.
    pub(crate) fn enclosing(&self, line: u32) -> u32 {
        self.symbols
            .iter()
            .filter(|s| s.start <= line && line <= s.end)
            .min_by_key(|s| s.end - s.start)
            .map_or(self.file, |s| s.node)
    }

    /// Byte offset of a 1-based line and column (columns count bytes, 1-based).
    pub(crate) fn offset(&self, line: u32, column: u32) -> Option<u32> {
        let start = *self.lines.get(line.checked_sub(1)? as usize)?;
        Some((start + column.saturating_sub(1)).min(self.bytes))
    }

    fn range(&self, first: u32, last: u32) -> Option<(u32, u32)> {
        if first > last || last as usize > self.lines.len() {
            return None;
        }
        let start = *self.lines.get(first.checked_sub(1)? as usize)?;
        let end = self.lines.get(last as usize).copied().unwrap_or(self.bytes);
        Some((start, end))
    }

    fn symbol(&self, table: &LinkTable, line: u32, name: &str) -> Option<u32> {
        self.symbols
            .iter()
            .filter(|s| s.start <= line && line <= s.end && table.nodes.name[s.node as usize] == name)
            .min_by_key(|s| s.end - s.start)
            .map(|s| s.node)
    }
}

#[derive(Clone, Copy)]
struct Hunk {
    old: u32,
    new: u32,
    old_len: u32,
    new_len: u32,
}

fn hunk(line: &str) -> Option<Hunk> {
    fn span(part: &str, prefix: char) -> Option<(u32, u32)> {
        let part = part.strip_prefix(prefix)?;
        let (start, count) = part.split_once(',').unwrap_or((part, "1"));
        let len = count.parse().ok()?;
        let start: u32 = start.parse().ok()?;
        Some((start.checked_add(u32::from(len == 0))?, len))
    }
    let mut ws = line.strip_prefix("@@ ")?.split_whitespace();
    let (old, old_len) = span(ws.next()?, '-')?;
    let (new, new_len) = span(ws.next()?, '+')?;
    (ws.next()? == "@@").then_some(Hunk {
        old,
        new,
        old_len,
        new_len,
    })
}

fn forward(line: u32, hunks: &[Hunk]) -> Option<u32> {
    let i = hunks.partition_point(|h| h.old <= line);
    if i == 0 {
        return Some(line);
    }
    let h = hunks[i - 1];
    let after = line.checked_sub(h.old.checked_add(h.old_len)?)?;
    h.new.checked_add(h.new_len)?.checked_add(after)
}

fn diff(repo: &Repo, from: &str, to: &str, path: &str) -> Result<Vec<Hunk>> {
    let mut process = cerag_git::git_command(Some(repo.path()))
        .args([
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--text",
            "--no-color",
            "--diff-algorithm=myers",
            "--no-indent-heuristic",
            "--unified=0",
            from,
            to,
            "--",
            path,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| invalid("could not launch Git for runtime coverage mapping"))?;
    let mut bytes = Vec::new();
    let result = process
        .stdout
        .take()
        .ok_or_else(|| invalid("Git diff has no stdout"))?
        .take(2 * SOURCE_CAP + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() as u64 > 2 * SOURCE_CAP {
        let _ = process.kill();
        let _ = process.wait();
        return Err(invalid("Git diff exceeds the runtime mapping limit"));
    }
    if !process.wait().is_ok_and(|s| s.success()) {
        return Err(invalid("Git could not compare coverage inputs"));
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter(|l| l.starts_with("@@ "))
        .map(|l| hunk(l).ok_or_else(|| invalid("invalid Git diff hunk")))
        .collect()
}

fn pairs(coverage: &BTreeSet<(Option<String>, Point)>) -> Vec<Range> {
    let mut ranges: Vec<Range> = Vec::new();
    for (test, p) in coverage {
        if let Some(last) = ranges.last_mut()
            && last.test == *test
            && last.path == p.path
            && last.end.checked_add(1) == Some(p.line)
        {
            last.end = p.line;
        } else {
            ranges.push(Range {
                test: test.clone(),
                path: p.path.clone(),
                start: p.line,
                end: p.line,
            });
        }
    }
    ranges
}

fn inherit(
    index: &Index,
    repo: &Repo,
    table: &LinkTable,
    base: &GenerationRecord,
    previous: &GenerationRecord,
    files: &BTreeMap<String, FileRecord>,
    coverage: &mut BTreeSet<(Option<String>, Point)>,
) -> Result<()> {
    if previous.repo != base.repo || repo.merge_base(&previous.commit, &base.commit)? != previous.commit {
        return Err(invalid(
            "coverage can only be mapped from an ancestor in the same repository",
        ));
    }
    let Some(layer) = load(&index.store, previous)? else {
        return Ok(());
    };
    let prior: BTreeMap<_, _> = index.files(&previous.id)?.into_iter().collect();
    let mut diffs = BTreeMap::new();
    for r in layer.ranges {
        if let Some(test) = &r.test {
            let Some(node) = table.find(test) else { continue };
            let path = table.node_path(node);
            if prior
                .get(path)
                .zip(files.get(path))
                .is_none_or(|(a, b)| a.blob_oid != b.blob_oid)
            {
                continue;
            }
        }
        let Some((old, new)) = prior
            .get(&r.path)
            .zip(files.get(&r.path))
            .filter(|(a, b)| eligible(a) && eligible(b))
        else {
            continue;
        };
        if old.blob_oid != new.blob_oid && !diffs.contains_key(&r.path) {
            diffs.insert(
                r.path.clone(),
                diff(repo, &previous.commit, &base.commit, &r.path)?,
            );
        }
        let hunks = diffs.get(&r.path).map_or(&[][..], Vec::as_slice);
        for line in r.start..=r.end {
            if let Some(line) = forward(line, hunks) {
                coverage.insert((
                    r.test.clone(),
                    Point {
                        path: r.path.clone(),
                        line,
                    },
                ));
            }
            if coverage.len() > MAX_POINTS {
                return Err(invalid("too many inherited coverage lines"));
            }
        }
    }
    Ok(())
}

pub(crate) fn eligible(rec: &FileRecord) -> bool {
    crate::precise::eligible(rec)
        && rec.size <= SOURCE_CAP
        && rec.class_flags & cerag_classify::class::UNSCANNED == 0
}

/// Publishes reported coverage and call claims. Optional ancestor evidence contributes only unchanged lines.
pub fn publish(
    index: &Index,
    repo: &Repo,
    base: &GenerationRecord,
    reference: &str,
    samples: &[Sample],
    previous: Option<&GenerationRecord>,
) -> Result<GenerationRecord> {
    if base.kind != GenerationKind::Base {
        return Err(invalid("runtime evidence requires a committed generation"));
    }
    let table = graph::load_base(&index.store, base)?.ok_or_else(|| invalid("missing base graph"))?;
    let files: BTreeMap<_, _> = index.files(&base.id)?.into_iter().collect();
    let mut coverage = BTreeSet::new();
    if let Some(previous) = previous {
        inherit(index, repo, &table, base, previous, &files, &mut coverage)?;
    }
    let ci = index.catalog.ci_coverage(&base.repo, &base.commit)?;
    let mut test_names = BTreeMap::new();
    for line in ci {
        let test = line.test.as_ref().and_then(|name| {
            test_names
                .entry(name.clone())
                .or_insert_with(|| test_key(&table, name))
                .clone()
        });
        if line.test.is_none() || test.is_some() {
            coverage.insert((
                test,
                Point {
                    path: line.path,
                    line: line.line,
                },
            ));
        }
    }
    let mut calls = BTreeSet::new();
    for sample in samples {
        let test = sample_test_key(&table, &sample.test)
            .ok_or_else(|| invalid("unrecognized test identity or JavaScript sample is not file-level"))?;
        coverage.extend(sample.covered.iter().cloned().map(|p| (Some(test.clone()), p)));
        calls.extend(sample.calls.iter().cloned());
    }
    if coverage.len() + calls.len() > MAX_POINTS {
        return Err(invalid("runtime attachment exceeds the evidence limit"));
    }
    let paths: BTreeSet<_> = coverage
        .iter()
        .map(|(_, p)| p.path.as_str())
        .chain(
            calls
                .iter()
                .flat_map(|c| [c.from.path.as_str(), c.to.path.as_str()]),
        )
        .collect();
    let mut sources = BTreeMap::new();
    let mut bytes = 0;
    for path in paths {
        if let Some(rec) = files.get(path).filter(|rec| eligible(rec)) {
            bytes += rec.size;
            if bytes > SOURCE_BUDGET {
                return Err(invalid("runtime attachment exceeds the source byte limit"));
            }
            if let Some(source) = Source::read(index, repo, &table, path, rec)? {
                sources.insert(path.to_string(), source);
            }
        }
    }
    coverage.retain(|(_, p)| {
        sources
            .get(&p.path)
            .is_some_and(|s| s.range(p.line, p.line).is_some())
    });
    let ranges = pairs(&coverage);
    let mut edges = BTreeSet::new();
    // Attach to the file and every overlapping definition. Preserve the actual hit range at each node.
    let mut edge = |from: &str, to: u32, kind, tier, rule, path: &str, first: u32, last: u32| {
        if let Some((start, end)) = sources.get(path).and_then(|s| s.range(first, last)) {
            edges.insert(LayerEdge {
                from: from.into(),
                to: table.nodes.key[to as usize].clone(),
                kind,
                tier,
                path: path.into(),
                start,
                end,
                line: first,
                rule,
            });
        }
    };
    for range in &ranges {
        let Some(test) = &range.test else { continue };
        let s = &sources[&range.path];
        edge(
            test,
            s.file,
            EdgeKind::Covers,
            Tier::Inferred,
            Rule::Coverage,
            &range.path,
            range.start,
            range.end,
        );
        for sym in &s.symbols {
            if sym.start <= range.end && range.start <= sym.end {
                edge(
                    test,
                    sym.node,
                    EdgeKind::Covers,
                    Tier::Inferred,
                    Rule::Coverage,
                    &range.path,
                    range.start.max(sym.start),
                    range.end.min(sym.end),
                );
            }
        }
    }
    for call in &calls {
        let (Some(a), Some(b)) = (sources.get(&call.from.path), sources.get(&call.to.path)) else {
            continue;
        };
        if !call.from.path.ends_with(".py") || !call.to.path.ends_with(".py") {
            continue;
        }
        let Some(dst) = b.symbol(&table, call.to.line, &call.callee).filter(|&node| {
            table.nodes.line[node as usize] == call.to.line
                && matches!(
                    table.node_kind(node),
                    cerag_link::NodeKind::Symbol(
                        cerag_facts::SymbolKind::Function
                            | cerag_facts::SymbolKind::Method
                            | cerag_facts::SymbolKind::Test
                            | cerag_facts::SymbolKind::Constructor
                    )
                )
        }) else {
            continue;
        };
        let src = if call.caller == "<module>" {
            a.file
        } else if let Some(node) = a.symbol(&table, call.from.line, &call.caller) {
            node
        } else {
            continue;
        };
        edge(
            &table.nodes.key[src as usize],
            dst,
            EdgeKind::Calls,
            Tier::Inferred,
            Rule::ReportedCall,
            &call.from.path,
            call.from.line,
            call.from.line,
        );
    }
    let mut layer = Layer {
        ranges,
        edges: edges.into_iter().collect(),
    };
    if let Some(existing) = load(&index.store, base)? {
        layer.ranges.extend(existing.ranges);
        layer.edges.extend(existing.edges);
        layer.ranges.sort_unstable();
        layer.ranges.dedup();
        layer.edges.sort_unstable();
        layer.edges.dedup();
    }
    if layer.edges.len() > MAX_POINTS || layer.ranges.len() > MAX_POINTS {
        return Err(invalid("runtime layer exceeds the evidence limit"));
    }
    if layer.ranges.is_empty() && layer.edges.is_empty() {
        return Ok(base.clone());
    }
    crate::graph::attach(index, base, reference, INDEX, "cerag runtime layer v2", &layer)
}
