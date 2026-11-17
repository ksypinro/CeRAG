//! `cerag models bundle|verify` and `cerag debug embed-cache` (BP-29): air-gapped weight bundles, and
//! the embedding cache's hit rate over a repository's recent commits.

use crate::index_cmd::{fail, open};
use cerag_models::bundle::Bundle;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str =
    "usage: cerag models bundle DIR --model ID --licence SPDX --dimensions N [--non-commercial]
       cerag models verify DIR
       cerag debug embed-cache [--repo DIR] [--commits N]";

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

/// `cerag models …`.
pub fn models(args: &[&str]) -> ExitCode {
    let r = match args {
        ["bundle", dir, rest @ ..] => (|| {
            let model = value(rest, "--model").ok_or("--model is required")?;
            let licence = value(rest, "--licence").ok_or("--licence is required")?;
            let dims: u32 = value(rest, "--dimensions")
                .ok_or("--dimensions is required")?
                .parse()
                .map_err(|_| "--dimensions takes a number")?;
            let commercial = !rest.contains(&"--non-commercial");
            let b = Bundle::create(Path::new(dir), model, licence, commercial, dims)?;
            println!(
                "{}: {} files, version {}{}",
                b.model,
                b.files.len(),
                b.version(),
                if b.may_be_default() {
                    ""
                } else {
                    " (non-commercial: never a default)"
                }
            );
            Ok::<(), String>(())
        })(),
        ["verify", dir] => Bundle::verify(Path::new(dir)).map(|b| {
            println!(
                "{} version {}: {} files verified",
                b.model,
                b.version(),
                b.files.len()
            );
        }),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// Indexes each of a repository's last commits in turn, oldest first, into the current index under a
/// scratch name, embeds each generation with the built-in embedder (no network), and reports how much
/// of each came from the cache.
pub fn embed_cache(args: &[&str]) -> ExitCode {
    let go = || -> Result<(), String> {
        let repo_dir = PathBuf::from(value(args, "--repo").unwrap_or("."));
        let n: usize = value(args, "--commits")
            .unwrap_or("10")
            .parse()
            .map_err(|_| "--commits takes a number")?;
        let repo = cerag_git::Repo::open(&repo_dir).map_err(|e| e.to_string())?;
        let mut commits = repo.ancestors("HEAD", n).map_err(|e| e.to_string())?;
        commits.reverse();
        let idx = open()?;
        let name = format!(
            "embed-cache:{}",
            std::fs::canonicalize(&repo_dir)
                .map_err(|e| e.to_string())?
                .display()
        );
        let model = cerag_models::adapters::local::HashEmbedder::new(256);
        let gateway = cerag_models::gateway::Gateway::new(
            cerag_models::gateway::Register::default(),
            std::sync::Arc::new(cerag_models::gateway::MemoryKeys::default()),
            std::sync::Arc::new(|_: &cerag_models::gateway::Caller| {
                cerag_core::config::ExternalProcessing::None
            }),
        );
        let caller = cerag_models::gateway::Caller {
            tenant: "local".into(),
            repo: name.clone(),
            ..Default::default()
        };
        println!(
            "{:<12} {:>8} {:>8} {:>8} {:>9}",
            "COMMIT", "CHUNKS", "CACHED", "NEW", "HIT RATE"
        );
        let mut rates = Vec::new();
        for (i, c) in commits.iter().enumerate() {
            let r = cerag_catalog::ingest(
                &repo,
                &idx.store,
                &idx.catalog,
                &cerag_catalog::IngestOptions {
                    repo_name: name.clone(),
                    rev: c.clone(),
                    ref_name: "HEAD".into(),
                    config_hash: "embed-cache".into(),
                    isolation: crate::index_cmd::parse_isolation(),
                },
            )
            .map_err(|e| e.to_string())?;
            let (_, rep) = cerag_catalog::embed::embed_generation(
                &repo,
                &idx.store,
                &r.generation,
                &gateway,
                &model,
                &caller,
                &Default::default(),
            )
            .map_err(|e| e.to_string())?;
            println!(
                "{:<12} {:>8} {:>8} {:>8} {:>8.1}%",
                &c[..12],
                rep.cached + rep.embedded,
                rep.cached,
                rep.embedded,
                rep.hit_rate() * 100.0
            );
            if i > 0 {
                rates.push(rep.hit_rate());
            }
        }
        if !rates.is_empty() {
            rates.sort_by(f64::total_cmp);
            println!(
                "incremental commits: {}, median hit rate {:.1}%, lowest {:.1}%",
                rates.len(),
                rates[rates.len() / 2] * 100.0,
                rates[0] * 100.0
            );
        }
        Ok(())
    };
    match go() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}
