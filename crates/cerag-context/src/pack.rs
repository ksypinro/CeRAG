//! Stages 5 to 7: fitting, ordering, rendering and the record (CTX-030 to CTX-051, CTX-070, CTX-075).

use crate::expand::{Candidate, Shape, expand};
use crate::fit::{Choice, Costs, Fitter, enforce};
use crate::render::{self, Block, Builder, ItemHead};
use crate::rules::Rules;
use crate::snapshot::{Snapshot, path_hash};
use crate::tokens::Tokenizer;
use crate::{Category, ContextError, Format, Level, Request, Source, cite};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Smallest budget a pack is assembled for: its prefix and summary alone take about 250 tokens.
pub const MIN_BUDGET: u64 = 500;

/// An item in a pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackItem {
    /// Citation, `path:start-end@commit`.
    pub citation: String,
    /// Symbol handle.
    pub id: Option<String>,
    /// Path (display-safe).
    pub path: String,
    /// First line.
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// `file`, a symbol kind, `use`, `config`, `doc`, `owner` or `lines`.
    pub kind: String,
    /// Name.
    pub name: String,
    /// Representation.
    pub level: Level,
    /// Budget category.
    pub category: Category,
    /// Why it is included.
    pub reason: String,
    /// The weakest tier on the path from the seed.
    pub tier: String,
    /// The rule that added it.
    pub rule: String,
    /// Trust class code of its file.
    pub trust: String,
    /// Content lines, without gutters; elided regions as markers.
    pub text: String,
    /// Elided regions.
    pub elided: Vec<(u32, u32)>,
    /// Near-duplicate locations.
    pub similar: Vec<String>,
    /// Labels.
    pub labels: Vec<String>,
    /// Tokens of the item as rendered.
    pub tokens: u64,
    /// Utility.
    pub score: f64,
}

/// One candidate in the manifest (CTX-050).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// Citation.
    pub citation: String,
    /// Symbol handle.
    pub id: Option<String>,
    /// Path (display-safe).
    pub path: String,
    /// First line (0: the whole file).
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// Name.
    pub name: String,
    /// Kind.
    pub kind: String,
    /// Category.
    pub category: Category,
    /// Reason for inclusion: seed, or the relation and the item it came from.
    pub reason: String,
    /// The rule that added it.
    pub rule: String,
    /// Tier.
    pub tier: String,
    /// Utility.
    pub score: f64,
    /// Level shown, if included.
    pub level: Option<Level>,
    /// Tokens as shown; for an excluded candidate, of its cheapest representation.
    pub tokens: u64,
    /// Why it was excluded.
    pub excluded: Option<String>,
}

/// An assembled pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pack {
    /// Pack id: a hash of the inputs, the generation and the rules (CTX-051).
    pub id: String,
    /// The rendered pack.
    pub text: String,
    /// Format.
    pub format: Format,
    /// Items, in pack order.
    pub items: Vec<PackItem>,
    /// Candidates that did not fit, best first, as listed in the pack (CTX-035).
    pub overflow: Vec<ManifestEntry>,
    /// Every candidate (when the request asked for it).
    pub manifest: Vec<ManifestEntry>,
    /// Requested budget.
    pub budget: u64,
    /// Tokens of `text`.
    pub used: u64,
    /// Tokenizer name.
    pub tokenizer: String,
    /// Candidates considered.
    pub candidates: usize,
    /// Candidates not included.
    pub omitted: usize,
    /// Signed snapshot token (CTX-004).
    pub snapshot: String,
    /// The earlier snapshot named another generation.
    pub generation_changed: bool,
    /// Files of the earlier snapshot whose content changed (display-safe paths).
    pub changed: Vec<String>,
    /// Files of the earlier snapshot no longer in the graph.
    pub removed: u32,
    /// Session tokens retrieved through packs, this one included (CTX-070).
    pub session_tokens: u64,
    /// Packs in the session.
    pub packs: u32,
    /// The effective-context ceiling.
    pub ceiling: u64,
    /// The focus files already hold what the rules would add (CTX-075).
    pub near_empty: bool,
    /// CERAG's notes: degradation and decisions.
    pub notes: Vec<String>,
    /// Rules version and hash.
    pub rules: String,
}

