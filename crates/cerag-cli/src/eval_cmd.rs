//! `cerag eval bakeoff|ablate` (BP-31: RET-036, RET-040, RET-067): the embedding-model bake-off on a
//! public code-search set, and retrieval-only ablations of the B2 to B5 retrieval layers on a
//! repository-level query set. Both write per-query rows for the paired statistics in `cerag_eval`
//! (`python -m cerag_eval gate`).
//!
//! Models are OpenRouter candidates (`cerag_models::adapters::openrouter`). Every call goes through the
//! gateway with a spend cap kept in a ledger file, so the cap holds across runs; vectors are cached in
//! the segment store, so a re-run sends only what was never embedded. Only public data is sent.

use crate::index_cmd::{fail, open, parse_isolation};
use cerag_cas::SegmentStore;
use cerag_models::adapters::openrouter;
use cerag_models::gateway::{Approval, Caller, EnvKeys, Gateway, Register, SpendCap};
use cerag_models::pipeline::{self, Input, Options, Stored};
use cerag_models::{DataClass, EmbeddingProvider, InputType, Reranker};
use cerag_vector::VectorStore;
use cerag_vector::flat::{Flat, Mode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

const USAGE: &str =
    "usage: cerag eval bakeoff --set DIR --models ID,... --ledger FILE --out DIR [--cap USD] [--estimate]
       cerag eval ablate --repo DIR --queries FILE --model ID --reranker ID --ledger FILE --out DIR
                         [--profiles B2,B3,B4,B5,B2D,B2S,B2R,...] [--chat ID] [--sample N] [--cap USD] [--estimate]
       cerag eval issues --set DIR --model ID --reranker ID --ledger FILE --out DIR
                         [--profiles L2,I2,L4,I4,I2R,I2Q,I2H] [--chat ID] [--cap USD] [--estimate]
       cerag eval prune --repo DIR --queries FILE --out DIR
       cerag eval router --set FILE --out DIR [--folds N] [--threshold P]";

pub(crate) fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

pub(crate) fn need<'a>(args: &'a [&'a str], name: &str) -> Result<&'a str, String> {
    value(args, name).ok_or_else(|| format!("{name} is required\n{USAGE}"))
}

/// `cerag eval …`.
pub fn eval(args: &[&str]) -> ExitCode {
    let r = match args {
        ["bakeoff", rest @ ..] => bakeoff(rest),
        ["ablate", rest @ ..] => ablate(rest),
        ["issues", rest @ ..] => issues(rest),
        ["prune", rest @ ..] => prune(rest),
        ["router", rest @ ..] => learned_router(rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// OpenRouter's base, or a stand-in (`CERAG_OPENROUTER_BASE`, tests).
fn base() -> String {
    std::env::var("CERAG_OPENROUTER_BASE").unwrap_or_else(|_| openrouter::BASE.to_string())
}

pub(crate) fn cap(args: &[&str]) -> Result<Arc<SpendCap>, String> {
    let limit: f64 = value(args, "--cap")
        .unwrap_or("2")
        .parse()
        .map_err(|_| "--cap takes dollars")?;
    let ledger = PathBuf::from(need(args, "--ledger")?);
    Ok(Arc::new(
        SpendCap::new(limit, Some(ledger)).map_err(|e| format!("spend ledger: {e}"))?,
    ))
}

/// The evaluation gateway: OpenRouter approved for embeddings and reranking (decided 2026-11-17 for
/// BP-31, public data only), keys from `CERAG_KEY_OPENROUTER`, capped.
pub(crate) fn gateway(cap: Arc<SpendCap>) -> Gateway {
    let register = Register::new([Approval {
        provider: openrouter::PROVIDER.into(),
        data_class: DataClass::EmbeddingsOnly,
        approved_by: "project owner, BP-31 (public evaluation data only)".into(),
        approved_on: "2026-11-17".into(),
    }]);
    Gateway::new(
        register,
        Arc::new(EnvKeys),
        Arc::new(|_: &Caller| cerag_core::config::ExternalProcessing::EmbeddingsOnly),
    )
    .with_cap(cap)
}

fn candidate(id: &str) -> Result<openrouter::Candidate, String> {
    openrouter::candidate_by_id(id).ok_or_else(|| {
        let ids: Vec<String> = openrouter::candidates().into_iter().map(|c| c.info.id).collect();
        format!("{id} is not a BP-31 candidate; candidates: {}", ids.join(", "))
    })
}

pub(crate) fn embedder(id: &str) -> Result<(openrouter::Candidate, Arc<dyn EmbeddingProvider>), String> {
    let c = candidate(id)?;
    let e = openrouter::endpoint(&base()).map_err(|e| e.to_string())?;
    let m: Arc<dyn EmbeddingProvider> = Arc::new(openrouter::embedding(e, c.info.clone()));
    Ok((c, m))
}

pub(crate) fn reranker(id: &str) -> Result<Arc<dyn Reranker>, String> {
    let c = candidate(id)?;
    let e = openrouter::endpoint(&base()).map_err(|e| e.to_string())?;
    Ok(Arc::new(openrouter::Rerank::new(e, c.info)))
}

pub(crate) fn caller(repo: &str, task: &str) -> Caller {
    Caller {
        tenant: "local".into(),
        repo: repo.into(),
        task_class: Some(task.into()),
        task_id: None,
    }
}

pub(crate) fn opts() -> Options {
    Options {
        batch_inputs: 96,
        batch_tokens: 24_000,
        retries: 6,
        ..Options::default()
    }
}

pub(crate) fn read_jsonl(p: &Path) -> Result<Vec<Value>, String> {
    std::fs::read_to_string(p)
        .map_err(|e| format!("{}: {e}", p.display()))?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| format!("{}: {e}", p.display())))
        .collect()
}

pub(crate) fn write(out: &Path, name: &str, text: &str) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    std::fs::write(out.join(name), text).map_err(|e| format!("{}: {e}", out.join(name).display()))
}

fn safe(id: &str) -> String {
    id.replace(['/', ':'], "_")
}

pub(crate) fn pct(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

/// Ranking metrics for one query: nDCG@10, reciprocal rank within 10, recall at 10 and 100.
fn metrics(ranked: &[String], relevant: &BTreeSet<String>) -> (f64, f64, f64, f64) {
    let dcg: f64 = ranked
        .iter()
        .take(10)
        .enumerate()
        .filter(|(_, d)| relevant.contains(*d))
        .map(|(i, _)| 1.0 / (i as f64 + 2.0).log2())
        .sum();
    let ideal: f64 = (0..relevant.len().min(10))
        .map(|i| 1.0 / (i as f64 + 2.0).log2())
        .sum();
    let rr = ranked
        .iter()
        .take(10)
        .position(|d| relevant.contains(d))
        .map_or(0.0, |i| 1.0 / (i as f64 + 1.0));
    let n = relevant.len().max(1) as f64;
    let at = |k: usize| ranked.iter().take(k).filter(|d| relevant.contains(*d)).count() as f64 / n;
    (if ideal > 0.0 { dcg / ideal } else { 0.0 }, rr, at(10), at(100))
}

/// Query vectors, cached in the segment store like document vectors (under the query text with a
/// marker, so a query never shares an entry with an identical document).
fn embed_queries<S: SegmentStore>(
    g: &Gateway,
    model: &dyn EmbeddingProvider,
    caller: &Caller,
    store: &S,
    queries: &[(String, String)],
) -> Result<(Vectors, Vec<f64>), String> {
    let info = model.info();
    let dims = info.dimensions.first().copied();
    let mut out = HashMap::new();
    let mut latency = Vec::new();
    let key_of = |text: &str| {
        pipeline::cache_key(
            &info.key(),
            dims,
            cerag_models::Quantization::F32,
            &format!("\u{0}query\u{0}{text}"),
        )
    };
    let mut todo: Vec<(&String, &String)> = Vec::new();
    for (id, text) in queries {
        match store.get::<Stored>(&key_of(text)).map_err(|e| e.to_string())? {
            Some(v) => {
                out.insert(id.clone(), v.to_f32());
            }
            None => todo.push((id, text)),
        }
    }
    let call = |texts: &[String]| -> Result<Vec<Vec<f32>>, String> {
        let mut attempt = 0;
        loop {
            match g.embed(model, caller, texts, InputType::Query, None) {
                Err(cerag_models::ModelError::RateLimited(ms)) if attempt < 6 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(ms.clamp(500, 60_000)));
                }
                Err(e) if attempt < 6 && pipeline::transient(&e) => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(1_000 << attempt));
                }
                r => break r.map(|r| r.vectors).map_err(|e| e.to_string()),
            }
        }
    };
    // The first 50 one at a time, timed (a search embeds one query); the rest in batches.
    let (single, batched) = todo.split_at(todo.len().min(50));
    let mut put = |id: &String, text: &String, v: Vec<f32>| -> Result<(), String> {
        store
            .put(&key_of(text), &Stored::new(&v, cerag_models::Quantization::F32))
            .map_err(|e| e.to_string())?;
        out.insert(id.clone(), v);
        Ok(())
    };
    for (id, text) in single {
        let t = Instant::now();
        let v = call(std::slice::from_ref(*text))?
            .into_iter()
            .next()
            .ok_or("no vector for a query")?;
        latency.push(t.elapsed().as_secs_f64() * 1e3);
        put(id, text, v)?;
    }
    for batch in batched.chunks(64) {
        let texts: Vec<String> = batch.iter().map(|(_, t)| (*t).clone()).collect();
        let vs = call(&texts)?;
        if vs.len() != batch.len() {
            return Err("vector count differs from query count".into());
        }
        for ((id, text), v) in batch.iter().zip(vs) {
            put(id, text, v)?;
        }
    }
    store.flush().map_err(|e| e.to_string())?;
    Ok((out, latency))
}

