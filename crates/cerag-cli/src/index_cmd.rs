//! `cerag index`, `cerag generations`, `cerag rollback` and `cerag gc` (BP-06).
//!
//! The index lives in `$CERAG_HOME` (default `~/.cerag`) under `index/`. A repository is named
//! `local:<absolute path>` unless `--name` is given.

use cerag_catalog::{GcPolicy, Index, IngestOptions};
use cerag_git::Repo;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

struct Common {
    path: PathBuf,
    name: Option<String>,
    rest: Vec<(String, String)>,
}

/// Splits `[PATH] [--flag VALUE]...`. Every flag takes a value.
fn parse(args: &[&str], flags: &[&str]) -> Result<Common, String> {
    let mut path = None;
    let mut name = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(flag) = a.strip_prefix("--") {
            if flag != "name" && !flags.contains(&flag) {
                return Err(format!("unknown option `{a}`"));
            }
            let v = it.next().ok_or_else(|| format!("`{a}` needs a value"))?;
            if flag == "name" {
                name = Some(v.to_string());
            } else {
                rest.push((flag.to_string(), v.to_string()));
            }
        } else if path.is_none() {
            path = Some(PathBuf::from(a));
        } else {
            return Err(format!("unexpected argument `{a}`"));
        }
    }
    Ok(Common {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
        name,
        rest,
    })
}

impl Common {
    fn get(&self, flag: &str) -> Option<&str> {
        self.rest
            .iter()
            .rev()
            .find(|(f, _)| f == flag)
            .map(|(_, v)| v.as_str())
    }

    fn repo_name(&self) -> Result<String, String> {
        if let Some(n) = &self.name {
            return Ok(n.clone());
        }
        let abs = std::fs::canonicalize(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        Ok(format!("local:{}", abs.display()))
    }
}

/// The data directory: `$CERAG_HOME/index`, or `~/.cerag/index`.
pub fn index_dir() -> PathBuf {
    cerag_daemon::paths::index_dir()
}

pub(crate) fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("cerag: {msg}");
    ExitCode::FAILURE
}

pub(crate) fn open() -> Result<Index, String> {
    Index::open(index_dir()).map_err(|e| e.to_string())
}

/// Parser workers: this binary in worker mode, one per core, sandboxed (SEC-002).
pub(crate) fn parse_isolation() -> cerag_parse::Isolation {
    cerag_daemon::overlay::isolation()
}

