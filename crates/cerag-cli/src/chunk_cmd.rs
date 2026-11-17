//! `cerag debug chunks|chunk-stats|header-ablation` (BP-28): a file's chunks with their headers, chunk
//! sizes across an index, and the `header` field's effect on ranked search.

use crate::index_cmd::{fail, open};
use cerag_catalog::{FileRecord, Index};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cerag debug chunks FILE [--repo DIR]
       cerag debug chunk-stats [--repo DIR]
       cerag debug header-ablation [--repo DIR] [--commits N] [--max-files N]";

struct Args {
    repo: PathBuf,
    commits: usize,
    max_files: usize,
    names: Vec<String>,
}

fn args(argv: &[&str]) -> Result<Args, String> {
    let mut a = Args {
        repo: PathBuf::from("."),
        commits: 400,
        max_files: 20,
        names: Vec::new(),
    };
    let mut it = argv.iter();
    while let Some(x) = it.next() {
        let mut v = || {
            it.next()
                .map(|s| s.to_string())
                .ok_or(format!("{x} needs a value"))
        };
        match *x {
            "--repo" => a.repo = PathBuf::from(v()?),
            "--commits" => a.commits = v()?.parse().map_err(|_| "--commits takes a number")?,
            "--max-files" => a.max_files = v()?.parse().map_err(|_| "--max-files takes a number")?,
            s if s.starts_with("--") => return Err(format!("unknown option `{s}`\n{USAGE}")),
            s => a.names.push(s.to_string()),
        }
    }
    Ok(a)
}

/// The index and `HEAD` generation of a local repository.
fn head(a: &Args) -> Result<(Index, String, String), String> {
    let root = std::fs::canonicalize(&a.repo).map_err(|e| format!("{}: {e}", a.repo.display()))?;
    let name = format!("local:{}", root.display());
    let idx = open()?;
    let state = idx
        .catalog
        .resolve(&name, "HEAD")
        .map_err(|e| e.to_string())?
        .ok_or(format!("nothing indexed for {name}; run `cerag index` first"))?;
    let g = idx
        .catalog
        .generation(&state.generation)
        .map_err(|e| e.to_string())?
        .ok_or("the HEAD generation is missing")?;
    Ok((idx, g.id, g.commit))
}

fn chunk_set(idx: &Index, rec: &FileRecord) -> Option<cerag_chunk::ChunkSet> {
    use cerag_cas::SegmentStore;
    let (_, k) = rec
        .segments
        .iter()
        .find(|(n, _)| n == cerag_catalog::ingest::CHUNKS_SEGMENT)?;
    idx.store.get(k).ok().flatten()
}

/// Entry point.
pub fn debug(op: &str, argv: &[&str]) -> ExitCode {
    let r = args(argv).and_then(|a| match op {
        "chunks" => show(&a),
        "chunk-stats" => stats(&a),
        "header-ablation" => ablation(&a),
        _ => Err(USAGE.to_string()),
    });
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

fn show(a: &Args) -> Result<(), String> {
    let [path] = a.names.as_slice() else {
        return Err(USAGE.to_string());
    };
    let (idx, generation, _) = head(a)?;
    let rec = idx
        .file(&generation, path)
        .map_err(|e| e.to_string())?
        .ok_or(format!("{path} is not in the index"))?;
    let set = chunk_set(&idx, &rec).ok_or(format!("{path} has no chunks (path-only or outline-only)"))?;
    for c in &set.chunks {
        println!(
            "--- {} lines {}-{} ({} tokens, {:?})",
            c.id, c.start_line, c.end_line, c.tokens, c.kind
        );
        print!("{}", cerag_chunk::Header::of(path, &set, c).render());
    }
    Ok(())
}

fn pct(v: &mut [u32], q: f64) -> u32 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[((v.len() as f64 * q).ceil() as usize)
        .saturating_sub(1)
        .min(v.len() - 1)]
}