/// Vectors by id.
type Vectors = HashMap<String, Vec<f32>>;

fn unit(mut v: Vec<f32>) -> Vec<f32> {
    cerag_vector::normalise(&mut v);
    v
}

/// `cerag eval bakeoff`: each model embeds the set's corpus and queries; exact, int8, binary and
/// reduced-dimension searches are scored against the judgements.
fn bakeoff(args: &[&str]) -> Result<(), String> {
    let set = PathBuf::from(need(args, "--set")?);
    let out = PathBuf::from(need(args, "--out")?);
    let models: Vec<&str> = need(args, "--models")?
        .split(',')
        .filter(|s| !s.is_empty())
        .collect();
    let cap = cap(args)?;
    let corpus = read_jsonl(&set.join("corpus.jsonl"))?;
    let queries = read_jsonl(&set.join("queries.jsonl"))?;
    let mut qrels: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in std::fs::read_to_string(set.join("qrels.tsv"))
        .map_err(|e| e.to_string())?
        .lines()
        .skip(1)
    {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() >= 3 && f[2].trim() != "0" {
            qrels
                .entry(f[0].to_string())
                .or_default()
                .insert(f[1].to_string());
        }
    }
    let docs: Vec<(String, String)> = corpus
        .iter()
        .filter_map(|d| Some((d["_id"].as_str()?.to_string(), d["text"].as_str()?.to_string())))
        .collect();
    let qs: Vec<(String, String)> = queries
        .iter()
        .filter_map(|q| Some((q["_id"].as_str()?.to_string(), q["text"].as_str()?.to_string())))
        .filter(|(id, _)| qrels.contains_key(id))
        .collect();
    let set_name = set
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("set")
        .to_string();
    let doc_tokens =
        cerag_models::adapters::estimate_tokens(&docs.iter().map(|d| d.1.clone()).collect::<Vec<_>>());
    println!(
        "{set_name}: {} documents (~{:.2}M tokens), {} judged queries; spent ${:.4} of ${:.2}",
        docs.len(),
        doc_tokens as f64 / 1e6,
        qs.len(),
        cap.spent(),
        cap.limit()
    );
    if args.contains(&"--estimate") {
        for m in &models {
            let c = candidate(m)?;
            let p = c.info.usd_per_mtok_in.unwrap_or(0.0);
            println!(
                "  {m}: about ${:.4} for the corpus at ${p}/M",
                doc_tokens as f64 * p / 1e6
            );
        }
        return Ok(());
    }
    let idx = open()?;
    let g = gateway(cap.clone());
    for m in &models {
        let (c, model) = embedder(m)?;
        let who = caller(&format!("public/{set_name}"), "bakeoff");
        let before = cap.spent();
        let inputs: Vec<Input> = docs
            .iter()
            .map(|(id, t)| Input {
                chunk_id: id.clone(),
                text: t.clone(),
                classes: 0,
            })
            .collect();
        let started = Instant::now();
        let run = pipeline::run(&g, model.as_ref(), &who, &idx.store, &inputs, &opts());
        idx.store.flush().map_err(|e| e.to_string())?;
        let (keys, report) = run.map_err(|e| format!("{m}: {e}"))?;
        let doc_ms = started.elapsed().as_secs_f64() * 1e3;
        let (qv, latency) = embed_queries(&g, model.as_ref(), &who, &idx.store, &qs)?;
        let usd = cap.spent() - before;
        // Vectors.
        let mut vecs: Vec<(String, Vec<f32>)> = Vec::with_capacity(keys.len());
        for (id, k) in &keys {
            if let Some(v) = idx.store.get::<Stored>(k).map_err(|e| e.to_string())? {
                vecs.push((id.clone(), unit(v.to_f32())));
            }
        }
        let dims = vecs.first().map_or(0, |v| v.1.len());
        let mut variants: Vec<(String, Flat)> = vec![
            ("f32".into(), Flat::new(Mode::Exact, None, 200)),
            ("int8+rescore".into(), Flat::new(Mode::Int8, None, 200)),
            ("binary+rescore".into(), Flat::new(Mode::Binary, None, 200)),
        ];
        for d in [dims / 2, dims / 4] {
            if d >= 64 {
                variants.push((format!("f32@{d}"), Flat::new(Mode::Exact, Some(d), 200)));
            }
        }
        let ns = vec!["c".to_string()];
        let mut rows = Vec::new();
        let mut summary = Vec::new();
        for (name, store) in &variants {
            store.add("c", &vecs).map_err(|e| e.to_string())?;
            let (mut nd, mut rr, mut r10, mut r100) = (0.0, 0.0, 0.0, 0.0);
            for (qid, _) in &qs {
                let Some(q) = qv.get(qid) else { continue };
                let ranked: Vec<String> = store
                    .search(&ns, &unit(q.clone()), 100)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|n| n.id)
                    .collect();
                let (a, b, c10, c100) = metrics(&ranked, &qrels[qid]);
                if name == "f32" {
                    rows.push(json!({"query": qid, "class": "cosqa", "ndcg10": a, "rr10": b, "recall10": c10, "recall100": c100}));
                }
                nd += a;
                rr += b;
                r10 += c10;
                r100 += c100;
            }
            let n = qs.len().max(1) as f64;
            let (scan, full) = store.bytes_per_vector(dims);
            summary.push(json!({
                "variant": name, "ndcg10": nd / n, "mrr10": rr / n, "recall10": r10 / n, "recall100": r100 / n,
                "scan_bytes_per_vector": scan, "full_bytes_per_vector": full,
                "index_mb": (scan * vecs.len()) as f64 / 1e6,
            }));
        }
        let s = json!({
            "set": set_name, "model": m, "provider": "openrouter", "priced_on": openrouter::PRICED_ON,
            "licence": c.licence, "open_weights": c.open_weights,
            "usd_per_mtok": c.info.usd_per_mtok_in, "max_input_tokens": c.info.max_input_tokens,
            "dimensions": dims, "documents": vecs.len(), "queries": qs.len(),
            "embedded_now": report.embedded, "cached": report.cached, "truncated": report.truncated,
            "requests": report.requests, "tokens": report.tokens, "usd_this_run": usd,
            "corpus_embed_ms": doc_ms,
            "query_latency_ms": {"p50": pct(&latency, 0.5), "p95": pct(&latency, 0.95), "n": latency.len()},
            "variants": summary,
        });
        let file = safe(m);
        write(
            &out,
            &format!("{file}.json"),
            &serde_json::to_string_pretty(&s).unwrap_or_default(),
        )?;
        write(
            &out,
            &format!("{file}.perquery.jsonl"),
            &rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )?;
        let f32 = &s["variants"][0];
        println!(
            "  {m:<42} nDCG@10 {:.3}  MRR@10 {:.3}  R@100 {:.3}  dims {dims:<5} ${usd:.4} this run (${:.4} spent)",
            f32["ndcg10"].as_f64().unwrap_or(0.0),
            f32["mrr10"].as_f64().unwrap_or(0.0),
            f32["recall100"].as_f64().unwrap_or(0.0),
            cap.spent()
        );
    }
    Ok(())
}

