//! `cerag config check` and `cerag config schema`.

use cerag_classify::class;
use cerag_classify::{PathClassifier, RepoInputs};
use cerag_core::budget::TaskClass;
use cerag_core::config::{self, RepoConfig};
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

    let files = walk(&root);
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    let inputs = RepoInputs {
        config: cfg.clone(),
        ceragignore: read(".ceragignore"),
        gitattributes: files
            .iter()
            .filter(|p| *p == ".gitattributes" || p.ends_with("/.gitattributes"))
            .filter_map(|p| read(p).map(|text| (p[..p.len() - ".gitattributes".len()].to_string(), text)))
            .collect(),
    };
    let classifier = match PathClassifier::new(&inputs) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cerag config check: {e}");
            return ExitCode::from(1);
        }
    };
    // Per class: (path, rule). Classes are not exclusive.
    let mut by_class: BTreeMap<&'static str, Vec<(String, String)>> = BTreeMap::new();
    let mut secret_lines: Vec<String> = Vec::new();
    let mut unicode_lines: Vec<String> = Vec::new();
    let (mut source, mut findings) = (0usize, 0usize);
    for path in &files {
        let size = std::fs::metadata(root.join(path)).map(|m| m.len()).unwrap_or(0);
        let cands = classifier.path_candidates(path);
        let scan = if classifier.wants_content(&cands, size) {
            std::fs::read(root.join(path))
                .ok()
                .map(|b| cerag_classify::scan(&b))
        } else {
            None
        };
        let d = classifier.classify(path, size, scan.as_ref());
        if d.classes.names().first() == Some(&"source") {
            source += 1;
        }
        for (name, rule) in &d.reasons {
            if let Some(&(_, n)) = class::NAMES.iter().find(|(_, n)| n == name) {
                by_class.entry(n).or_default().push((path.clone(), rule.clone()));
            }
        }
        if let Some(s) = &scan {
            findings += s.secrets.len();
            for f in &s.secrets {
                secret_lines.push(format!("{path}:{}:{}  {}", f.line, f.col, f.rule));
            }
            for f in &s.unicode {
                unicode_lines.push(format!(
                    "{path}:{}:{}  U+{:04X} {}",
                    f.line,
                    f.col,
                    f.codepoint,
                    f.kind.name()
                ));
            }
        }
    }
    let count = |c: &str| by_class.get(c).map_or(0, Vec::len);
    println!(
        "files    {} scanned: {source} source, {} generated, {} vendored, {} test, {} sensitive, {} ignored, {} binary",
        files.len(),
        count("generated"),
        count("vendored"),
        count("test"),
        count("sensitive"),
        count("ignored"),
        count("binary"),
    );
    println!("         classes overlap; files excluded by .gitignore are not counted");
    println!(
        "secrets  {findings} findings in {} files (values are never shown; they are redacted in every output)",
        count("has-secrets")
    );
    println!(
        "unicode  {} files with invisible, bidirectional or mixed-script characters",
        count("unicode-hazard")
    );

    if explain {
        for (class, files) in &by_class {
            println!();
            println!("{class} ({}):", files.len());
            let mut files = files.clone();
            files.sort();
            for (path, why) in files.iter().take(EXPLAIN_LIMIT) {
                println!("  {path}  <- {why}");
            }
            if files.len() > EXPLAIN_LIMIT {
                println!("  ... and {} more", files.len() - EXPLAIN_LIMIT);
            }
        }
        for (title, lines) in [
            ("secret findings", &secret_lines),
            ("unicode flags", &unicode_lines),
        ] {
            if lines.is_empty() {
                continue;
            }
            println!();
            println!("{title} ({}):", lines.len());
            for l in lines.iter().take(EXPLAIN_LIMIT) {
                println!("  {l}");
            }
            if lines.len() > EXPLAIN_LIMIT {
                println!("  ... and {} more", lines.len() - EXPLAIN_LIMIT);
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
