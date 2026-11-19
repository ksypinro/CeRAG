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
                         [--profiles B2,B3,B4,B5] [--cap USD] [--estimate]";

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

fn need<'a>(args: &'a [&'a str], name: &str) -> Result<&'a str, String> {
    value(args, name).ok_or_else(|| format!("{name} is required\n{USAGE}"))
}

/// `cerag eval …`.
pub fn eval(args: &[&str]) -> ExitCode {
    let r = match args {
        ["bakeoff", rest @ ..] => bakeoff(rest),
        ["ablate", rest @ ..] => ablate(rest),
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

fn cap(args: &[&str]) -> Result<Arc<SpendCap>, String> {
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
fn gateway(cap: Arc<SpendCap>) -> Gateway {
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

fn embedder(id: &str) -> Result<(openrouter::Candidate, Arc<dyn EmbeddingProvider>), String> {
    let c = candidate(id)?;
    let e = openrouter::endpoint(&base()).map_err(|e| e.to_string())?;
    let m: Arc<dyn EmbeddingProvider> = Arc::new(openrouter::embedding(e, c.info.clone()));
    Ok((c, m))
}

fn reranker(id: &str) -> Result<Arc<dyn Reranker>, String> {
    let c = candidate(id)?;
    let e = openrouter::endpoint(&base()).map_err(|e| e.to_string())?;
    Ok(Arc::new(openrouter::Rerank::new(e, c.info)))
}

fn caller(repo: &str, task: &str) -> Caller {
    Caller {
        tenant: "local".into(),
        repo: repo.into(),
        task_class: Some(task.into()),
        task_id: None,
    }
}

fn opts() -> Options {
    Options {
        batch_inputs: 96,
        batch_tokens: 24_000,
        retries: 6,
        ..Options::default()
    }
}

fn read_jsonl(p: &Path) -> Result<Vec<Value>, String> {
    std::fs::read_to_string(p)
        .map_err(|e| format!("{}: {e}", p.display()))?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| format!("{}: {e}", p.display())))
        .collect()
}

fn write(out: &Path, name: &str, text: &str) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    std::fs::write(out.join(name), text).map_err(|e| format!("{}: {e}", out.join(name).display()))
}

fn safe(id: &str) -> String {
    id.replace(['/', ':'], "_")
}

fn pct(v: &[f64], p: f64) -> f64 {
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

/// One retrieval profile (requirement.md Section 16 profiles, retrieval-only).
fn profile(name: &str) -> Result<(bool, bool, bool), String> {
    // (dense, rerank, graph expansion)
    match name {
        "B2" => Ok((false, false, false)),
        "B3" => Ok((true, false, false)),
        "B4" => Ok((true, true, false)),
        "B5" => Ok((true, true, true)),
        _ => Err(format!("unknown profile {name}: B2, B3, B4 or B5")),
    }
}

/// `cerag eval ablate`: indexes and embeds the repository, then runs every query through `search`
/// under each profile and scores the files returned against the query's gold file and line.
fn ablate(args: &[&str]) -> Result<(), String> {
    let repo_dir = std::fs::canonicalize(need(args, "--repo")?).map_err(|e| e.to_string())?;
    let queries = read_jsonl(Path::new(need(args, "--queries")?))?;
    let out = PathBuf::from(need(args, "--out")?);
    let model_id = need(args, "--model")?;
    let rerank_id = need(args, "--reranker")?;
    let profiles: Vec<&str> = value(args, "--profiles")
        .unwrap_or("B2,B3,B4,B5")
        .split(',')
        .collect();
    for p in &profiles {
        profile(p)?;
    }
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
    let (c, model) = embedder(model_id)?;
    let g = gateway(cap.clone());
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
    let index_usd = cap.spent() - before;
    println!(
        "{}: {} chunks embedded ({} cached, {} new, {} truncated) for ${index_usd:.4} -> {}",
        target.name,
        report.cached + report.embedded,
        report.cached,
        report.embedded,
        report.truncated,
        published.id
    );
    let mut engine = cerag_tools::Engine::new(
        idx,
        cerag_tools::cursor::CursorKey::from_bytes([0; 32]),
        vec![target],
    );
    engine.gateway = Arc::new(g);
    engine.embedders = vec![model];
    let rr = reranker(rerank_id)?;
    let ctx = cerag_tools::CallContext::default();
    for p in &profiles {
        let (dense, rerank, graph) = profile(p)?;
        engine.layers.dense = dense;
        engine.layers.graph_expansion = graph;
        engine.reranker = rerank.then(|| rr.clone());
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
                let (path, range) = it.citation.split_once(':').unwrap_or((&it.citation, ""));
                if !files.iter().any(|f| f == path) {
                    files.push(path.to_string());
                }
                let range = range.split('@').next().unwrap_or("");
                let (a, b) = range.split_once('-').unwrap_or((range, range));
                let (a, b) = (
                    a.parse::<u64>().unwrap_or(0),
                    b.parse::<u64>().unwrap_or(u64::MAX),
                );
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
        assert_eq!(profile("B4").unwrap(), (true, true, false));
        assert!(profile("B9").is_err());
    }
}