/// A citation's file and line span: `path:start-end@commit`, `path:line@commit`, or `path@commit` for
/// a whole file (every line).
pub(crate) fn citation_span(c: &str) -> (&str, u64, u64) {
    let left = c.rsplit_once('@').map_or(c, |(l, _)| l);
    match left.rsplit_once(':') {
        Some((path, range))
            if !range.is_empty() && range.bytes().all(|b| b.is_ascii_digit() || b == b'-') =>
        {
            let (a, b) = range.split_once('-').unwrap_or((range, range));
            (path, a.parse().unwrap_or(0), b.parse().unwrap_or(u64::MAX))
        }
        _ => (left, 0, u64::MAX),
    }
}

/// One retrieval profile (requirement.md Section 16 profiles, retrieval-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Profile {
    dense: bool,
    rerank: bool,
    graph: bool,
    /// Generated chunk descriptions (BP-53, ING-094).
    descriptions: bool,
    /// Generated file summaries (BP-53, ING-093).
    summaries: bool,
    /// Research-stage layers (BP-56).
    research: Research,
}

/// `B2` to `B5`, optionally followed by `D` (generated descriptions) and `S` (generated file
/// summaries), for example `B2D` or `B2DS`.
fn profile(name: &str) -> Result<Profile, String> {
    let base = name.get(..2).unwrap_or_default();
    let extra = name.get(2..).unwrap_or_default();
    let (dense, rerank, graph) = match base {
        "B2" => (false, false, false),
        "B3" => (true, false, false),
        "B4" => (true, true, false),
        "B5" => (true, true, true),
        _ => {
            return Err(format!(
                "unknown profile {name}: B2, B3, B4 or B5, then D and/or S"
            ));
        }
    };
    let generated: String = extra.chars().filter(|c| matches!(c, 'D' | 'S')).collect();
    let research: String = extra.chars().filter(|c| !matches!(c, 'D' | 'S')).collect();
    let research = Research::parse(&research);
    if !matches!(generated.as_str(), "" | "D" | "S" | "DS") || research.is_none() {
        return Err(format!(
            "unknown profile {name}: B2, B3, B4 or B5, then D and/or S, then any of R, Q, H"
        ));
    }
    Ok(Profile {
        dense,
        rerank,
        graph,
        descriptions: generated.contains('D'),
        summaries: generated.contains('S'),
        research: research.unwrap_or_default(),
    })
}