/// A rendered representation: the block, its text in the pack's format, and its tokens.
type Rendered = (Block, String, u64);

struct CostCache<'b, 'a> {
    b: &'b mut Builder<'a>,
    cands: &'b [Candidate],
    heads: Vec<Head>,
    format: Format,
    tok: &'b dyn Tokenizer,
    texts: HashMap<(usize, Level), Option<Rendered>>,
    levels: HashMap<usize, Vec<Level>>,
    files: HashMap<String, u64>,
    trust: HashMap<String, String>,
    src: &'b dyn Source,
}

#[derive(Debug, Clone)]
struct Head {
    cite: String,
    language: String,
}

impl CostCache<'_, '_> {
    fn trust(&mut self, path: &str) -> String {
        if let Some(t) = self.trust.get(path) {
            return t.clone();
        }
        let t = self
            .src
            .meta(path)
            .map(|m| m.trust)
            .unwrap_or_else(|| "R2".into());
        self.trust.insert(path.to_string(), t.clone());
        t
    }

    fn rendered(&mut self, i: usize, level: Level) -> Option<Rendered> {
        if let Some(v) = self.texts.get(&(i, level)) {
            return v.clone();
        }
        let c = &self.cands[i];
        let v = if self.levels(i).contains(&level) {
            self.b.block(c, level).map(|blk| {
                let h = &self.heads[i];
                let text = render::item(
                    self.format,
                    &ItemHead {
                        cite: &h.cite,
                        kind: &c.kind,
                        name: &c.name,
                        reason: &c.reason,
                        labels: &c.labels,
                        similar: &c.similar,
                        language: &h.language,
                    },
                    &blk,
                );
                let n = self.tok.count(&text) + u64::from(self.format == Format::Json);
                (blk, text, n)
            })
        } else {
            None
        };
        self.texts.insert((i, level), v.clone());
        v
    }
}

impl Costs for CostCache<'_, '_> {
    fn cost(&mut self, i: usize, level: Level) -> Option<u64> {
        self.rendered(i, level).map(|v| v.2)
    }

    fn levels(&mut self, i: usize) -> Vec<Level> {
        if let Some(v) = self.levels.get(&i) {
            return v.clone();
        }
        let v = self.b.levels(&self.cands[i]);
        self.levels.insert(i, v.clone());
        v
    }

    fn file_cost(&mut self, path: &str) -> u64 {
        if let Some(c) = self.files.get(path) {
            return *c;
        }
        let trust = self.trust(path);
        let head = render::file_header(self.format, &self.src.visible(path), &trust);
        let c = self.tok.count(&head) + self.tok.count(render::file_footer(self.format)) + 1;
        self.files.insert(path.to_string(), c);
        c
    }
}

fn pack_id(req: &Request, rules: &Rules, generation: &str, tok: &str) -> String {
    let canon = serde_json::json!({
        "task": req.task,
        "class": req.class.name(),
        "seeds": req.seeds,
        "focus": req.focus,
        "budget": req.budget,
        "format": req.format.name(),
        "generation": generation,
        "rules": rules.hash,
        "tokenizer": tok,
    });
    let h = blake3::hash(serde_json::to_string(&canon).unwrap_or_default().as_bytes());
    format!("p-{}", &h.to_hex()[..16])
}