/// `cerag index [PATH] [--rev REV] [--ref NAME] [--name REPO]`
pub fn index(args: &[&str]) -> ExitCode {
    let c = match parse(args, &["rev", "ref", "embed", "precise"]) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let rev = c.get("rev").unwrap_or("HEAD").to_string();
    let ref_name = c.get("ref").map(str::to_string).unwrap_or_else(|| rev.clone());
    let (repo_name, idx) = match (c.repo_name(), open()) {
        (Ok(n), Ok(i)) => (n, i),
        (Err(e), _) | (_, Err(e)) => return fail(e),
    };
    let repo = match Repo::open(&c.path) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let opts = IngestOptions {
        repo_name,
        rev,
        ref_name,
        // `.cerag.yaml` is read from the commit itself; this covers settings outside the repository.
        config_hash: "cli-defaults".into(),
        isolation: parse_isolation(),
    };
    let result = cerag_catalog::ingest::ingest_with(&repo, &idx.store, &idx.catalog, &opts, |_| {
        // Crash-safety tests kill the process here, inside the publish transaction. Debug builds only.
        if cfg!(debug_assertions) && std::env::var_os("CERAG_TEST_CRASH_BEFORE_COMMIT").is_some() {
            std::process::abort();
        }
        Ok(())
    });
    match result {
        Ok(r) => {
            for (p, why) in &r.skipped {
                eprintln!("cerag: skipped unsafe path {p:?}: {why:?}");
            }
            for w in &r.warnings {
                eprintln!("cerag: warning: {w}");
            }
            let g = &r.generation;
            println!(
                "{} {} at {} ({} files, {} bytes{}){}",
                if r.moved { "published" } else { "unchanged" },
                g.id,
                &g.commit[..g.commit.len().min(12)],
                g.stats.files,
                g.stats.bytes,
                if g.stats.lfs_pointers > 0 {
                    format!(", {} LFS pointers", g.stats.lfs_pointers)
                } else {
                    String::new()
                },
                if r.moved {
                    format!(" -> {} v{}", opts.ref_name, r.ref_state.version)
                } else {
                    String::new()
                },
            );
            if let Some(gr) = &r.graph {
                println!(
                    "graph: {} files linked, {} re-resolved, {} edges ({} resolved, {} candidate) in {} ms",
                    gr.stats.files,
                    gr.resolved_files,
                    gr.stats.edges,
                    gr.stats.resolved_edges,
                    gr.stats.candidate_edges,
                    gr.elapsed.as_millis()
                );
            }
            let s = &g.stats;
            let classes: Vec<String> = s.classes.iter().map(|(k, v)| format!("{v} {k}")).collect();
            if !classes.is_empty() {
                println!("  classes: {}", classes.join(", "));
            }
            println!(
                "  {} new blobs scanned; {} secret findings (redacted in every output); {} Unicode flags",
                r.scanned, s.secret_findings, s.unicode_flags
            );
            if let Some(model) = c.get("embed")
                && let Err(e) = embed(&repo, &idx, g, model, &opts.ref_name)
            {
                return fail(e);
            }
            if let Some(registry) = c.get("precise")
                && let Err(e) = crate::precise_cmd::attach(
                    &repo,
                    &idx,
                    &opts.repo_name,
                    &opts.ref_name,
                    std::path::Path::new(registry),
                )
            {
                eprintln!("cerag: precise layer: {e}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `--embed local[:DIMS]`: embeds the new generation's chunks with the built-in embedder (no network)
/// and publishes its vector layer (BP-30). Hosted and self-hosted models are configured on servers
/// (`[models]`).
fn embed(
    repo: &Repo,
    idx: &cerag_catalog::Index,
    g: &cerag_catalog::GenerationRecord,
    model: &str,
    ref_name: &str,
) -> Result<(), String> {
    let dims: u32 = match model.split_once(':') {
        Some(("local", d)) => d
            .parse()
            .map_err(|_| format!("--embed {model}: dimensions are a number"))?,
        None if model == "local" => 256,
        _ => {
            return Err(format!(
                "--embed {model}: only the built-in embedder (`local`) runs from the CLI"
            ));
        }
    };
    let model = cerag_models::adapters::local::HashEmbedder::new(dims);
    let gateway = cerag_tools::engine::local_gateway();
    let caller = cerag_models::gateway::Caller {
        tenant: "local".into(),
        repo: g.repo.clone(),
        task_class: Some("index".into()),
        task_id: None,
    };
    let started = std::time::Instant::now();
    let (key, report) = cerag_catalog::embed::embed_generation(
        repo,
        &idx.store,
        g,
        &gateway,
        &model,
        &caller,
        &Default::default(),
    )
    .map_err(|e| e.to_string())?;
    let next = cerag_catalog::embed::publish(
        &idx.catalog,
        g,
        &key,
        &cerag_models::EmbeddingProvider::info(&model).key(),
        ref_name,
    )
    .map_err(|e| e.to_string())?;
    println!(
        "vectors: {} chunks ({} cached, {} new, {} excluded) in {} ms -> {}",
        report.cached + report.embedded,
        report.cached,
        report.embedded,
        report.excluded.values().sum::<usize>(),
        started.elapsed().as_millis(),
        next.id
    );
    Ok(())
}

/// `cerag generations [PATH] [--name REPO]`
pub fn generations(args: &[&str]) -> ExitCode {
    let c = match parse(args, &[]) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let (repo_name, idx) = match (c.repo_name(), open()) {
        (Ok(n), Ok(i)) => (n, i),
        (Err(e), _) | (_, Err(e)) => return fail(e),
    };
    let refs = match idx.catalog.refs(&repo_name) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let gens = match idx.catalog.generations(&repo_name) {
        Ok(g) => g,
        Err(e) => return fail(e),
    };
    println!("repository {repo_name}");
    for (name, s) in &refs {
        println!("  ref {name} -> {} (v{})", s.generation, s.version);
    }
    for g in &gens {
        let at: Vec<&str> = refs
            .iter()
            .filter(|(_, s)| s.generation == g.id)
            .map(|(n, _)| n.as_str())
            .collect();
        println!(
            "  {} commit {} files {}{}",
            g.id,
            &g.commit[..g.commit.len().min(12)],
            g.stats.files,
            if at.is_empty() {
                String::new()
            } else {
                format!("  [{}]", at.join(", "))
            }
        );
    }
    ExitCode::SUCCESS
}

/// `cerag rollback [PATH] --ref NAME [--to GENERATION] [--name REPO]`
pub fn rollback(args: &[&str]) -> ExitCode {
    let c = match parse(args, &["ref", "to", "extractor", "scope"]) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    // Every ref whose generation an extractor built, in this repository or all (INC-061).
    if let Some(extractor) = c.get("extractor") {
        let idx = match open() {
            Ok(i) => i,
            Err(e) => return fail(e),
        };
        let repos = match c.get("scope") {
            Some("all") => Vec::new(),
            None | Some("repo") => match c.repo_name() {
                Ok(n) => vec![n],
                Err(e) => return fail(e),
            },
            Some(s) => return fail(format!("--scope is repo or all, not `{s}`")),
        };
        let start = std::time::Instant::now();
        return match cerag_catalog::rollback_extractor(&idx.catalog, &repos, extractor) {
            Ok(moved) => {
                for (repo, r, from, to) in &moved {
                    println!("{repo} {r}: {from} -> {to}");
                }
                println!(
                    "{} refs rolled back in {:.1} ms",
                    moved.len(),
                    start.elapsed().as_secs_f64() * 1000.0
                );
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        };
    }
    let Some(ref_name) = c.get("ref") else {
        return fail("rollback needs --ref NAME, or --extractor EXTRACTOR [--scope repo|all]");
    };
    let (repo_name, idx) = match (c.repo_name(), open()) {
        (Ok(n), Ok(i)) => (n, i),
        (Err(e), _) | (_, Err(e)) => return fail(e),
    };
    let start = std::time::Instant::now();
    match idx.catalog.rollback(&repo_name, ref_name, c.get("to")) {
        Ok(s) => {
            println!(
                "{ref_name} -> {} (v{}) in {:.1} ms",
                s.generation,
                s.version,
                start.elapsed().as_secs_f64() * 1000.0
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag gc [--keep N] [--grace-secs S]`
pub fn gc(args: &[&str]) -> ExitCode {
    let c = match parse(args, &["keep", "grace-secs"]) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let mut policy = GcPolicy::default();
    if let Some(k) = c.get("keep") {
        match k.parse() {
            Ok(k) => policy.keep = k,
            Err(_) => return fail("--keep needs a number"),
        }
    }
    if let Some(g) = c.get("grace-secs") {
        match g.parse() {
            Ok(g) => policy.grace = Duration::from_secs(g),
            Err(_) => return fail("--grace-secs needs a number"),
        }
    }
    let idx = match open() {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    match cerag_catalog::collect(&idx.catalog, &idx.store, policy) {
        Ok(r) => {
            println!(
                "kept {} generations, forgot {}, marked {} objects, swept {}, {} too young to sweep",
                r.retained,
                r.forgotten.len(),
                r.marked,
                r.swept,
                r.young
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag catalog backup FILE`: the catalogue as a dump file (INC-064). Segments are not copied: they are
/// content-addressed, and server deployments keep them in versioned object storage.
pub fn backup(args: &[&str]) -> ExitCode {
    let c = match parse(args, &[]) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    if c.path == std::path::Path::new(".") {
        return fail("usage: cerag catalog backup FILE");
    }
    let idx = match open() {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    let dump = match idx.catalog.export() {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let bytes = match serde_json::to_vec(&dump) {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    let tmp = c.path.with_extension("partial");
    if let Err(e) = std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &c.path)) {
        return fail(format!("{}: {e}", c.path.display()));
    }
    println!(
        "{}: {} generations, {} refs, {} history entries, {} pins ({} bytes)",
        c.path.display(),
        dump.generations.len(),
        dump.refs.len(),
        dump.history.len(),
        dump.pins.len(),
        bytes.len()
    );
    ExitCode::SUCCESS
}

/// `cerag catalog restore FILE`: loads a dump into an empty catalogue (a fresh `$CERAG_HOME`).
pub fn restore(args: &[&str]) -> ExitCode {
    let c = match parse(args, &[]) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    if c.path == std::path::Path::new(".") {
        return fail("usage: cerag catalog restore FILE");
    }
    let dump: cerag_catalog::Dump = match std::fs::read(&c.path)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
    {
        Ok(d) => d,
        Err(e) => return fail(format!("{}: {e}", c.path.display())),
    };
    let idx = match open() {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    match idx.catalog.import(&dump) {
        Ok(()) => {
            println!(
                "restored {} generations and {} refs; segments come from the store (rebuild missing ones with `cerag index`)",
                dump.generations.len(),
                dump.refs.len()
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag catalog migrate URL TENANT`: creates a tenant's schema and applies the server catalogue's
/// migrations to it (BP-22, BP-24). Safe to run from several processes at once: migrations take an
/// advisory lock.
pub fn migrate(args: &[&str]) -> ExitCode {
    let [url, tenant] = args else {
        return fail("usage: cerag catalog migrate POSTGRES_URL TENANT");
    };
    let t = cerag_server::pg::Tenant {
        name: tenant.to_string(),
        kms_key_ref: "unset".into(),
        region: "unset".into(),
    };
    match cerag_server::pg::PgCatalog::connect(url, &t) {
        Ok(c) => {
            println!(
                "catalogue schema {} at version {}",
                c.schema(),
                cerag_server::pg::MIGRATIONS.last().map_or(0, |m| m.0)
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e.to_string()),
    }
}