/// `cerag eval ablate`: indexes and embeds the repository, then runs every query through `search`
/// under each profile and scores the files returned against the query's gold file and line.
fn ablate(args: &[&str]) -> Result<(), String> {
    let repo_dir = std::fs::canonicalize(need(args, "--repo")?).map_err(|e| e.to_string())?;
    let mut queries = read_jsonl(Path::new(need(args, "--queries")?))?;
    // `--sample N`: N queries evenly spaced through the set, the same N every run.
    if let Some(n) = value(args, "--sample") {
        let n: usize = n.parse().map_err(|_| "--sample takes a count")?;
        if n > 0 && n < queries.len() {
            let step = queries.len() as f64 / n as f64;
            queries = (0..n)
                .map(|i| queries[(i as f64 * step) as usize].clone())
                .collect();
        }
    }
    let out = PathBuf::from(need(args, "--out")?);
    let profiles: Vec<&str> = value(args, "--profiles")
        .unwrap_or("B2,B3,B4,B5")
        .split(',')
        .collect();
    let mut models_needed = false;
    for p in &profiles {
        models_needed |= profile(p)?.dense;
    }
    // Lexical-only profiles need no model and make no paid call.
    let model_id = if models_needed {
        need(args, "--model")?
    } else {
        value(args, "--model").unwrap_or("none")
    };
    let rerank_id = if models_needed {
        need(args, "--reranker")?
    } else {
        value(args, "--reranker").unwrap_or("none")
    };
    let cap = cap(args)?;
    let target = cerag_tools::RepoTarget::local(&repo_dir).map_err(|e| e.to_string())?;
    let repo = cerag_git::Repo::open(&repo_dir).map_err(|e| e.to_string())?;
    let idx = open()?;
    let r = cerag_catalog::ingest(
        &repo,
        &idx.store,
        &idx.catalog,
        &cerag_catalog::IngestOptions {
            repo_name: target.name.clone(),
            rev: "HEAD".into(),
            ref_name: "HEAD".into(),
            config_hash: "cli-defaults".into(),
            isolation: parse_isolation(),
        },
    )
    .map_err(|e| e.to_string())?;
    let g = gateway(cap.clone());
    let mut index_usd = 0.0;
    let mut embedders: Vec<Arc<dyn EmbeddingProvider>> = Vec::new();
    let mut rr = None;
    if models_needed {
        let (c, model) = embedder(model_id)?;
        let who = caller(&target.name, "ablation-index");
        if args.contains(&"--estimate") {
            let ins =
                cerag_catalog::embed::inputs(&repo, &idx.store, &r.generation).map_err(|e| e.to_string())?;
            let texts: Vec<String> = ins.into_iter().map(|(i, _)| i.text).collect();
            let t = cerag_models::adapters::estimate_tokens(&texts);
            println!(
                "{} chunks, ~{:.2}M tokens: about ${:.4} with {model_id}; spent ${:.4} of ${:.2}",
                texts.len(),
                t as f64 / 1e6,
                t as f64 * c.info.usd_per_mtok_in.unwrap_or(0.0) / 1e6,
                cap.spent(),
                cap.limit()
            );
            return Ok(());
        }
        let before = cap.spent();
        let (set_key, report) = cerag_catalog::embed::embed_generation(
            &repo,
            &idx.store,
            &r.generation,
            &g,
            model.as_ref(),
            &who,
            &opts(),
        )
        .map_err(|e| format!("embedding: {e}"))?;
        let published =
            cerag_catalog::embed::publish(&idx.catalog, &r.generation, &set_key, &model.info().key(), "HEAD")
                .map_err(|e| e.to_string())?;
        index_usd = cap.spent() - before;
        println!(
            "{}: {} chunks embedded ({} cached, {} new, {} truncated) for ${index_usd:.4} -> {}",
            target.name,
            report.cached + report.embedded,
            report.cached,
            report.embedded,
            report.truncated,
            published.id
        );
        embedders.push(model);
        rr = Some(reranker(rerank_id)?);
    } else if args.contains(&"--estimate") {
        println!("lexical profiles only: no model calls, $0");
        return Ok(());
    }
    // Generated retrieval fields (BP-53), loaded only where the cited code is unchanged (INC-096).
    let derived = profiles
        .iter()
        .any(|p| profile(p).is_ok_and(|p| p.descriptions || p.summaries))
        .then(|| -> Result<_, String> {
            let store = cerag_derived::Store::open(&crate::derived_cmd::home(), &target.name)
                .map_err(|e| e.to_string())?;
            let root = r.generation.root().ok_or("malformed generation")?;
            let blobs = cerag_catalog::manifest::files(&idx.store, &root)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|(p, f)| (p, f.blob_oid))
                .collect();
            let loaded = store.load(&blobs);
            println!(
                "{}: {} generated artefacts valid, {} stale, {} broken",
                target.name,
                loaded.artefacts.len(),
                loaded.stale.len(),
                loaded.broken.len()
            );
            Ok(Arc::new(cerag_derived::index::Retrieval::build(
                &loaded.artefacts,
            )))
        })
        .transpose()?;
    let mut engine = cerag_tools::Engine::new(
        idx,
        cerag_tools::cursor::CursorKey::from_bytes([0; 32]),
        vec![target.clone()],
    );
    // With a chat model the gateway also approves generation (public data only, BP-56), under the same
    // cap.
    if profiles
        .iter()
        .any(|p| profile(p).is_ok_and(|p| p.research.any()))
    {
        let (g, chat) = research_chat(args, cap.clone())?;
        engine.gateway = Arc::new(g);
        engine.reasoner = Some(chat);
    } else {
        engine.gateway = Arc::new(g);
    }
    engine.embedders = embedders;
    if let Some(d) = derived {
        engine.derived.insert(target.name.clone(), d);
    }
    let ctx = cerag_tools::CallContext::default();
    for p in &profiles {
        let pr = profile(p)?;
        engine.layers.dense = pr.dense;
        engine.layers.graph_expansion = pr.graph;
        engine.layers.descriptions = pr.descriptions;
        engine.layers.summaries = pr.summaries;
        engine.reranker = if pr.rerank { rr.clone() } else { None };
        pr.research.apply(&mut engine);
        let (dense, rerank, graph) = (pr.dense, pr.rerank, pr.graph);
        let mut rows = Vec::new();
        let (mut hit1, mut rr10, mut r10, mut line10) = (0.0, 0.0, 0.0, 0.0);
        let mut lat = Vec::new();
        for q in &queries {
            let (Some(id), Some(text), Some(gold), Some(line)) = (
                q["_id"].as_str(),
                q["text"].as_str(),
                q["path"].as_str(),
                q["line"].as_u64(),
            ) else {
                continue;
            };
            let spent = cap.spent();
            // A layer that failed on a provider's transient error leaves a note; the query is run again
            // (up to three times) so that the profile is measured, not the provider's outage. The
            // latency kept is the last attempt's.
            let mut attempts = 0;
            let (env, ms) = loop {
                let t = Instant::now();
                let env = cerag_tools::call(
                    &engine,
                    cerag_tools::Profile::Full,
                    "search",
                    &json!({"query": text, "limit": 20, "max_tokens": 20000}),
                    &ctx,
                )
                .map_err(|e| format!("{id}: {e:?}"))?;
                let ms = t.elapsed().as_secs_f64() * 1e3;
                let failed = env.notes.iter().any(|n| n.contains("did not run"));
                if !failed || attempts == 3 {
                    break (env, ms);
                }
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(2_000 << attempts));
            };
            lat.push(ms);
            let mut files: Vec<String> = Vec::new();
            let mut line_rank = None;
            for (i, it) in env.results.iter().enumerate() {
                let (path, a, b) = citation_span(&it.citation);
                if !files.iter().any(|f| f == path) {
                    files.push(path.to_string());
                }
                if line_rank.is_none() && path == gold && a <= line && line <= b {
                    line_rank = Some(i);
                }
            }
            let rank = files.iter().position(|f| f == gold);
            let h1 = f64::from(rank == Some(0));
            let rrv = rank.filter(|r| *r < 10).map_or(0.0, |r| 1.0 / (r as f64 + 1.0));
            let a10 = f64::from(rank.is_some_and(|r| r < 10));
            let l10 = f64::from(line_rank.is_some_and(|r| r < 10));
            hit1 += h1;
            rr10 += rrv;
            r10 += a10;
            line10 += l10;
            let class = env
                .route
                .as_ref()
                .map(|r| format!("{:?}", r.class).to_lowercase())
                .unwrap_or_default();
            let notes: Vec<&String> = env.notes.iter().filter(|n| n.contains("did not run")).collect();
            rows.push(json!({
                "query": id, "class": class, "hit1": h1, "rr10": rrv, "recall10": a10, "line_hit10": l10,
                "latency_ms": ms, "usd": cap.spent() - spent,
                "paths": env.route.as_ref().map(|r| r.paths.clone()).unwrap_or_default(),
                "degraded": notes, "retries": attempts,
            }));
        }
        let n = rows.len().max(1) as f64;
        let usd: f64 = rows.iter().filter_map(|r| r["usd"].as_f64()).sum();
        let degraded = rows
            .iter()
            .filter(|r| r["degraded"].as_array().is_some_and(|a| !a.is_empty()))
            .count();
        let s = json!({
            "profile": p, "repo": need(args, "--repo")?, "queries": rows.len(),
            "embedding_model": model_id, "reranker": if rerank { Some(rerank_id) } else { None },
            "graph_expansion": graph, "dense": dense,
            "descriptions": pr.descriptions, "summaries": pr.summaries,
            "chat_model": pr.research.any().then(|| value(args, "--chat")).flatten(),
            "reasoning_rerank": pr.research.reason, "decompose": pr.research.decompose,
            "hypothetical": pr.research.hypothetical,
            "hit1": hit1 / n, "mrr10": rr10 / n, "recall10": r10 / n, "line_hit10": line10 / n,
            "latency_ms": {"p50": pct(&lat, 0.5), "p95": pct(&lat, 0.95)},
            "usd_per_query": usd / n, "usd": usd, "index_usd": index_usd, "degraded_queries": degraded,
        });
        write(
            &out,
            &format!("{p}.json"),
            &serde_json::to_string_pretty(&s).unwrap_or_default(),
        )?;
        write(
            &out,
            &format!("{p}.perquery.jsonl"),
            &rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )?;
        println!(
            "  {p}: hit@1 {:.3}  MRR@10 {:.3}  R@10 {:.3}  line@10 {:.3}  p95 {:.0} ms  ${:.5}/query  {degraded} degraded",
            hit1 / n,
            rr10 / n,
            r10 / n,
            line10 / n,
            pct(&lat, 0.95),
            usd / n
        );
    }
    println!("spent ${:.4} of ${:.2}", cap.spent(), cap.limit());
    Ok(())
}