fn fmt_n(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Assembles a pack (CTX-002). `key` signs the snapshot token.
pub fn assemble(
    src: &dyn Source,
    rules: &Rules,
    tok: &dyn Tokenizer,
    key: &[u8; 32],
    req: &Request,
) -> Result<Pack, ContextError> {
    if req.budget < MIN_BUDGET {
        return Err(ContextError::Invalid(format!(
            "budget_tokens must be at least {MIN_BUDGET}"
        )));
    }
    let label = src.label();
    let generation = src.generation();
    let id = pack_id(req, rules, &generation, &tok.name());
    // Stages 1 to 4.
    let exp = expand(src, rules, req);
    let cands = exp.cands;
    let mut notes = exp.notes;
    let mut b = Builder::new(src, rules.budget.max_full_file_lines);
    let mut lang: HashMap<String, String> = HashMap::new();
    let heads: Vec<Head> = cands
        .iter()
        .map(|c| {
            let vp = src.visible(&c.path);
            let citation = if c.shape == Shape::File {
                cite(&vp, 0, 0, &label)
            } else {
                cite(&vp, c.start, c.end, &label)
            };
            let language = lang
                .entry(c.path.clone())
                .or_insert_with(|| {
                    src.meta(&c.path)
                        .and_then(|m| m.language)
                        .map(|l| l.to_lowercase().replace([' ', '#', '+'], ""))
                        .unwrap_or_default()
                })
                .clone();
            Head {
                cite: citation,
                language,
            }
        })
        .collect();
    // Knowing when not to retrieve (CTX-075): every candidate is in the focus files.
    let near_empty = cands.iter().any(|c| c.seed)
        && cands
            .iter()
            .filter(|c| c.dropped.is_none())
            .all(|c| c.labels.iter().any(|l| l == "in focus"));
    if near_empty {
        notes.push(
            "the focus files already hold the seeds and everything the rules add for this task class; no other context is needed"
                .into(),
        );
    }
    let candidate_tier = cands
        .iter()
        .filter(|c| c.dropped.is_none() && c.labels.iter().any(|l| l == "candidate edge"))
        .count();
    let collapsed = cands
        .iter()
        .filter(|c| {
            c.dropped
                .as_deref()
                .is_some_and(|d| d.starts_with("near-duplicate"))
        })
        .count();
    if collapsed > 0 {
        notes.push(format!(
            "{collapsed} near-duplicate candidates collapsed into their representatives"
        ));
    }
    let prev = req.snapshot.as_deref().map(|t| Snapshot::verify(t, key));
    if let Some(None) = prev {
        notes.push("the snapshot token is not valid here; it was ignored".into());
    }
    let prev = prev.flatten();
    // Changes since the earlier snapshot (CTX-004).
    let mut changed = Vec::new();
    let mut removed = 0u32;
    let generation_changed = prev.as_ref().is_some_and(|p| p.generation != generation);
    if let Some(p) = prev.as_ref().filter(|_| generation_changed) {
        let t = src.table();
        let by_hash: HashMap<[u8; 6], &str> = t.files.iter().map(|f| (path_hash(f), f.as_str())).collect();
        for (h, blob) in &p.files {
            match by_hash.get(h) {
                Some(path) => {
                    let now = src.meta(path).map(|m| crate::snapshot::blob_prefix(&m.blob));
                    if now != Some(*blob) {
                        changed.push(src.visible(path));
                    }
                }
                None => removed += 1,
            }
        }
        changed.sort();
        notes.push(format!(
            "this pack is from generation {generation}, not the earlier pack's {}; {} of its files changed{}",
            src.visible(&p.generation),
            changed.len(),
            if removed > 0 {
                format!(" and {removed} are no longer in the graph")
            } else {
                String::new()
            }
        ));
    }
    let prefix = render::prefix(req.format, &src.visible(&src.repo()), &label);
    let ceiling = req.ceiling.max(1);
    let mut costs = CostCache {
        b: &mut b,
        cands: &cands,
        heads: heads.clone(),
        format: req.format,
        tok,
        texts: HashMap::new(),
        levels: HashMap::new(),
        files: HashMap::new(),
        trust: HashMap::new(),
        src,
    };
    // The summary's size, with the snapshot token at its largest likely size.
    let distinct_files = {
        let mut v: Vec<&str> = cands.iter().map(|c| c.path.as_str()).collect();
        v.sort();
        v.dedup();
        v.len().min(crate::snapshot::MAX_FILES)
    };
    let probe = Snapshot::of(
        generation.clone(),
        src.overlay(),
        &(0..distinct_files)
            .map(|i| (format!("probe/{i}"), "ffffff".into()))
            .collect::<Vec<_>>(),
        9_999_999_999,
        9_999,
    )
    .sign(key);
    let summary = |used: u64,
                   n_items: usize,
                   n_files: usize,
                   omitted: usize,
                   snapshot: &str,
                   session: u64,
                   packs: u32,
                   overflow: &[String],
                   notes: &[String]|
     -> Vec<String> {
        let mut lines = vec![
            format!(
                "pack {id} · {} · {} · rules {}/{} · tokenizer {}",
                req.class.name(),
                req.format.name(),
                rules.version,
                rules.hash,
                tok.name()
            ),
            format!(
                "budget {} tokens, used {} · {n_items} items in {n_files} files · {omitted} of {} candidates omitted",
                fmt_n(req.budget),
                fmt_n(used),
                cands.len()
            ),
            format!("snapshot {snapshot}"),
            format!(
                "session {} of {} effective-context tokens in {packs} pack{}{}",
                fmt_n(session),
                fmt_n(ceiling),
                if packs == 1 { "" } else { "s" },
                if session.saturating_mul(10) >= ceiling.saturating_mul(8) {
                    "; the ceiling is near: compact the session to its cited state before retrieving more"
                } else {
                    ""
                }
            ),
        ];
        if !changed.is_empty() {
            lines.push("changed since the earlier snapshot:".into());
            lines.extend(
                changed
                    .iter()
                    .take(20)
                    .map(|p| format!("- {}", cite(p, 0, 0, &label))),
            );
        }
        for n in notes {
            lines.push(format!("note: {n}"));
        }
        if !overflow.is_empty() {
            lines.push("omitted, best first (open them by citation):".into());
            lines.extend(overflow.iter().cloned());
        }
        lines
    };
    let overflow_line = |i: usize| -> String {
        let c = &cands[i];
        format!("- {} · {} · {}", heads[i].cite, c.category.name(), c.reason)
    };
    let fixed = tok.count(&prefix)
        + tok.count(&render::trailer(
            req.format,
            &summary(
                req.budget,
                cands.len(),
                cands.len(),
                cands.len(),
                &probe,
                9_999_999_999,
                9_999,
                &[],
                &notes,
            ),
        ));
    // Room for the overflow list, from the first candidates' citations.
    let overflow_reserve: u64 = (0..cands.len())
        .take(rules.budget.overflow_entries)
        .map(|i| tok.count(&overflow_line(i)) + 1)
        .sum::<u64>()
        + tok.count("omitted, best first (open them by citation):")
        + 2;
    let items_budget = req
        .budget
        .saturating_sub(fixed)
        .saturating_sub(overflow_reserve.min(req.budget / 10))
        .saturating_sub(req.budget / 50);
    // Stage 5.
    let policy = rules.policy(req.class);
    let mut choices = Fitter::new(&cands, &mut costs, &policy, items_budget).fit();
    enforce(&cands, &mut choices);
    // Stage 6 and the hard cap: render, measure, trim the least useful item until it fits.
    let order = |choices: &[Choice]| -> Vec<(String, Vec<usize>)> {
        let mut files: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, ch) in choices.iter().enumerate() {
            if ch.level.is_some() {
                files.entry(cands[i].path.clone()).or_default().push(i);
            }
        }
        let mut v: Vec<(String, Vec<usize>, f64)> = files
            .into_iter()
            .map(|(p, mut items)| {
                items.sort_by_key(|&i| (cands[i].start, std::cmp::Reverse(cands[i].end), i));
                let best = items.iter().map(|&i| cands[i].utility()).fold(0.0, f64::max);
                (p, items, best)
            })
            .collect();
        v.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
        v.into_iter().map(|(p, i, _)| (p, i)).collect()
    };
    let session_before = prev.as_ref().map(|p| p.session_tokens).unwrap_or(0);
    let packs = prev.as_ref().map(|p| p.packs).unwrap_or(0).saturating_add(1);
    let mut overflow_n: usize;
    let mut text;
    let mut used;
    let mut snapshot;
    let mut overflow_idx: Vec<usize>;
    loop {
        let files = order(&choices);
        let mut parts: Vec<(String, Vec<String>)> = Vec::new();
        let mut blobs: Vec<(String, String)> = Vec::new();
        for (p, items) in &files {
            let trust = costs.trust(p);
            let head = render::file_header(req.format, &src.visible(p), &trust);
            let texts: Vec<String> = items
                .iter()
                .filter_map(|&i| costs.rendered(i, choices[i].level?).map(|v| v.1))
                .collect();
            parts.push((head, texts));
            if let Some(m) = src.meta(p) {
                blobs.push((p.clone(), m.blob));
            }
        }
        let n_items: usize = files.iter().map(|f| f.1.len()).sum();
        let omitted = cands.len() - n_items;
        // Overflow: eligible candidates not shown, best first.
        let mut excluded: Vec<usize> = (0..cands.len())
            .filter(|&i| {
                choices[i].level.is_none() && choices[i].covered_by.is_none() && cands[i].dropped.is_none()
            })
            .collect();
        excluded.sort_by(|&a, &b| cands[b].utility().total_cmp(&cands[a].utility()).then(a.cmp(&b)));
        excluded.truncate(rules.budget.overflow_entries);
        overflow_idx = excluded;
        overflow_n = overflow_idx.len();
        let mut estimate = 0u64;
        loop {
            let lines: Vec<String> = overflow_idx[..overflow_n]
                .iter()
                .map(|&i| overflow_line(i))
                .collect();
            let mut u = estimate;
            let mut t = String::new();
            snapshot = String::new();
            for _ in 0..4 {
                // The token carries the session total with this pack's size; its length does not
                // depend on the numbers, so the measure converges.
                snapshot = Snapshot::of(
                    generation.clone(),
                    src.overlay(),
                    &blobs,
                    session_before + u,
                    packs,
                )
                .sign(key);
                let trailer = render::trailer(
                    req.format,
                    &summary(
                        u,
                        n_items,
                        files.len(),
                        omitted,
                        &snapshot,
                        session_before + u,
                        packs,
                        &lines,
                        &notes,
                    ),
                );
                t = render::document(req.format, &prefix, &parts, &trailer);
                let m = tok.count(&t);
                if m == u {
                    break;
                }
                u = m;
            }
            text = t;
            used = tok.count(&text);
            estimate = used;
            if used <= req.budget || overflow_n == 0 {
                break;
            }
            overflow_n -= 1;
        }
        if used <= req.budget {
            break;
        }
        // Over: lower the least useful item per token; seeds last.
        let worst = (0..cands.len())
            .filter(|&i| choices[i].level.is_some())
            .min_by(|&a, &b| {
                let key = |i: usize| {
                    let l = choices[i].level.unwrap_or(Level::Name);
                    let v = cands[i].utility() * rules.budget.levels[l as usize]
                        / choices[i].tokens.max(1) as f64;
                    (cands[i].seed, v)
                };
                let (sa, va) = key(a);
                let (sb, vb) = key(b);
                sa.cmp(&sb).then(va.total_cmp(&vb)).then(b.cmp(&a))
            });
        let Some(w) = worst else {
            // Nothing left to remove: the prefix and summary alone exceed the budget.
            break;
        };
        let cur = choices[w].level.unwrap_or(Level::Name);
        let poorer = costs.levels(w).into_iter().find(|l| *l > cur);
        match poorer {
            Some(l) => {
                choices[w].level = Some(l);
                choices[w].tokens = costs.cost(w, l).unwrap_or(0);
            }
            None => {
                choices[w].level = None;
                choices[w].tokens = 0;
            }
        }
        enforce(&cands, &mut choices);
    }
    let overflow_idx: Vec<usize> = overflow_idx[..overflow_n].to_vec();
    // Stage 7: items, overflow and the manifest.
    let files = order(&choices);
    let mut items = Vec::new();
    for (_, idx) in &files {
        for &i in idx {
            let Some(level) = choices[i].level else { continue };
            let Some((blk, _, tokens)) = costs.rendered(i, level) else {
                continue;
            };
            let c = &cands[i];
            items.push(PackItem {
                citation: heads[i].cite.clone(),
                id: c.id.clone(),
                path: src.visible(&c.path),
                start_line: if c.shape == Shape::File { 0 } else { c.start },
                end_line: if c.shape == Shape::File { 0 } else { c.end },
                kind: c.kind.clone(),
                name: c.name.clone(),
                level,
                category: c.category,
                reason: c.reason.clone(),
                tier: c.tier.name().into(),
                rule: c.rule.clone(),
                trust: costs.trust(&c.path),
                text: blk.text(),
                elided: blk.elided(),
                similar: c.similar.clone(),
                labels: c.labels.clone(),
                tokens,
                score: (c.utility() * 10_000.0).round() / 10_000.0,
            });
        }
    }
    let entry = |i: usize, costs: &mut CostCache<'_, '_>| -> ManifestEntry {
        let c = &cands[i];
        let excluded = if choices[i].level.is_some() {
            None
        } else if let Some(d) = &c.dropped {
            Some(d.clone())
        } else if let Some(k) = choices[i].covered_by {
            Some(format!("covered by {}", heads[k].cite))
        } else if c.utility() < rules.budget.min_utility {
            Some("below the utility threshold".into())
        } else {
            Some("budget".into())
        };
        let tokens = if choices[i].level.is_some() {
            choices[i].tokens
        } else {
            costs
                .levels(i)
                .into_iter()
                .filter_map(|l| costs.cost(i, l))
                .min()
                .unwrap_or(0)
        };
        ManifestEntry {
            citation: heads[i].cite.clone(),
            id: c.id.clone(),
            path: src.visible(&c.path),
            start_line: if c.shape == Shape::File { 0 } else { c.start },
            end_line: if c.shape == Shape::File { 0 } else { c.end },
            name: c.name.clone(),
            kind: c.kind.clone(),
            category: c.category,
            reason: c.reason.clone(),
            rule: c.rule.clone(),
            tier: c.tier.name().into(),
            score: (c.utility() * 10_000.0).round() / 10_000.0,
            level: choices[i].level,
            tokens,
            excluded,
        }
    };
    let overflow: Vec<ManifestEntry> = overflow_idx.iter().map(|&i| entry(i, &mut costs)).collect();
    let manifest: Vec<ManifestEntry> = if req.manifest {
        (0..cands.len()).map(|i| entry(i, &mut costs)).collect()
    } else {
        Vec::new()
    };
    let omitted = cands.len() - items.len();
    if candidate_tier > 0 {
        notes.push(format!(
            "{candidate_tier} candidates were reached only through candidate-tier edges (name matches) and are labelled"
        ));
    }
    Ok(Pack {
        id,
        text,
        format: req.format,
        items,
        overflow,
        manifest,
        budget: req.budget,
        used,
        tokenizer: tok.name(),
        candidates: cands.len(),
        omitted,
        snapshot,
        generation_changed,
        changed,
        removed,
        session_tokens: session_before + used,
        packs,
        ceiling,
        near_empty,
        notes,
        rules: format!("{}/{}", rules.version, rules.hash),
    })
}
