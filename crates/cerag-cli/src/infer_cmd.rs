//! `cerag graph infer|communities|export` (BP-54): edges static analysis cannot give, and graph
//! views that need no model.
//!
//! - `infer sarif FILE...`: import data-flow results from CodeQL, Joern or Semgrep (GRA-025).
//! - `infer sites`: open call sites and their bounded candidate sets, with the cost of resolving them.
//! - `infer calls`: a model chooses among the candidates (GRA-091); with `--scip`, the choices are
//!   judged against compiler-grade ground truth per language, and only a language that reaches the
//!   threshold on enough judged sites is enabled. Code is masked for secrets before it is sent, and
//!   files of the classes never sent to a model are left out.
//! - `infer taint`: taint specifications from a file or a model (GRA-094); their flows are inferred
//!   findings for review.
//! - `infer flows`: the inferred taint flows, as `cerag verify --taint FILE` reads them.
//! - `infer show`: what the layer holds.
//! - `communities`: module communities from the graph (GRA-093).
//! - `export`: a bounded subgraph with node text (GRA-096).

use crate::eval_cmd::{cap, need, value};
use crate::index_cmd::{fail, open};
use cerag_catalog::inference::{self, Layer, ModelCall, Precision};
use cerag_catalog::{GenerationRecord, Index, graph, overlay_ref};
use cerag_git::Repo;
use cerag_link::accuracy;
use cerag_link::callsites::{self, CallSite, Choice};
use cerag_link::taint::{self, Chat, Role, Spec};
use cerag_link::{EdgeKind, LinkTable, Tier};
use cerag_models::adapters::openai::OpenAi;
use cerag_models::gateway::{Caller, Gateway, SpendCap};
use cerag_models::{ChatRequest, Message};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: cerag graph infer sarif FILE... [--repo DIR] [--name REPO]
       cerag graph infer sites [--repo DIR] [--language L] [--limit N] [--model ID] [--json]
       cerag graph infer calls --model ID --ledger FILE [--cap USD] [--repo DIR] [--language L] [--limit N]
                               [--scip FILE] [--threshold P] [--min-judged N] [--record] [--report FILE] [--offline]
       cerag graph infer taint (--specs FILE | --model ID --ledger FILE [--cap USD] [--limit N]) [--repo DIR]
       cerag graph infer flows [--repo DIR]
       cerag graph infer show [--repo DIR] [--json]
       cerag graph communities [--repo DIR] [--limit N] [--json]
       cerag graph export SYMBOL... [--repo DIR] [--depth N] [--max-nodes N] [--min-tier T] [--kinds K,K]
                                    [--text-bytes N] [--out FILE]";

/// Output tokens per call-site reply (`{\"choice\":N}`).
const REPLY_TOKENS: u64 = 12;
/// Longest source read for a prompt or an export.
const TEXT_CAP: u64 = 4 << 20;