/// An issue-localisation profile: (issue route, dense and reranking).
/// The research-stage layers a profile name's suffix turns on (BP-56): `R` reasoning-aware reranking
/// (on every Concept, Change and Issue query: the ablation arm), `Q` query decomposition, `H`
/// hypothetical code. Each needs `--chat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Research {
    reason: bool,
    decompose: bool,
    hypothetical: bool,
}

impl Research {
    fn parse(suffix: &str) -> Option<Self> {
        let mut r = Research::default();
        for c in suffix.chars() {
            let slot = match c {
                'R' => &mut r.reason,
                'Q' => &mut r.decompose,
                'H' => &mut r.hypothetical,
                _ => return None,
            };
            if *slot {
                return None;
            }
            *slot = true;
        }
        Some(r)
    }

    fn any(self) -> bool {
        self.reason || self.decompose || self.hypothetical
    }

    fn apply(self, e: &mut cerag_tools::Engine) {
        e.layers.reasoning_rerank = if self.reason {
            cerag_tools::Trigger::Always
        } else {
            cerag_tools::Trigger::Off
        };
        e.layers.decompose = self.decompose;
        e.layers.hypothetical = self.hypothetical;
    }
}

/// The chat model of the research-stage layers (BP-56), and a gateway approving OpenRouter for
/// generation on public evaluation data only, under the same cap.
fn research_chat(
    args: &[&str],
    cap: Arc<SpendCap>,
) -> Result<(Gateway, Arc<dyn cerag_models::ChatProvider>), String> {
    let id = need(args, "--chat")?;
    let (g, model) = crate::verify_judges::openrouter_chat(
        id,
        cap,
        "project owner, BP-56 (public SWE-bench Lite issues and public crates only, $0.25 cap)",
        "2026-12-18",
    )?;
    Ok((g, Arc::new(model.without_reasoning())))
}

