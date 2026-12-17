//! `cerag derived generate|check|show` (BP-53: ING-093, ING-094, INC-096, SEC-088): evidence-linked
//! descriptions and summaries of an indexed repository, generated bottom-up by a capped model through
//! the gateway, stored as derived artefacts under `$CERAG_HOME/derived`, and checked against the
//! current code. Only the control plane (this command) writes them.
//!
//! Generation sends masked code (secrets replaced; sensitive, generated, vendored, binary and lock
//! files never sent) to the approved provider. Use it on repositories whose owner allows inference
//! (`external_processing = inference-allowed`); the BP-53 approval covers the public evaluation
//! corpus only.

use crate::eval_cmd::{cap, need, value};
use crate::index_cmd::{fail, index_dir, open, parse_isolation};
use cerag_derived::corpus::{self, Chunk};
use cerag_derived::generate::{BATCH, Chat, Generator, Stats};
use cerag_derived::{Artefact, Layer, Level, Store};
use cerag_models::adapters::openai::OpenAi;
use cerag_models::gateway::{Caller, Gateway, SpendCap};
use cerag_models::{ChatRequest, Message};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: cerag derived generate --repo DIR --model ID --ledger FILE [--cap USD] [--workers N] [--only PREFIX]
                              [--report FILE] [--estimate] [--offline]
       cerag derived check --repo DIR
       cerag derived show --repo DIR (--path PATH | --module DIR | --repository)";

/// Parallel model calls; each worker takes whole top-level directories.
const WORKERS: usize = 8;

/// `cerag derived …`.
pub fn derived(args: &[&str]) -> ExitCode {
    let r = match args {
        ["generate", rest @ ..] => generate(rest),
        ["check", rest @ ..] => check(rest),
        ["show", rest @ ..] => show(rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}

/// The derived-artefact home: `$CERAG_HOME`, beside the index.
pub(crate) fn home() -> PathBuf {
    index_dir()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

struct Indexed {
    name: String,
    corpus: corpus::Corpus,
    commit: String,
}

fn indexed(args: &[&str]) -> Result<Indexed, String> {
    let dir = std::fs::canonicalize(need(args, "--repo")?).map_err(|e| e.to_string())?;
    let target = cerag_tools::RepoTarget::local(&dir).map_err(|e| e.to_string())?;
    let repo = cerag_git::Repo::open(&dir).map_err(|e| e.to_string())?;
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
    let corpus = corpus::collect(&repo, &idx.store, &r.generation)?;
    Ok(Indexed {
        name: target.name,
        commit: r.generation.commit.clone(),
        corpus,
    })
}

/// A chat model through the capped gateway.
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
            max_tokens: 1200,
        };
        let mut last = String::new();
        for attempt in 0..3 {
            match self.gateway.complete(&self.model, &self.caller, &req) {
                Ok(r) => return Ok(r.text),
                Err(e) => {
                    last = e.to_string();
                    if last.contains("spend cap") || last.contains("efus") {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_secs(2 << attempt));
                }
            }
        }
        Err(last)
    }
}

/// `--offline`: rebuild the layer from stored artefacts only. Anything not already stored is counted as
/// failed; no model is called.
struct Offline;

impl Chat for Offline {
    fn complete(&mut self, _: &str, _: &str) -> Result<String, String> {
        Err("offline: not in the store".into())
    }
}

fn chat(model: &str, cap: Arc<SpendCap>, repo: &str) -> Result<GatewayChat, String> {
    let (gateway, model) = crate::verify_judges::openrouter_chat(
        model,
        cap,
        "project owner, BP-53 (descriptions and summaries of the public evaluation corpus only, $1 cap)",
        "2026-12-17",
    )?;
    Ok(GatewayChat {
        gateway,
        model: model.without_reasoning(),
        caller: Caller {
            tenant: "local".into(),
            repo: repo.into(),
            task_class: Some("derived-knowledge".into()),
            task_id: None,
        },
    })
}

/// Chunks split by top-level directory into `n` shards, so that every file and directory is
/// summarised within one shard.
fn shards(chunks: &[Chunk], n: usize) -> Vec<Vec<Chunk>> {
    let mut out = vec![Vec::new(); n.max(1)];
    for c in chunks {
        let top = c.evidence.citations[0].path.split('/').next().unwrap_or_default();
        let i = top
            .bytes()
            .fold(7usize, |h, b| h.wrapping_mul(31).wrapping_add(usize::from(b)))
            % out.len();
        out[i].push(c.clone());
    }
    out
}

fn add(total: &mut Stats, s: &Stats) {
    total.calls += s.calls;
    total.generated += s.generated;
    total.reused += s.reused;
    total.failed += s.failed;
    for (k, v) in &s.errors {
        *total.errors.entry(k.clone()).or_default() += v;
    }
    for (k, v) in &s.refused {
        *total.refused.entry(k.clone()).or_default() += v;
    }
}