/// `cerag graph infer …`.
pub fn infer(args: &[&str]) -> ExitCode {
    let r = match args {
        ["sarif", rest @ ..] => sarif(rest),
        ["sites", rest @ ..] => sites(rest),
        ["calls", rest @ ..] => calls(rest),
        ["taint", rest @ ..] => taint_cmd(rest),
        ["flows", rest @ ..] => flows(rest),
        ["show", rest @ ..] => show(rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `cerag graph communities …`.
pub fn communities(args: &[&str]) -> ExitCode {
    match communities_cmd(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `cerag graph export …`.
pub fn export(args: &[&str]) -> ExitCode {
    match export_cmd(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

struct Target {
    index: Index,
    repo: Repo,
    name: String,
    /// The committed generation at HEAD (layers attach to it).
    base: GenerationRecord,
}

fn target(args: &[&str]) -> Result<Target, String> {
    let dir = std::fs::canonicalize(value(args, "--repo").unwrap_or(".")).map_err(|e| e.to_string())?;
    let repo = Repo::open(&dir).map_err(|e| e.to_string())?;
    let name = value(args, "--name")
        .map(String::from)
        .unwrap_or_else(|| format!("local:{}", dir.display()));
    let index = open()?;
    let state = index
        .catalog
        .resolve(&name, "HEAD")
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("nothing indexed for {name}; run `cerag index` first"))?;
    let base = index
        .catalog
        .generation(&state.generation)
        .map_err(|e| e.to_string())?
        .ok_or("missing generation")?;
    Ok(Target {
        index,
        repo,
        name,
        base,
    })
}

/// The graph as tools see it: the overlay when there is one, else HEAD, with every layer applied.
fn current_graph(t: &Target) -> Result<(LinkTable, GenerationRecord), String> {
    for r in [overlay_ref("default"), "HEAD".into()] {
        if let Some(state) = t.index.catalog.resolve(&t.name, &r).map_err(|e| e.to_string())?
            && let Some(g) = t
                .index
                .catalog
                .generation(&state.generation)
                .map_err(|e| e.to_string())?
            && let Some(table) = graph::load(&t.index.store, &g).map_err(|e| e.to_string())?
        {
            return Ok((table, g));
        }
    }
    Err("no graph; run `cerag index` again".into())
}

fn static_graph(t: &Target) -> Result<LinkTable, String> {
    graph::load_base(&t.index.store, &t.base)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "missing static graph".to_string())
}

/// File texts of the base generation, masked for secrets; files of the classes never sent to a model
/// are absent.
struct Texts<'a> {
    t: &'a Target,
    files: HashMap<String, cerag_catalog::manifest::FileRecord>,
    cache: HashMap<String, Option<String>>,
}

impl<'a> Texts<'a> {
    fn new(t: &'a Target) -> Result<Self, String> {
        let files = t
            .index
            .files(&t.base.id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect();
        Ok(Self {
            t,
            files,
            cache: HashMap::new(),
        })
    }

    fn get(&mut self, path: &str) -> Option<String> {
        if let Some(v) = self.cache.get(path) {
            return v.clone();
        }
        let v = self.files.get(path).and_then(|rec| {
            if cerag_models::pipeline::excluded(rec.class_flags).is_some() {
                return None;
            }
            cerag_catalog::ingest::masked_text(&self.t.repo, &self.t.index.store, &rec.blob_oid, TEXT_CAP)
                .ok()
                .flatten()
        });
        self.cache.insert(path.to_string(), v.clone());
        v
    }
}

fn sarif(args: &[&str]) -> Result<(), String> {
    let mut logs = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a.starts_with("--") {
            it.next();
            continue;
        }
        logs.push(std::fs::read_to_string(a).map_err(|e| format!("{a}: {e}"))?);
    }
    if logs.is_empty() {
        return Err(USAGE.into());
    }
    let t = target(args)?;
    let (g, imports) =
        inference::import_sarif(&t.index, &t.repo, &t.base, "HEAD", &logs).map_err(|e| e.to_string())?;
    for i in &imports {
        println!(
            "{} {}: {} flows ({} anchored to {} edges at tier {}); {} results without a flow, {} unreadable, {} in files not indexed",
            i.tool,
            i.version,
            i.flows,
            i.flows - i.unanchored,
            i.edges,
            i.tier.name(),
            i.without_flow,
            i.unreadable,
            i.unanchored
        );
    }
    println!("{}", g.id);
    Ok(())
}

/// Open sites, spread over the repository (by a hash of their position), optionally of one language.
fn chosen_sites(table: &LinkTable, args: &[&str]) -> Result<Vec<CallSite>, String> {
    let mut sites = callsites::call_sites(table, callsites::MAX_CANDIDATES);
    if let Some(l) = value(args, "--language") {
        sites.retain(|s| callsites::language(&table.files[s.file as usize]) == l);
    }
    let order = |s: &CallSite| {
        blake3::hash(
            format!(
                "{}:{}:{}:{}",
                table.files[s.file as usize], s.line, s.start, s.caller
            )
            .as_bytes(),
        )
        .to_hex()
        .to_string()
    };
    sites.sort_by_cached_key(order);
    if let Some(n) = value(args, "--limit") {
        sites.truncate(n.parse().map_err(|_| "--limit needs a number")?);
    }
    Ok(sites)
}

fn sites(args: &[&str]) -> Result<(), String> {
    let t = target(args)?;
    let table = static_graph(&t)?;
    let sites = chosen_sites(&table, args)?;
    let mut by_lang: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for s in &sites {
        let e = by_lang
            .entry(callsites::language(&table.files[s.file as usize]))
            .or_default();
        e.0 += 1;
        e.1 += s.candidates.len();
    }
    let mut texts = Texts::new(&t)?;
    let prompts: Vec<String> = sites
        .iter()
        .filter_map(|s| callsites::prompt(&table, s, &mut |p| texts.get(p)))
        .collect();
    let tin = cerag_models::adapters::estimate_tokens(&prompts) + 120 * prompts.len() as u64;
    let tout = REPLY_TOKENS * prompts.len() as u64;
    if args.contains(&"--json") {
        let v = serde_json::json!({
            "sites": sites.len(),
            "sendable": prompts.len(),
            "by_language": by_lang.iter().map(|(l, (n, c))| (l.to_string(), serde_json::json!({"sites": n, "mean_candidates": *c as f64 / *n as f64}))).collect::<BTreeMap<_, _>>(),
            "tokens_in": tin,
            "tokens_out": tout,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return Ok(());
    }
    println!(
        "{} open call sites with 2 to {} candidates",
        sites.len(),
        callsites::MAX_CANDIDATES
    );
    for (l, (n, c)) in &by_lang {
        println!("  {l}: {n} sites, {:.1} candidates each", *c as f64 / *n as f64);
    }
    print!(
        "{} sendable; ~{:.3}M tokens in, ~{:.3}M out",
        prompts.len(),
        tin as f64 / 1e6,
        tout as f64 / 1e6
    );
    match value(args, "--model").and_then(|m| crate::verify_judges::price(m).map(|p| (m, p))) {
        Some((m, (pin, pout))) => println!(
            ": about ${:.4} with {m}",
            (tin as f64 * pin + tout as f64 * pout) / 1e6
        ),
        None => println!(),
    }
    Ok(())
}

/// A capped chat model through the gateway.
struct GatewayChat {
    gateway: Gateway,
    model: OpenAi,
    caller: Caller,
}

impl Chat for GatewayChat {
    fn complete(&mut self, system: &str, prompt: &str) -> Result<String, String> {
        let req = ChatRequest {
            system: system.into(),
            messages: vec![Message {
                role: "user".into(),
                content: prompt.into(),
            }],
            tools: vec![],
            max_tokens: 400,
        };
        let mut last = String::new();
        for attempt in 0..3 {
            match self.gateway.complete(&self.model, &self.caller, &req) {
                Ok(r) => return Ok(r.text),
                Err(e) => {
                    last = e.to_string();
                    if last.contains("spend cap") || last.contains("efus") || last.contains("no key") {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_secs(2 << attempt));
                }
            }
        }
        Err(last)
    }
}

/// `--model baseline/same-file`: no model. Chooses the first candidate defined in the calling file,
/// else the first candidate; a bar a model must clear, measured the same way at no cost.
struct SameFile;

impl Chat for SameFile {
    fn complete(&mut self, _system: &str, prompt: &str) -> Result<String, String> {
        let header = prompt.lines().next().unwrap_or("");
        let file = header
            .rsplit_once(" at ")
            .and_then(|(_, at)| at.trim_end_matches(':').rsplit_once(':'))
            .map(|(p, _)| p)
            .unwrap_or("");
        let candidates: Vec<&str> = prompt
            .split("\nCandidates:\n")
            .nth(1)
            .unwrap_or("")
            .lines()
            .collect();
        let pick = candidates
            .iter()
            .position(|l| l.contains(&format!("({file}:")))
            .unwrap_or(0);
        Ok(format!("{{\"choice\":{}}}", pick + 1))
    }
}

/// Replies kept by prompt, so a rerun (a re-measurement, or `--offline`) costs nothing.
struct Cached<'a> {
    inner: Option<&'a mut dyn Chat>,
    path: PathBuf,
    replies: BTreeMap<String, String>,
    fresh: usize,
    errors: BTreeMap<String, usize>,
    /// Why asking stopped (no key, or the spend cap was reached), if it did.
    stopped: Option<String>,
}

impl<'a> Cached<'a> {
    fn open(path: PathBuf, inner: Option<&'a mut dyn Chat>) -> Self {
        let replies = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            inner,
            path,
            replies,
            fresh: 0,
            errors: BTreeMap::new(),
            stopped: None,
        }
    }

    fn save(&self) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(
            &self.path,
            serde_json::to_string(&self.replies).unwrap_or_default(),
        )
        .map_err(|e| e.to_string())
    }
}

impl Chat for Cached<'_> {
    fn complete(&mut self, system: &str, prompt: &str) -> Result<String, String> {
        let k = blake3::hash(format!("{system}\n{prompt}").as_bytes())
            .to_hex()
            .to_string();
        if let Some(r) = self.replies.get(&k) {
            return Ok(r.clone());
        }
        let Some(inner) = self.inner.as_deref_mut() else {
            return Err("offline: no stored reply".into());
        };
        match inner.complete(system, prompt) {
            Ok(r) => {
                self.fresh += 1;
                self.replies.insert(k, r.clone());
                if self.fresh.is_multiple_of(50) {
                    let _ = self.save();
                }
                Ok(r)
            }
            Err(e) => {
                let short: String = e.chars().take(160).collect();
                *self.errors.entry(short.clone()).or_default() += 1;
                if e.contains("spend cap") || e.contains("no key") {
                    // Fatal: stop asking.
                    self.inner = None;
                    self.stopped = Some(short);
                }
                Err(e)
            }
        }
    }
}

/// The error for a run that stopped asking part-way: nothing is reported or
/// recorded from a partial run, and the replies so far stay cached.
fn stopped(why: &str, fresh: usize) -> String {
    format!(
        "stopped early ({why}); {fresh} new replies are cached, so a re-run continues where this one stopped. Nothing was reported or recorded."
    )
}

fn gateway_chat(model: &str, cap: Arc<SpendCap>, repo: &str, task: &str) -> Result<GatewayChat, String> {
    let (gateway, m) = crate::verify_judges::openrouter_chat(
        model,
        cap,
        "project owner, BP-54 (call-site resolution and taint specifications on public code only)",
        "2026-12-17",
    )?;
    Ok(GatewayChat {
        gateway,
        model: m.without_reasoning(),
        caller: Caller {
            tenant: "local".into(),
            repo: repo.into(),
            task_class: Some(task.into()),
            task_id: None,
        },
    })
}

fn cache_path(name: &str, model: &str, what: &str) -> PathBuf {
    let slug = |s: &str| s.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_");
    crate::derived_cmd::home()
        .join("inference")
        .join(slug(name))
        .join(format!("{what}-{}.json", slug(model)))
}

/// Language key of an accuracy report (a SCIP document language or an extension).
fn lang_key(k: &str) -> String {
    match callsites::language(&format!("f.{k}")) {
        "other" => k.to_lowercase(),
        l => l.to_string(),
    }
}

fn calls(args: &[&str]) -> Result<(), String> {
    let model = need(args, "--model")?;
    let t = target(args)?;
    let table = static_graph(&t)?;
    let sites = chosen_sites(&table, args)?;
    let mut texts = Texts::new(&t)?;
    let baseline = model == "baseline/same-file";
    let offline = args.contains(&"--offline") || baseline;
    let cap = if offline { None } else { Some(cap(args)?) };
    let mut gw = match &cap {
        Some(c) => Some(gateway_chat(model, c.clone(), &t.name, "callsite-resolution")?),
        None => None,
    };
    let mut same = SameFile;
    let mut chat = Cached::open(
        cache_path(&t.name, model, "calls"),
        if baseline {
            Some(&mut same as &mut dyn Chat)
        } else {
            gw.as_mut().map(|g| g as &mut dyn Chat)
        },
    );
    let (choices, stats) = callsites::resolve(&table, &sites, &mut |p| texts.get(p), &mut chat);
    if !baseline {
        chat.save()?;
    }
    let mut by_lang: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut model_calls = Vec::new();
    for (s, c) in sites.iter().zip(&choices) {
        let lang = callsites::language(&table.files[s.file as usize]).to_string();
        let e = by_lang.entry(lang.clone()).or_default();
        e.0 += 1;
        match c {
            Choice::Chose(n) => {
                e.1 += 1;
                model_calls.push(ModelCall {
                    edge: callsites::edge(&table, s, *n),
                    model: model.to_string(),
                    language: lang,
                });
            }
            Choice::Abstained => e.2 += 1,
            _ => {}
        }
    }
    println!(
        "{} sites: {} chosen, {} abstained, {} refused, {} failed ({} new replies)",
        stats.sites, stats.chosen, stats.abstained, stats.refused, stats.failed, chat.fresh
    );
    for (e, n) in &chat.errors {
        println!("  failure ×{n}: {e}");
    }
    if let Some(c) = &cap {
        println!("spent ${:.4} of ${:.2}", c.spent(), c.limit());
    }
    if let Some(why) = &chat.stopped {
        return Err(stopped(why, chat.fresh));
    }
    let threshold: f64 = value(args, "--threshold")
        .map(|v| v.parse().map_err(|_| "--threshold takes a number"))
        .transpose()?
        .unwrap_or(inference::THRESHOLD);
    let min_judged: u64 = value(args, "--min-judged")
        .map(|v| v.parse().map_err(|_| "--min-judged takes a number"))
        .transpose()?
        .unwrap_or(inference::MIN_JUDGED);
    let mut precision = Vec::new();
    if let Some(scip) = value(args, "--scip") {
        let bytes = std::fs::read(scip).map_err(|e| format!("{scip}: {e}"))?;
        let idx = cerag_link::scip::decode(&bytes).map_err(|e| e.to_string())?;
        let blobs: HashMap<String, String> = t
            .repo
            .ls_tree(&t.base.commit)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|e| (e.path, e.oid))
            .collect();
        let read = |p: &str| {
            let oid = blobs.get(p)?;
            t.repo
                .read_blob(oid, 16 << 20)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
        };
        let opts = accuracy::Options {
            impact_sample: 0,
            ..Default::default()
        };
        let before = accuracy::compare(&table, &idx, read, &opts);
        let edges: Vec<_> = model_calls.iter().map(|c| c.edge.clone()).collect();
        let with = table.clone().with_layer(&edges);
        let after = accuracy::compare(&with, &idx, read, &opts);
        for (k, l) in &after.languages {
            let lang = lang_key(k);
            let b = before.languages.get(k).map(|x| x.inferred).unwrap_or_default();
            let j = l.inferred;
            let (n, chosen, abstained) = by_lang.get(&lang).copied().unwrap_or_default();
            if n == 0 {
                continue;
            }
            let cs = before
                .languages
                .get(k)
                .map(|x| x.candidate_sets)
                .unwrap_or_default();
            precision.push(
                Precision {
                    language: lang,
                    model: model.to_string(),
                    ground_truth: idx.tool.clone(),
                    commit: t.base.commit.clone(),
                    sites: n,
                    chosen,
                    abstained,
                    judged: j.judged().saturating_sub(b.judged()),
                    correct: j.correct.saturating_sub(b.correct),
                    wrong_target: j.wrong_target.saturating_sub(b.wrong_target),
                    related: j.related.saturating_sub(b.related),
                    outside: (j.external + j.local).saturating_sub(b.external + b.local),
                    unjudged: j.unjudged.saturating_sub(b.unjudged),
                    precision: None,
                    candidate_set_contains_truth: (cs.sites > 0)
                        .then(|| cs.contains_truth as f64 / cs.sites as f64),
                    threshold,
                    min_judged,
                    enabled: false,
                }
                .decide(),
            );
        }
        for p in &precision {
            println!(
                "{}: precision {} over {} judged ({} correct, {} wrong target, {} related, {} outside; {} unjudged) of {} chosen at {} sites ({} abstained); candidate sets hold the truth at {} of open sites whose true target is in the repository -> {}",
                p.language,
                p.precision.map_or("-".into(), |x| format!("{x:.3}")),
                p.judged,
                p.correct,
                p.wrong_target,
                p.related,
                p.outside,
                p.unjudged,
                p.chosen,
                p.sites,
                p.abstained,
                p.candidate_set_contains_truth
                    .map_or("-".into(), |x| format!("{:.0}%", x * 100.0)),
                if p.enabled {
                    "ENABLED".to_string()
                } else {
                    format!(
                        "not enabled (needs {:.2} over at least {} judged)",
                        p.threshold, p.min_judged
                    )
                }
            );
        }
    } else {
        println!("no --scip ground truth: precision not measured, so no language is enabled");
    }
    if let Some(path) = value(args, "--report") {
        let v = serde_json::json!({
            "model": model,
            "commit": t.base.commit,
            "stats": stats,
            "by_language": by_lang.iter().map(|(l, (n, c, a))| (l.clone(), serde_json::json!({"sites": n, "chosen": c, "abstained": a}))).collect::<BTreeMap<_, _>>(),
            "precision": precision,
        });
        std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default() + "\n")
            .map_err(|e| e.to_string())?;
    }
    if args.contains(&"--record") {
        let g = inference::record_calls(&t.index, &t.base, "HEAD", model_calls, precision)
            .map_err(|e| e.to_string())?;
        println!("{}", g.id);
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct SpecFile {
    role: Role,
    /// A graph key, a symbol id (`path#Name`) or a unique name.
    symbol: String,
    #[serde(default)]
    reason: String,
}

fn taint_cmd(args: &[&str]) -> Result<(), String> {
    let t = target(args)?;
    let table = static_graph(&t)?;
    let specs: Vec<Spec> = if let Some(file) = value(args, "--specs") {
        let raw: Vec<SpecFile> =
            serde_json::from_str(&std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?)
                .map_err(|e| format!("{file}: {e}"))?;
        let mut out = Vec::new();
        for s in raw {
            let node = table
                .find(&s.symbol)
                .or_else(|| {
                    s.symbol.split_once('#').and_then(|(p, n)| {
                        table
                            .find_name(n.rsplit('.').next().unwrap_or(n))
                            .into_iter()
                            .find(|&x| t_path(&table, x) == p && table.nodes.qualified[x as usize] == n)
                    })
                })
                .or_else(|| {
                    let v = table.find_name(&s.symbol);
                    (v.len() == 1).then(|| v[0])
                })
                .ok_or_else(|| format!("unknown or ambiguous symbol `{}`", s.symbol))?;
            out.push(Spec {
                role: s.role,
                key: table.nodes.key[node as usize].clone(),
                name: table.nodes.qualified[node as usize].clone(),
                proposed_by: "manual".into(),
                reason: s.reason,
            });
        }
        out
    } else {
        let model = need(args, "--model")?;
        let cap = cap(args)?;
        let mut gw = gateway_chat(model, cap.clone(), &t.name, "taint-specification")?;
        let mut chat = Cached::open(cache_path(&t.name, model, "taint"), Some(&mut gw));
        let mut texts = Texts::new(&t)?;
        let mut nodes: Vec<u32> = (table.files.len() as u32..table.len() as u32)
            .filter(|&n| texts.get(t_path(&table, n)).is_some())
            .collect();
        if let Some(n) = value(args, "--limit") {
            nodes.truncate(n.parse().map_err(|_| "--limit needs a number")?);
        }
        let (specs, stats) = taint::propose(
            &table,
            &nodes,
            |n| {
                let p = t_path(&table, n).to_string();
                texts.get(&p).and_then(|s| {
                    s.lines()
                        .nth(table.nodes.line[n as usize].saturating_sub(1) as usize)
                        .map(String::from)
                })
            },
            &mut chat,
            model,
        );
        chat.save()?;
        println!(
            "{} calls: {} specifications accepted, {} refused, {} failed; spent ${:.4} of ${:.2}",
            stats.calls,
            stats.accepted,
            stats.refused,
            stats.failed,
            cap.spent(),
            cap.limit()
        );
        if let Some(why) = &chat.stopped {
            return Err(stopped(why, chat.fresh));
        }
        specs
    };
    let (g, dropped, flows) =
        inference::record_taint(&t.index, &t.base, "HEAD", &specs).map_err(|e| e.to_string())?;
    println!(
        "{} specifications ({} dropped as unknown): {flows} inferred taint flows, findings for review",
        specs.len() - dropped,
        dropped
    );
    println!("{}", g.id);
    Ok(())
}

fn t_path(t: &LinkTable, n: u32) -> &str {
    t.node_path(n)
}

fn flows(args: &[&str]) -> Result<(), String> {
    let t = target(args)?;
    let (table, _) = current_graph(&t)?;
    let layer = inference::load(&t.index.store, &t.base)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let by_key: BTreeMap<&str, &Spec> = layer.specs.iter().map(|s| (s.key.as_str(), s)).collect();
    let mut out = Vec::new();
    for e in 0..table.edges.src.len() as u32 {
        let v = table.edge(e);
        if v.kind != EdgeKind::Taints || v.tier != Tier::Inferred {
            continue;
        }
        let (src, dst) = (&table.nodes.key[v.src as usize], &table.nodes.key[v.dst as usize]);
        let spec = match (by_key.get(src.as_str()), by_key.get(dst.as_str())) {
            (Some(a), Some(b)) => format!("source by {}, sink by {}", a.proposed_by, b.proposed_by),
            _ => format!(
                "{} ({})",
                v.rule.name(),
                v.rule.evidence_extractor().unwrap_or("")
            ),
        };
        out.push(cerag_verify::advanced::TaintFlow {
            source: table.nodes.qualified[v.src as usize].clone(),
            sink: table.nodes.qualified[v.dst as usize].clone(),
            path: table.files[v.file as usize].clone(),
            line: v.line,
            spec,
        });
    }
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    Ok(())
}

fn show(args: &[&str]) -> Result<(), String> {
    let t = target(args)?;
    let layer: Layer = inference::load(&t.index.store, &t.base)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    if args.contains(&"--json") {
        println!("{}", serde_json::to_string_pretty(&layer).unwrap_or_default());
        return Ok(());
    }
    println!("generation {}", t.base.id);
    for i in &layer.imports {
        println!(
            "analyser {} {}: {} flows, {} edges at tier {}",
            i.tool,
            i.version,
            i.flows,
            i.edges,
            i.tier.name()
        );
    }
    let mut per: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for c in &layer.calls {
        *per.entry((c.language.as_str(), c.model.as_str())).or_default() += 1;
    }
    for ((lang, model), n) in &per {
        println!(
            "model calls {lang} by {model}: {n} ({})",
            if layer.enabled(lang, model) {
                "applied"
            } else {
                "stored, not applied"
            }
        );
    }
    for p in &layer.precision {
        println!(
            "precision {} {}: {} over {} judged against {} -> {}",
            p.language,
            p.model,
            p.precision.map_or("-".into(), |x| format!("{x:.3}")),
            p.judged,
            p.ground_truth,
            if p.enabled { "enabled" } else { "not enabled" }
        );
    }
    println!(
        "taint: {} specifications, {} inferred flows",
        layer.specs.len(),
        layer.taint.len()
    );
    Ok(())
}

fn communities_cmd(args: &[&str]) -> Result<(), String> {
    let t = target(args)?;
    let (table, _) = current_graph(&t)?;
    let c = cerag_link::communities::communities(&table);
    if args.contains(&"--json") {
        println!("{}", serde_json::to_string_pretty(&c).unwrap_or_default());
        return Ok(());
    }
    let limit: usize = value(args, "--limit").and_then(|v| v.parse().ok()).unwrap_or(20);
    println!(
        "{} communities (modularity {:.3}); {} files with no resolved use across files",
        c.communities.len(),
        c.modularity,
        c.isolated
    );
    for x in c.communities.iter().take(limit) {
        println!(
            "#{} {} files, cohesion {:.2}, {} directories, {:.0}% in {}{}",
            x.id,
            x.files.len(),
            x.cohesion,
            x.directories,
            x.directory_purity * 100.0,
            x.main_directory,
            if c.cross_directory.contains(&x.id) {
                "  [spans directories]"
            } else {
                ""
            }
        );
        for f in x.files.iter().take(6) {
            println!("    {f}");
        }
        if x.files.len() > 6 {
            println!("    … {} more", x.files.len() - 6);
        }
    }
    Ok(())
}

fn export_cmd(args: &[&str]) -> Result<(), String> {
    let t = target(args)?;
    let (table, _) = current_graph(&t)?;
    let mut seeds = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a.starts_with("--") {
            it.next();
            continue;
        }
        let found = table
            .find(a)
            .map(|n| vec![n])
            .unwrap_or_else(|| match a.split_once('#') {
                Some((p, q)) => table
                    .find_name(q.rsplit('.').next().unwrap_or(q))
                    .into_iter()
                    .filter(|&n| table.node_path(n) == p && table.nodes.qualified[n as usize] == q)
                    .collect(),
                None => table
                    .find(&cerag_link::model::file_key(a))
                    .map(|n| vec![n])
                    .unwrap_or_else(|| table.find_name(a)),
            });
        if found.is_empty() {
            return Err(format!("no node named `{a}`"));
        }
        seeds.extend(found);
    }
    if seeds.is_empty() {
        return Err(USAGE.into());
    }
    let mut opts = cerag_link::export::Options::default();
    if let Some(v) = value(args, "--depth") {
        opts.depth = v.parse().map_err(|_| "--depth needs a number")?;
    }
    if let Some(v) = value(args, "--max-nodes") {
        opts.max_nodes = v.parse().map_err(|_| "--max-nodes needs a number")?;
    }
    if let Some(v) = value(args, "--text-bytes") {
        opts.text_bytes = v.parse().map_err(|_| "--text-bytes needs a number")?;
    }
    if let Some(v) = value(args, "--min-tier") {
        opts.min_tier = Tier::parse(v).ok_or_else(|| format!("unknown tier `{v}`"))?;
    }
    if let Some(v) = value(args, "--kinds") {
        for k in v.split(',') {
            let kind = EdgeKind::ALL
                .into_iter()
                .find(|e| e.name().eq_ignore_ascii_case(k))
                .ok_or_else(|| format!("unknown edge kind `{k}`"))?;
            opts.kinds.push(kind);
        }
    }
    let mut texts = Texts::new(&t)?;
    let sub = cerag_link::export::export(&table, &seeds, &opts, |n| {
        let path = table.node_path(n).to_string();
        let src = texts.get(&path)?;
        if (n as usize) < table.files.len() {
            return Some(src);
        }
        // The definition's lines: from its line to the next definition in the file, at most 80.
        let first = table.nodes.line[n as usize].max(1) as usize;
        Some(
            src.lines()
                .skip(first - 1)
                .take(80)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    });
    let json = serde_json::to_string_pretty(&sub).unwrap_or_default() + "\n";
    match value(args, "--out") {
        Some(p) => {
            std::fs::write(Path::new(p), json).map_err(|e| format!("{p}: {e}"))?;
            eprintln!(
                "{} nodes, {} edges{}",
                sub.nodes.len(),
                sub.edges.len(),
                if sub.truncated { " (truncated)" } else { "" }
            );
        }
        None => print!("{json}"),
    }
    Ok(())
}