fn issue_profile(name: &str) -> Result<(bool, bool, Research), String> {
    let err = || {
        format!(
            "unknown profile {name}: L2, I2, L4 or I4, then any of R, Q, H (L: the routes before RET-064; I: the issue route; 2: lexical; 4: with dense and reranking; R: reasoning rerank, Q: decomposition, H: hypothetical code)"
        )
    };
    let research = Research::parse(name.get(2..).unwrap_or_default()).ok_or_else(err)?;
    match name.get(..2).unwrap_or_default() {
        "L2" => Ok((false, false, research)),
        "I2" => Ok((true, false, research)),
        "L4" => Ok((false, true, research)),
        "I4" => Ok((true, true, research)),
        _ => Err(err()),
    }
}

/// `cerag eval issues` (RET-064): each issue's repository is indexed at the issue's base commit under a
/// ref of its own, then the issue text is searched under each profile and the files returned are scored
/// against the files the issue's fix changed.
fn issues(args: &[&str]) -> Result<(), String> {
    let set = PathBuf::from(need(args, "--set")?);
    let out = PathBuf::from(need(args, "--out")?);
    let model_id = need(args, "--model")?;
    let rerank_id = need(args, "--reranker")?;
    let profiles: Vec<&str> = value(args, "--profiles")
        .unwrap_or("L2,I2,L4,I4")
        .split(',')
        .collect();
    let mut models_needed = false;
    let mut chat_needed = false;
    for p in &profiles {
        let (_, models, research) = issue_profile(p)?;
        models_needed |= models;
        chat_needed |= research.any();
    }
    let cap = cap(args)?;
    let all = read_jsonl(&set.join("issues.jsonl"))?;
    let idx = open()?;
    let g = gateway(cap.clone());
    let (c, model) = embedder(model_id)?;
    let mut targets: Vec<cerag_tools::RepoTarget> = Vec::new();
    // (issue id, repo name, ref, text, gold files, language)
    let mut prepared: Vec<(String, String, String, String, Vec<String>, String)> = Vec::new();
    let mut index_usd = 0.0;
    let mut est_tokens = 0u64;
    for i in &all {
        let (Some(id), Some(repo_full), Some(base), Some(text)) = (
            i["_id"].as_str(),
            i["repo"].as_str(),
            i["base_commit"].as_str(),
            i["text"].as_str(),
        ) else {
            continue;
        };
        let gold: Vec<String> = i["gold"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.as_str().map(str::to_string))
            .collect();
        let dir = set
            .join("repos")
            .join(repo_full.rsplit('/').next().unwrap_or(repo_full));
        // Materialise the base commit's blobs in one fetch (the clone is partial).
        let ok = std::process::Command::new("git")
            .args(["-C", &dir.to_string_lossy(), "checkout", "-q", "--force", base])
            .status()
            .map_err(|e| e.to_string())?
            .success();
        if !ok {
            return Err(format!("{id}: cannot check out {base}"));
        }
        let target = cerag_tools::RepoTarget::local(&dir).map_err(|e| e.to_string())?;
        let repo = cerag_git::Repo::open(&dir).map_err(|e| e.to_string())?;
        let ref_name = format!("issue/{id}");
        let r = cerag_catalog::ingest(
            &repo,
            &idx.store,
            &idx.catalog,
            &cerag_catalog::IngestOptions {
                repo_name: target.name.clone(),
                rev: base.into(),
                ref_name: ref_name.clone(),
                config_hash: "cli-defaults".into(),
                isolation: parse_isolation(),
            },
        )
        .map_err(|e| format!("{id}: {e}"))?;
        if models_needed {
            if args.contains(&"--estimate") {
                let ins = cerag_catalog::embed::inputs(&repo, &idx.store, &r.generation)
                    .map_err(|e| e.to_string())?;
                let texts: Vec<String> = ins.into_iter().map(|(i, _)| i.text).collect();
                est_tokens += cerag_models::adapters::estimate_tokens(&texts);
            } else {
                let before = cap.spent();
                let (key, _) = cerag_catalog::embed::embed_generation(
                    &repo,
                    &idx.store,
                    &r.generation,
                    &g,
                    model.as_ref(),
                    &caller(&target.name, "issue-index"),
                    &opts(),
                )
                .map_err(|e| format!("{id}: embedding: {e}"))?;
                cerag_catalog::embed::publish(
                    &idx.catalog,
                    &r.generation,
                    &key,
                    &model.info().key(),
                    &ref_name,
                )
                .map_err(|e| format!("{id}: {e}"))?;
                index_usd += cap.spent() - before;
            }
        }
        let lang = gold
            .first()
            .and_then(|g| g.rsplit('.').next())
            .map_or("unknown", |e| match e {
                "py" => "python",
                "rs" => "rust",
                "js" | "ts" => "javascript",
                _ => "other",
            })
            .to_string();
        if !targets.iter().any(|t| t.name == target.name) {
            targets.push(target.clone());
        }
        prepared.push((id.into(), target.name.clone(), ref_name, text.into(), gold, lang));
        eprintln!("indexed {id}");
    }
    if args.contains(&"--estimate") {
        println!(
            "{} issues; embedding every base commit, before the cache: ~{:.2}M tokens, at most ${:.4} with {model_id}; spent ${:.4} of ${:.2}",
            prepared.len(),
            est_tokens as f64 / 1e6,
            est_tokens as f64 * c.info.usd_per_mtok_in.unwrap_or(0.0) / 1e6,
            cap.spent(),
            cap.limit()
        );
        return Ok(());
    }
    drop(idx);
    // One engine per repository: `search` reads its engine's default repository. With a chat model the
    // gateway also approves generation (public data only, BP-56), under the same cap.
    let (g, chat) = if chat_needed {
        let (g, chat) = research_chat(args, cap.clone())?;
        (Arc::new(g), Some(chat))
    } else {
        (Arc::new(g), None)
    };
    let rr = reranker(rerank_id)?;
    let mut engines: Vec<(String, cerag_tools::Engine)> = Vec::new();
    for t in targets {
        let mut e = cerag_tools::Engine::new(
            open()?,
            cerag_tools::cursor::CursorKey::from_bytes([0; 32]),
            vec![t.clone()],
        );
        e.gateway = g.clone();
        e.embedders = vec![model.clone()];
        e.reasoner = chat.clone();
        engines.push((t.name, e));
    }
    let ctx = cerag_tools::CallContext::default();
    for p in &profiles {
        let (issue_route, models, research) = issue_profile(p)?;
        for (_, e) in engines.iter_mut() {
            research.apply(e);
            e.layers.issue_route = issue_route;
            e.layers.dense = models;
            e.layers.issue_models = models;
            e.reranker = models.then(|| rr.clone());
        }
        let mut rows = Vec::new();
        let mut lat = Vec::new();
        for (id, repo, ref_name, text, gold, lang) in &prepared {
            let engine = &engines.iter().find(|(n, _)| n == repo).ok_or("no engine")?.1;
            let spent = cap.spent();
            let mut attempts = 0;
            // A search that fails (the routes before RET-064 can turn a long issue into a pattern too
            // large to compile) scores as a miss, with its error kept.
            let (env, ms, error) = loop {
                let t = Instant::now();
                let r = cerag_tools::call(
                    engine,
                    cerag_tools::Profile::Full,
                    "search",
                    &json!({"query": text, "ref": ref_name, "limit": 20, "max_tokens": 20000}),
                    &ctx,
                );
                let ms = t.elapsed().as_secs_f64() * 1e3;
                let env = match r {
                    Ok(env) => env,
                    Err(e) => break (None, ms, Some(e.message)),
                };
                if !env.notes.iter().any(|n| n.contains("did not run")) || attempts == 3 {
                    break (Some(env), ms, None);
                }
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(2_000 << attempts));
            };
            lat.push(ms);
            let mut files: Vec<String> = Vec::new();
            for it in env.iter().flat_map(|e| &e.results) {
                let (path, _, _) = citation_span(&it.citation);
                if !files.iter().any(|f| f == path) {
                    files.push(path.to_string());
                }
            }
            let first = files.iter().position(|f| gold.contains(f));
            let at = |k: usize| {
                files.iter().take(k).filter(|f| gold.contains(*f)).count() as f64 / gold.len().max(1) as f64
            };
            rows.push(json!({
                "query": id, "class": lang, "language": lang,
                "route": env.as_ref().and_then(|e| e.route.as_ref()).map(|r| format!("{:?}", r.class).to_lowercase()),
                "paths": env.as_ref().and_then(|e| e.route.as_ref()).map(|r| r.paths.clone()).unwrap_or_default(),
                "error": error,
                "hit1": f64::from(first == Some(0)),
                "rr10": first.filter(|r| *r < 10).map_or(0.0, |r| 1.0 / (r as f64 + 1.0)),
                "recall5": at(5), "recall10": at(10),
                "latency_ms": ms, "usd": cap.spent() - spent, "retries": attempts,
                "degraded": env.iter().flat_map(|e| &e.notes).filter(|n| n.contains("did not run")).collect::<Vec<_>>(),
            }));
        }
        let n = rows.len().max(1) as f64;
        let mean = |k: &str| rows.iter().filter_map(|r| r[k].as_f64()).sum::<f64>() / n;
        let s = json!({
            "profile": p, "set": set.display().to_string(), "queries": rows.len(), "issue_route": issue_route,
            "embedding_model": models.then_some(model_id), "reranker": models.then_some(rerank_id),
            "chat_model": research.any().then(|| value(args, "--chat")).flatten(),
            "reasoning_rerank": research.reason, "decompose": research.decompose, "hypothetical": research.hypothetical,
            "hit1": mean("hit1"), "mrr10": mean("rr10"), "recall5": mean("recall5"), "recall10": mean("recall10"),
            "latency_ms": {"p50": pct(&lat, 0.5), "p95": pct(&lat, 0.95)},
            "usd_per_query": mean("usd"), "index_usd": index_usd,
        });
        write(
            &out,
            &format!("{p}.json"),
            &serde_json::to_string_pretty(&s).unwrap_or_default(),
        )?;
        write(
            &out,
            &format!("{p}.perquery.jsonl"),
            &rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )?;
        println!(
            "  {p}: hit@1 {:.3}  MRR@10 {:.3}  R@5 {:.3}  R@10 {:.3}  p95 {:.0} ms  ${:.5}/query",
            mean("hit1"),
            mean("rr10"),
            mean("recall5"),
            mean("recall10"),
            pct(&lat, 0.95),
            mean("usd")
        );
    }
    println!("spent ${:.4} of ${:.2}", cap.spent(), cap.limit());
    Ok(())
}

