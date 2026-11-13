//! `cerag index`, `cerag generations`, `cerag rollback` and `cerag gc` (BP-06).
//!
//! The index lives in `$CERAG_HOME` (default `~/.cerag`) under `index/`. A repository is named
//! `local:<absolute path>` unless `--name` is given.

use cerag_catalog::{GcPolicy, Index, IngestOptions};
use cerag_git::Repo;
use std::path::{Path, PathBuf};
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
    let home = std::env::var_os("CERAG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cerag")))
        .unwrap_or_else(|| PathBuf::from(".cerag"));
    home.join("index")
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
    match std::env::current_exe() {
        Ok(program) => cerag_parse::Isolation::Workers {
            program,
            args: vec!["__parse-worker".into()],
            workers: 0,
            memory_bytes: 2 << 30,
            job_timeout: std::time::Duration::from_secs(30),
        },
        Err(_) => cerag_parse::Isolation::default(),
    }
}

/// `cerag index [PATH] [--rev REV] [--ref NAME] [--name REPO]`
pub fn index(args: &[&str]) -> ExitCode {
    let c = match parse(args, &["rev", "ref"]) {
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
            let s = &g.stats;
            let classes: Vec<String> = s.classes.iter().map(|(k, v)| format!("{v} {k}")).collect();
            if !classes.is_empty() {
                println!("  classes: {}", classes.join(", "));
            }
            println!(
                "  {} new blobs scanned; {} secret findings (redacted in every output); {} Unicode flags",
                r.scanned, s.secret_findings, s.unicode_flags
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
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
    let c = match parse(args, &["ref", "to"]) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let Some(ref_name) = c.get("ref") else {
        return fail("rollback needs --ref NAME");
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