fn stats(a: &Args) -> Result<(), String> {
    let (idx, generation, _) = head(a)?;
    let sizes = cerag_chunk::Sizes::default();
    let mut by_lang: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut windows: BTreeMap<String, usize> = BTreeMap::new();
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for (_, rec) in idx.files(&generation).map_err(|e| e.to_string())? {
        let Some(set) = chunk_set(&idx, &rec) else {
            continue;
        };
        let lang = set.language.clone().unwrap_or_else(|| "(text)".into());
        for c in &set.chunks {
            by_lang.entry(lang.clone()).or_default().push(c.tokens);
            if c.kind == cerag_facts::ChunkKind::Window {
                *windows.entry(lang.clone()).or_default() += 1;
            }
            *kinds.entry(format!("{:?}", c.kind)).or_default() += 1;
        }
    }
    println!(
        "{:<14} {:>8} {:>6} {:>6} {:>6} {:>10} {:>10} {:>8}",
        "LANGUAGE", "CHUNKS", "P50", "P95", "MAX", "OVER MAX", "UNDER MIN", "WINDOWS"
    );
    for (lang, mut v) in by_lang {
        let over = v.iter().filter(|t| **t as usize > sizes.max).count();
        let under = v.iter().filter(|t| (**t as usize) < sizes.min).count();
        let w = windows.get(&lang).copied().unwrap_or(0);
        println!(
            "{lang:<14} {:>8} {:>6} {:>6} {:>6} {over:>10} {under:>10} {w:>8}",
            v.len(),
            pct(&mut v, 0.5),
            pct(&mut v, 0.95),
            v.last().copied().unwrap_or(0)
        );
    }
    println!("kinds: {kinds:?}");
    Ok(())
}

/// Ranked search with and without the header field, on queries from the repository's history: each
/// commit's subject is a query, and the indexed files it changed are the relevant set. Recall at 10 and
/// 20 and the mean reciprocal rank of the first relevant file, per header weight.
fn ablation(a: &Args) -> Result<(), String> {
    use cerag_lexical::search::{Filters, Limits, WEIGHTS, ranked_weighted};
    let (idx, generation, commit) = head(a)?;
    let shards = idx.shards(&generation).map_err(|e| e.to_string())?;
    let indexed: BTreeSet<&str> = shards
        .iter()
        .flat_map(|s| s.docs.iter().map(|d| d.path.as_str()))
        .collect();
    let repo = cerag_git::Repo::open(&a.repo).map_err(|e| e.to_string())?;
    let commits = repo
        .changes(&commit, None, a.commits)
        .map_err(|e| e.to_string())?;
    let mut queries: Vec<(String, BTreeSet<String>)> = Vec::new();
    for c in commits.iter().filter(|c| c.parents.len() <= 1) {
        let gold: BTreeSet<String> = c
            .files
            .iter()
            .filter(|f| f.status != 'D' && indexed.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        // A phase prefix (`BP-12:`) and pull-request numbers carry no words to search for.
        let subject: String = c
            .subject
            .split_once(": ")
            .map_or(c.subject.as_str(), |(_, s)| s)
            .split(" (#")
            .next()
            .unwrap_or("")
            .to_string();
        if !(1..=a.max_files).contains(&gold.len()) || subject.split_whitespace().count() < 2 {
            continue;
        }
        queries.push((subject, gold));
    }
    if queries.is_empty() {
        return Err("no commits with 1 to --max-files indexed files and a subject to search".into());
    }
    let limits = Limits {
        max_results: 100,
        ..Default::default()
    };
    println!(
        "queries: {} (commit subjects; relevant: the indexed files each changed)",
        queries.len()
    );
    println!(
        "{:<14} {:>10} {:>10} {:>8}",
        "HEADER WEIGHT", "RECALL@10", "RECALL@20", "MRR"
    );
    for w in [0.0, 0.5, 1.0, 2.0] {
        let mut weights = WEIGHTS;
        weights[cerag_lexical::index::F_HEADER] = w;
        let (mut r10, mut r20, mut rr) = (0.0, 0.0, 0.0);
        for (q, gold) in &queries {
            let res = ranked_weighted(&shards, q, &Filters::default(), &limits, &weights);
            let mut seen = Vec::<String>::new();
            for h in res.hits {
                if !seen.contains(&h.path) {
                    seen.push(h.path);
                }
            }
            let at = |k: usize| {
                seen.iter().take(k).filter(|p| gold.contains(*p)).count() as f64 / gold.len() as f64
            };
            r10 += at(10);
            r20 += at(20);
            rr += seen
                .iter()
                .position(|p| gold.contains(p))
                .map_or(0.0, |i| 1.0 / (i + 1) as f64);
        }
        let n = queries.len() as f64;
        println!("{w:<14} {:>10.3} {:>10.3} {:>8.3}", r10 / n, r20 / n, rr / n);
    }
    Ok(())
}