/// `cerag eval router` (TOOL-054, BP-56, offline): the learned query classifier against the rules,
/// cross-validated on the labelled router set; writes `router.json` with every query's classes.
fn learned_router(args: &[&str]) -> Result<(), String> {
    use cerag_tools::learned;
    let set = std::fs::read_to_string(need(args, "--set")?).map_err(|e| e.to_string())?;
    let out = PathBuf::from(need(args, "--out")?);
    let folds: usize = value(args, "--folds")
        .unwrap_or("5")
        .parse()
        .map_err(|_| "--folds takes a count")?;
    let threshold: f32 = value(args, "--threshold")
        .unwrap_or("0.6")
        .parse()
        .map_err(|_| "--threshold takes a probability")?;
    let examples = learned::parse_set(&set);
    let t = Instant::now();
    let r = learned::cross_validate(&examples, folds.max(2), threshold, &learned::Train::default());
    let ms = t.elapsed().as_secs_f64() * 1e3;
    let mut v = serde_json::to_value(&r).map_err(|e| e.to_string())?;
    v["threshold"] = json!(threshold);
    v["elapsed_ms"] = json!(ms);
    write(
        &out,
        "router.json",
        &serde_json::to_string_pretty(&v).unwrap_or_default(),
    )?;
    for (arm, c) in &r.correct {
        println!(
            "  {arm}: {c}/{} = {:.3}",
            r.queries,
            *c as f64 / r.queries.max(1) as f64
        );
    }
    println!("  {} queries the rules route with low confidence", r.unconfident);
    Ok(())
}

