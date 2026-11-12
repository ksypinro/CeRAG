//! `cerag config check` and `cerag config schema`.

use cerag_core::budget::TaskClass;
use cerag_core::config::{self, PathClass, PathClassifier, RepoConfig};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// How many files to list per class with `--explain` before summarising the rest.
const EXPLAIN_LIMIT: usize = 200;

pub fn schema() -> ExitCode {
    print!("{}", config::schema_json());
    ExitCode::SUCCESS
}

pub fn check(args: &[&str]) -> ExitCode {
    let mut explain = false;
    let mut root: Option<PathBuf> = None;
    for a in args {
        match *a {
            "--explain" => explain = true,
            s if s.starts_with('-') => {
                eprintln!("cerag config check: unknown option `{s}`");
                return ExitCode::from(2);
            }
            s if root.is_none() => root = Some(PathBuf::from(s)),
            s => {
                eprintln!("cerag config check: unexpected argument `{s}`");
                return ExitCode::from(2);
            }
        }
    }
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    if !root.is_dir() {
        eprintln!("cerag config check: `{}` is not a directory", root.display());
        return ExitCode::from(1);
    }

    let file = root.join(config::FILE_NAME);
    let cfg = match std::fs::read_to_string(&file) {
        Ok(text) => match config::parse_yaml(&text) {
            Ok(cfg) => {
                println!("config   {}: valid", file.display());
                cfg
            }
            Err(e) => {
                println!("config   {}: invalid", file.display());
                for issue in &e.issues {
                    println!("  error  {issue}");
                }
                return ExitCode::from(1);
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!(
                "config   no {} in {}; using defaults",
                config::FILE_NAME,
                root.display()
            );
            RepoConfig::default()
        }
        Err(e) => {
            eprintln!("cerag config check: cannot read {}: {e}", file.display());
            return ExitCode::from(1);
        }
    };

    summarise(&cfg);

    let classifier = match PathClassifier::new(&cfg) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cerag config check: {e}");
            return ExitCode::from(1);
        }
    };
    let mut by_class: BTreeMap<PathClass, Vec<(String, String)>> = BTreeMap::new();
    let mut total = 0usize;
    for path in walk(&root) {
        total += 1;
        let (class, why) = classifier.classify(&path);
        by_class
            .entry(class)
            .or_default()
            .push((path, why.unwrap_or("").to_string()));
    }
    let count = |c| by_class.get(&c).map_or(0, Vec::len);
    println!(
        "files    {total} scanned: {} source, {} generated, {} vendored, {} sensitive, {} ignored",
        count(PathClass::Source),
        count(PathClass::Generated),
        count(PathClass::Vendored),
        count(PathClass::Sensitive),
        count(PathClass::Ignored),
    );
    println!("         files excluded by .gitignore are not counted");
    println!(
        "note     content-based classification (generated headers, minified code, secrets) arrives with BP-07"
    );

    if explain {
        for (class, files) in &by_class {
            if *class == PathClass::Source {
                continue;
            }
            println!();
            println!("{} ({}):", class.name(), files.len());
            let mut files = files.clone();
            files.sort();
            for (path, why) in files.iter().take(EXPLAIN_LIMIT) {
                println!("  {path}  <- {why}");
            }
            if files.len() > EXPLAIN_LIMIT {
                println!("  ... and {} more", files.len() - EXPLAIN_LIMIT);
            }
        }
    }
    ExitCode::SUCCESS
}

fn summarise(cfg: &RepoConfig) {
    let r = &cfg.retrieval;
    println!(
        "profile  {:?} · semantic search {} · external processing: {}",
        r.profile,
        if r.semantic.enabled { "on" } else { "off" },
        serde_json::to_value(r.semantic.external_processing)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    );
    let c = &cfg.change;
    println!(
        "changes  {} · autonomy {:?} ({}) · at most {} lines and {} files per pull request",
        if c.enabled { "enabled" } else { "disabled" },
        c.autonomy,
        c.autonomy.human_involvement(),
        c.max_changed_lines,
        c.max_changed_files
    );
    let overridden: Vec<String> = TaskClass::ALL
        .iter()
        .filter(|t| cfg.budgets.get(**t).is_some())
        .map(ToString::to_string)
        .collect();
    if overridden.is_empty() {
        println!("budgets  contract defaults");
    } else {
        println!("budgets  overrides for {}", overridden.join(", "));
    }
    if cfg.flags.is_empty() {
        println!("flags    registry defaults");
    } else {
        let set: Vec<String> = cfg.flags.iter().map(|(k, v)| format!("{k}={v}")).collect();
        println!("flags    {}", set.join(", "));
    }
}

/// Repository files, honouring `.gitignore`, as `/`-separated paths relative to the root.
fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    for entry in walker.flatten() {
        if entry.file_type().is_some_and(|t| t.is_file())
            && let Ok(rel) = entry.path().strip_prefix(root)
        {
            let rel: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            out.push(rel.join("/"));
        }
    }
    out.sort();
    out
}