/// Model calls and tokens a full pass would need, for the chunks not already in the store.
fn estimate(ix: &Indexed, store: &Store, model: &str, cap: &SpendCap) -> Result<(), String> {
    let (pin, pout) =
        crate::verify_judges::price(model).ok_or_else(|| format!("{model}: no recorded price"))?;
    let pending: Vec<&Chunk> = ix
        .corpus
        .chunks
        .iter()
        .filter(|c| {
            let k = cerag_derived::key(
                cerag_derived::Kind::Description,
                Level::Chunk,
                &c.id,
                model,
                std::slice::from_ref(&c.evidence),
            );
            store.get(&k).is_none()
        })
        .collect();
    let texts: Vec<String> = pending.iter().map(|c| c.evidence.text.clone()).collect();
    let files = pending
        .iter()
        .map(|c| c.evidence.citations[0].path.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let dirs = files
        .iter()
        .map(|p| p.rsplit_once('/').map_or(".", |(d, _)| d))
        .collect::<std::collections::BTreeSet<_>>();
    let describe_calls = pending.len().div_ceil(BATCH);
    // Prompts: code plus ~150 tokens of instructions per call; replies ~40 tokens per chunk. Summaries:
    // ~40 tokens of description per chunk in, ~120 tokens out per file and directory.
    let tin = cerag_models::adapters::estimate_tokens(&texts)
        + 150 * (describe_calls + files.len() + dirs.len() + 1) as u64
        + 40 * pending.len() as u64 * 2;
    let tout = 40 * pending.len() as u64 + 120 * (files.len() + dirs.len() + 1) as u64;
    let usd = (tin as f64 * pin + tout as f64 * pout) / 1e6;
    println!(
        "{}: {} of {} chunks to describe in {describe_calls} calls, {} files, {} directories; ~{:.2}M tokens in, ~{:.2}M out: about ${usd:.3} with {model}; spent ${:.4} of ${:.2}",
        ix.name,
        pending.len(),
        ix.corpus.chunks.len(),
        files.len(),
        dirs.len(),
        tin as f64 / 1e6,
        tout as f64 / 1e6,
        cap.spent(),
        cap.limit()
    );
    Ok(())
}

fn generate(args: &[&str]) -> Result<(), String> {
    let model = need(args, "--model")?;
    let cap = cap(args)?;
    let mut ix = indexed(args)?;
    // `--only PREFIX`: a pilot over one directory. Its layer holds that directory only.
    if let Some(prefix) = value(args, "--only") {
        ix.corpus
            .chunks
            .retain(|c| c.evidence.citations[0].path.starts_with(prefix));
    }
    let store = Store::open(&home(), &ix.name).map_err(|e| e.to_string())?;
    if args.contains(&"--estimate") {
        return estimate(&ix, &store, model, &cap);
    }
    let workers: usize = value(args, "--workers")
        .map_or(Ok(WORKERS), str::parse)
        .map_err(|_| "--workers takes a number")?;
    let before = cap.spent();
    let parts = shards(&ix.corpus.chunks, workers);
    type Shard = (Layer, Stats, BTreeMap<String, Artefact>, Option<String>);
    let results: Vec<Result<Shard, String>> = std::thread::scope(|s| {
        let handles: Vec<_> = parts
            .iter()
            .map(|part| {
                let (cap, store, ix) = (cap.clone(), &store, &ix);
                s.spawn(move || {
                    let mut online;
                    let mut offline = Offline;
                    let chat: &mut dyn Chat = if args.contains(&"--offline") {
                        &mut offline
                    } else {
                        online = self::chat(model, cap, &ix.name)?;
                        &mut online
                    };
                    let mut g = Generator::new(chat, store, &ix.name, &ix.commit, model);
                    let run = (|| {
                        let d = g.describe(part)?;
                        let f = g.files(part, &d)?;
                        g.modules(part, &f)
                    })();
                    // Whatever was written before a stop (the cap, an I/O error) stays in the layer.
                    let (modules, error) = match run {
                        Ok(m) => (m, None),
                        Err(e) => (BTreeMap::new(), Some(e)),
                    };
                    Ok((g.layer.clone(), g.stats.clone(), modules, error))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err("a worker panicked".into())))
            .collect()
    });
    let mut layer = Layer {
        repository: ix.name.clone(),
        commit: ix.commit.clone(),
        model: model.into(),
        entries: BTreeMap::new(),
    };
    let mut total = Stats::default();
    let mut modules = BTreeMap::new();
    let mut errors = Vec::new();
    for r in &results {
        match r {
            Ok((l, s, m, e)) => {
                layer.entries.extend(l.entries.clone());
                add(&mut total, s);
                modules.extend(m.clone());
                errors.extend(e.clone());
            }
            Err(e) => errors.push(e.clone()),
        }
    }
    let mut repo_level = None;
    if errors.is_empty() {
        let mut online;
        let mut offline = Offline;
        let chat: &mut dyn Chat = if args.contains(&"--offline") {
            &mut offline
        } else {
            online = self::chat(model, cap.clone(), &ix.name)?;
            &mut online
        };
        let mut g = Generator::new(chat, &store, &ix.name, &ix.commit, model);
        repo_level = g.repository(&modules)?;
        layer.entries.extend(g.layer.entries.clone());
        add(&mut total, &g.stats);
    }
    store.save_layer(&layer).map_err(|e| e.to_string())?;
    let loaded = store.load(&ix.corpus.blobs);
    println!(
        "{}: {} calls, {} generated, {} reused, {} refused, {} failed; {} valid artefacts ({} stale, {} broken); repository summary: {}; ${:.4} this run, ${:.4} of ${:.2} in all",
        ix.name,
        total.calls,
        total.generated,
        total.reused,
        total.refused.values().sum::<usize>(),
        total.failed,
        loaded.artefacts.len(),
        loaded.stale.len(),
        loaded.broken.len(),
        if repo_level.is_some() { "yes" } else { "no" },
        cap.spent() - before,
        cap.spent(),
        cap.limit()
    );
    for (why, n) in &total.refused {
        println!("  refused {n}: {why}");
    }
    for (why, n) in &total.errors {
        println!("  failed {n} calls: {why}");
    }
    if let Some(out) = value(args, "--report") {
        let report = serde_json::json!({
            "repository": ix.name, "commit": ix.commit, "model": model,
            "chunks": ix.corpus.chunks.len(), "stats": total,
            "valid": loaded.artefacts.len(), "stale": loaded.stale.len(), "broken": loaded.broken.len(),
            "levels": count_levels(&loaded.artefacts),
            "usd": cap.spent() - before,
        });
        std::fs::write(out, serde_json::to_string_pretty(&report).unwrap_or_default())
            .map_err(|e| format!("{out}: {e}"))?;
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("stopped: {}", errors.join("; ")))
    }
}

fn count_levels(artefacts: &[Artefact]) -> BTreeMap<&'static str, usize> {
    let mut n = BTreeMap::new();
    for a in artefacts {
        *n.entry(a.level.name()).or_default() += 1;
    }
    n
}

fn check(args: &[&str]) -> Result<(), String> {
    let ix = indexed(args)?;
    let store = Store::open(&home(), &ix.name).map_err(|e| e.to_string())?;
    let loaded = store.load(&ix.corpus.blobs);
    println!(
        "{}: {} valid ({:?}), {} stale (cited code changed), {} broken",
        ix.name,
        loaded.artefacts.len(),
        count_levels(&loaded.artefacts),
        loaded.stale.len(),
        loaded.broken.len()
    );
    for s in loaded.stale.iter().take(20) {
        println!("  stale {s}");
    }
    Ok(())
}

fn show(args: &[&str]) -> Result<(), String> {
    let ix = indexed(args)?;
    let store = Store::open(&home(), &ix.name).map_err(|e| e.to_string())?;
    let loaded = store.load(&ix.corpus.blobs);
    let (level, subject) = if let Some(p) = value(args, "--path") {
        (Level::File, p.to_string())
    } else if let Some(d) = value(args, "--module") {
        (Level::Module, d.to_string())
    } else if args.contains(&"--repository") {
        (Level::Repository, ix.name.clone())
    } else {
        return Err(USAGE.into());
    };
    let a = loaded
        .artefacts
        .iter()
        .find(|a| a.level == level && a.subject == subject)
        .ok_or_else(|| format!("no valid {} summary of {subject}", level.name()))?;
    // Generated text is shown with its citations, its trust and its provenance, never alone.
    println!(
        "{} summary of {subject} (generated by {}, trust {:?}, key {}):\n{}",
        level.name(),
        a.model,
        a.trust,
        a.key,
        a.render()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_core::trust::TrustClass;
    use cerag_derived::{Citation, Evidence};

    #[test]
    fn shards_keep_top_level_directories_together() {
        let c = |path: &str| Chunk {
            id: path.into(),
            evidence: Evidence {
                citations: vec![Citation {
                    path: path.into(),
                    blob: "b".into(),
                    start_line: 1,
                    end_line: 2,
                }],
                text: String::new(),
                trust: TrustClass::UnreviewedRepo,
                code: true,
            },
        };
        let chunks: Vec<Chunk> = ["a/x.rs", "a/y/z.rs", "b/x.rs", "c.rs", "a/q.rs"].map(c).to_vec();
        let parts = shards(&chunks, 3);
        assert_eq!(parts.iter().map(Vec::len).sum::<usize>(), 5);
        let a = parts.iter().find(|p| p.iter().any(|c| c.id == "a/x.rs")).unwrap();
        assert_eq!(a.iter().filter(|c| c.id.starts_with("a/")).count(), 3);
    }
}