/// `cerag eval prune` (TOOL-065, offline): opens each query's gold file with the query as `goal`, with
/// pruning on, and measures what was kept: whether the gold function's line and the four lines after it
/// survive, and the share of lines and tokens left. No model is called.
fn prune(args: &[&str]) -> Result<(), String> {
    let repo_dir = std::fs::canonicalize(need(args, "--repo")?).map_err(|e| e.to_string())?;
    let queries = read_jsonl(Path::new(need(args, "--queries")?))?;
    let out = PathBuf::from(need(args, "--out")?);
    let target = cerag_tools::RepoTarget::local(&repo_dir).map_err(|e| e.to_string())?;
    let repo = cerag_git::Repo::open(&repo_dir).map_err(|e| e.to_string())?;
    let idx = open()?;
    cerag_catalog::ingest(
        &repo,
        &idx.store,
        &idx.catalog,
        &cerag_catalog::IngestOptions {
            repo_name: target.name.clone(),
            rev: "HEAD".into(),
            ref_name: "HEAD".into(),
            config_hash: "cli-defaults".into(),
            isolation: parse_isolation(),
        },
    )
    .map_err(|e| e.to_string())?;
    let mut engine = cerag_tools::Engine::new(
        idx,
        cerag_tools::cursor::CursorKey::from_bytes([0; 32]),
        vec![target],
    );
    engine.layers.pruning = true;
    let ctx = cerag_tools::CallContext::default();
    let mut rows = Vec::new();
    for q in &queries {
        let (Some(id), Some(text), Some(gold), Some(line)) = (
            q["_id"].as_str(),
            q["text"].as_str(),
            q["path"].as_str(),
            q["line"].as_u64(),
        ) else {
            continue;
        };
        let call = |goal: Option<&str>| {
            let mut a = json!({"target": gold, "max_tokens": 20000});
            if let Some(g) = goal {
                a["goal"] = json!(g);
            }
            cerag_tools::call(&engine, cerag_tools::Profile::Full, "open", &a, &ctx)
        };
        let (Ok(full), Ok(pruned)) = (call(None), call(Some(text))) else {
            continue;
        };
        // (last line shown, lines in the file, elided regions, tokens)
        let lines_of = |e: &cerag_tools::Envelope| -> (u64, u64, Vec<(u64, u64)>, u64) {
            match e.results.first().map(|i| &i.data) {
                Some(cerag_tools::envelope::Data::Snippet {
                    end_line,
                    elided,
                    total_lines,
                    ..
                }) => {
                    let gaps: Vec<(u64, u64)> = elided
                        .iter()
                        .map(|x| (u64::from(x.start_line), u64::from(x.end_line)))
                        .collect();
                    (u64::from(*end_line), u64::from(*total_lines), gaps, e.tokens)
                }
                _ => (0, 0, Vec::new(), e.tokens),
            }
        };
        let (shown, total, _, ftok) = lines_of(&full);
        let (_, _, gaps, ptok) = lines_of(&pruned);
        // A full read the token cap paged cannot give the full read's tokens.
        let whole = shown >= total;
        let fe = total;
        let removed: u64 = gaps.iter().map(|(a, b)| b - a + 1).sum();
        let kept = |l: u64| !gaps.iter().any(|(a, b)| *a <= l && l <= *b);
        let gold_kept = kept(line);
        let body_kept = (line..line + 5).filter(|l| *l <= fe).all(kept);
        rows.push(json!({
            "query": id, "class": if total as usize >= cerag_tools::prune::MIN_LINES { "long" } else { "short" },
            "lines": total, "lines_kept": total - removed, "whole": whole,
            "tokens_full": whole.then_some(ftok), "tokens_pruned": whole.then_some(ptok),
            "gold_kept": f64::from(gold_kept), "body_kept": f64::from(body_kept),
        }));
    }
    let long: Vec<&Value> = rows.iter().filter(|r| r["class"] == "long").collect();
    let n = long.len().max(1) as f64;
    let mean = |k: &str| long.iter().filter_map(|r| r[k].as_f64()).sum::<f64>() / n;
    let lines: f64 = long.iter().filter_map(|r| r["lines"].as_f64()).sum();
    let kept: f64 = long.iter().filter_map(|r| r["lines_kept"].as_f64()).sum();
    let tf: f64 = long.iter().filter_map(|r| r["tokens_full"].as_f64()).sum();
    let tp: f64 = long.iter().filter_map(|r| r["tokens_pruned"].as_f64()).sum();
    let whole = long.iter().filter(|r| r["whole"] == true).count();
    let s = json!({
        "queries": rows.len(), "pruned_reads": long.len(),
        "gold_line_kept": mean("gold_kept"), "gold_body_kept": mean("body_kept"),
        "lines_kept_share": kept / lines.max(1.0), "tokens_kept_share": tp / tf.max(1.0),
        "tokens_measured_on": whole,
    });
    write(
        &out,
        "prune.json",
        &serde_json::to_string_pretty(&s).unwrap_or_default(),
    )?;
    write(
        &out,
        "prune.perquery.jsonl",
        &rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )?;
    println!("{}", serde_json::to_string_pretty(&s).unwrap_or_default());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_metrics() {
        let rel: BTreeSet<String> = ["b".to_string()].into();
        let ranked: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let (ndcg, rr, r10, r100) = metrics(&ranked, &rel);
        assert!((ndcg - 1.0 / 3f64.log2()).abs() < 1e-9);
        assert_eq!((rr, r10, r100), (0.5, 1.0, 1.0));
        assert_eq!(metrics(&["z".to_string()], &rel), (0.0, 0.0, 0.0, 0.0));
        let b4 = profile("B4").unwrap();
        assert_eq!(
            (b4.dense, b4.rerank, b4.graph, b4.descriptions),
            (true, true, false, false)
        );
        let b2ds = profile("B2DS").unwrap();
        assert_eq!(
            (b2ds.dense, b2ds.descriptions, b2ds.summaries),
            (false, true, true)
        );
        assert!(profile("B2X").is_err() && profile("B").is_err());
        assert_eq!(citation_span("src/a.rs:10-20@abc1234"), ("src/a.rs", 10, 20));
        assert_eq!(citation_span("src/a.rs:7@abc1234"), ("src/a.rs", 7, 7));
        assert_eq!(citation_span("src/a.rs@abc1234"), ("src/a.rs", 0, u64::MAX));
        assert_eq!(citation_span("C:/x/a.rs@abc"), ("C:/x/a.rs", 0, u64::MAX));
        assert!(profile("B9").is_err());
    }
}
