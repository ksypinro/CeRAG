//! `cerag search` (BP-09): literal, regex, ranked and symbol search over the index, or a live scan of
//! the working tree with the same result shape (RET-015).

use crate::index_cmd::{fail, open};
use cerag_catalog::Rendered;
use cerag_classify::{ClassSet, ContentView, RenderOptions};
use cerag_lexical::search::class;
use cerag_lexical::{DocMeta, Filters, Hit, Limits, Mode, Shard, ShardBuilder, TextSource};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

struct Args {
    query: String,
    mode: String,
    ci: bool,
    word: bool,
    repo: PathBuf,
    ref_name: String,
    name: Option<String>,
    worktree: bool,
    filters: Filters,
    limit: usize,
}

const USAGE: &str = "cerag search QUERY [--mode literal|regex|ranked|symbol] [-i] [-w] [--path GLOB]... [--lang L]... \
[--exclude test|generated|vendored|docs]... [--kind K]... [--limit N] [--repo DIR] [--ref NAME] [--name REPO] [--worktree]";

fn parse(args: &[&str]) -> Result<Args, String> {
    let mut a = Args {
        query: String::new(),
        mode: "literal".into(),
        ci: false,
        word: false,
        repo: PathBuf::from("."),
        ref_name: String::new(),
        name: None,
        worktree: false,
        filters: Filters::default(),
        limit: 20,
    };
    let mut globs = globset::GlobSetBuilder::new();
    let mut has_globs = false;
    let mut query = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut val = || {
            it.next()
                .map(|s| s.to_string())
                .ok_or_else(|| format!("`{arg}` needs a value\n{USAGE}"))
        };
        match *arg {
            "--mode" => a.mode = val()?,
            "--regex" => a.mode = "regex".into(),
            "--symbol" => a.mode = "symbol".into(),
            "--ranked" => a.mode = "ranked".into(),
            "-i" | "--ignore-case" => a.ci = true,
            "-w" | "--word" => a.word = true,
            "--worktree" => a.worktree = true,
            "--repo" => a.repo = PathBuf::from(val()?),
            "--ref" => a.ref_name = val()?,
            "--name" => a.name = Some(val()?),
            "--limit" => a.limit = val()?.parse().map_err(|_| "--limit needs a number")?,
            "--path" => {
                let g = val()?;
                globs.add(
                    globset::GlobBuilder::new(&g)
                        .literal_separator(true)
                        .build()
                        .map_err(|e| format!("--path {g}: {e}"))?,
                );
                has_globs = true;
            }
            "--lang" => a.filters.languages.push(val()?),
            "--exclude" => {
                a.filters.exclude_classes |= match val()?.as_str() {
                    "test" => class::TEST,
                    "generated" => class::GENERATED | class::MINIFIED,
                    "vendored" => class::VENDORED,
                    "docs" => class::DOCS,
                    other => return Err(format!("unknown class `{other}`")),
                }
            }
            "--kind" => {
                let k = val()?;
                a.filters.kinds.push(
                    cerag_facts::SymbolKind::parse(&k).ok_or_else(|| format!("unknown symbol kind `{k}`"))?,
                );
            }
            "--focus" => a.filters.focus.push(val()?),
            s if s.starts_with('-') && s.len() > 1 => return Err(format!("unknown option `{s}`\n{USAGE}")),
            s if query.is_none() => query = Some(s.to_string()),
            s => return Err(format!("unexpected argument `{s}`\n{USAGE}")),
        }
    }
    a.query = query.ok_or_else(|| format!("a query is required\n{USAGE}"))?;
    if has_globs {
        a.filters.paths = Some(globs.build().map_err(|e| e.to_string())?);
    }
    Ok(a)
}

fn run_mode(
    shards: &[Shard],
    src: &dyn TextSource,
    a: &Args,
    limits: &Limits,
) -> Result<cerag_lexical::SearchResult, String> {
    match a.mode.as_str() {
        "literal" => cerag_lexical::grep(
            shards,
            src,
            &a.query,
            &Mode::Literal {
                case_insensitive: a.ci,
                whole_word: a.word,
            },
            &a.filters,
            limits,
        )
        .map_err(|e| e.to_string()),
        "regex" => cerag_lexical::grep(
            shards,
            src,
            &a.query,
            &Mode::Regex {
                case_insensitive: a.ci,
            },
            &a.filters,
            limits,
        )
        .map_err(|e| e.to_string()),
        "ranked" => Ok(cerag_lexical::ranked(shards, &a.query, &a.filters, limits)),
        "symbol" => Ok(cerag_lexical::symbols(shards, &a.query, &a.filters, limits)),
        other => Err(format!("unknown mode `{other}`")),
    }
}

/// A commit ID shortened to 7 characters; other labels (`worktree`) are kept whole.
fn short(commit: &str) -> &str {
    if commit.len() >= 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        &commit[..7]
    } else {
        commit
    }
}

fn header(h: &Hit, commit: &str) -> String {
    let short = short(commit);
    let cite = if h.start_line == 0 {
        format!("{}@{short}", h.path)
    } else {
        format!("{}:{}-{}@{short}", h.path, h.start_line, h.end_line)
    };
    let mut s = format!("{cite}  [{:.2} · {}]", h.score, h.reason);
    if let Some(l) = &h.language {
        s.push_str(&format!(" {l}/tier{}", h.tier));
    }
    let names = ClassSet(h.classes).names();
    if names.first() != Some(&"source") {
        s.push_str(&format!(" ({})", names.join(", ")));
    }
    if !h.also_in.is_empty() {
        s.push_str(&format!(" also in: {}", h.also_in.join(", ")));
    }
    s
}

fn print_lines(text: &str, start: u32, matched: &[u32]) {
    for (i, line) in text.split('\n').enumerate() {
        let n = start + i as u32;
        let mark = if matched.contains(&n) { '>' } else { ' ' };
        println!("{mark}{n:>5} | {line}");
    }
}

fn print_symbol(h: &Hit, commit: &str) {
    let s = h.symbol.as_ref().expect("symbol hit");
    println!(
        "{} {}  {}:{}@{}  [{} · tier {}]",
        s.kind.name(),
        s.qualified,
        h.path,
        s.line,
        short(commit),
        h.reason,
        h.tier
    );
    println!("      {}", s.signature);
    if let Some(d) = &s.summary {
        println!("      // {d}");
    }
}

/// `cerag search`.
pub fn search(args: &[&str]) -> ExitCode {
    let a = match parse(args) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let limits = Limits {
        max_results: a.limit,
        ..Limits::default()
    };
    if a.worktree {
        return worktree(&a, &limits);
    }
    let repo_name = match &a.name {
        Some(n) => n.clone(),
        None => match std::fs::canonicalize(&a.repo) {
            Ok(p) => format!("local:{}", p.display()),
            Err(e) => return fail(format!("{}: {e}", a.repo.display())),
        },
    };
    let idx = match open() {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    // Default: the working-tree overlay when one exists (ING-060), else HEAD's generation.
    let ref_name = if a.ref_name.is_empty() {
        match idx
            .catalog
            .resolve(&repo_name, &cerag_catalog::overlay_ref("default"))
        {
            Ok(Some(_)) => cerag_catalog::overlay_ref("default"),
            _ => "HEAD".to_string(),
        }
    } else {
        a.ref_name.clone()
    };
    let generation = match idx.catalog.resolve(&repo_name, &ref_name) {
        Ok(Some(s)) => s.generation,
        Ok(None) => {
            return fail(format!(
                "{repo_name} has no generation for `{ref_name}`; run `cerag index`"
            ));
        }
        Err(e) => return fail(e),
    };
    let commit = idx
        .catalog
        .generation(&generation)
        .ok()
        .flatten()
        .map(|g| g.commit)
        .unwrap_or_default();
    let repo = match cerag_git::Repo::open(&a.repo) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let t = Instant::now();
    let (shards, hidden) = match idx.search_view(&generation) {
        Ok((s, h)) if !s.is_empty() => (s, h),
        Ok(_) => return fail("this generation has no lexical index; run `cerag index` again"),
        Err(e) => return fail(e),
    };
    let mut a = a;
    a.filters.hidden = hidden;
    let load = t.elapsed();
    let src = cerag_catalog::RepoText {
        repo: &repo,
        store: &idx.store,
    };
    let t = Instant::now();
    let result = match run_mode(&shards, &src, &a, &limits) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let took = t.elapsed();
    for h in &result.hits {
        if a.mode == "symbol" {
            print_symbol(h, &commit);
            continue;
        }
        println!("{}", header(h, &commit));
        if h.start_line > 0 {
            match idx.render(
                &repo,
                &generation,
                &h.path,
                Some((h.start_line as usize, h.end_line as usize)),
                &RenderOptions::default(),
            ) {
                Ok(Rendered::Text(t)) => print_lines(&t, h.start_line, &h.match_lines),
                Ok(Rendered::Withheld(w)) => println!("        ({w})"),
                _ => {}
            }
        }
        println!();
    }
    summary(
        &result,
        took.as_secs_f64() * 1000.0,
        Some(load.as_secs_f64() * 1000.0),
    );
    if result.hits.is_empty() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn summary(r: &cerag_lexical::SearchResult, ms: f64, load_ms: Option<f64>) {
    eprintln!(
        "{} results{} · {} candidate files, {} with matches · {ms:.1} ms{}{}",
        r.hits.len(),
        if r.truncated {
            " (more available; raise --limit)"
        } else {
            ""
        },
        r.candidates,
        r.matched_files,
        load_ms
            .map(|l| format!(" (+{l:.1} ms loading the index)"))
            .unwrap_or_default(),
        if r.timed_out {
            " · stopped at the time limit"
        } else {
            ""
        }
    );
}

/// Masked working-tree files, for the live scan.
struct Worktree(HashMap<String, String>);

impl TextSource for Worktree {
    fn text(&self, d: &DocMeta) -> Option<String> {
        self.0.get(&d.path).cloned()
    }
}

fn worktree(a: &Args, limits: &Limits) -> ExitCode {
    let root = &a.repo;
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    let cfg = read(".cerag.yaml")
        .and_then(|t| cerag_core::config::parse_yaml(&t).ok())
        .unwrap_or_default();
    let inputs = cerag_classify::RepoInputs {
        config: cfg,
        ceragignore: read(".ceragignore"),
        gitattributes: read(".gitattributes")
            .map(|t| vec![(String::new(), t)])
            .unwrap_or_default(),
    };
    let Ok(pc) = cerag_classify::PathClassifier::new(&inputs) else {
        return fail("invalid classification inputs");
    };
    let reg = cerag_parse::Registry::builtin();
    let overrides = cerag_parse::Overrides::from_gitattributes(&inputs.gitattributes);
    let t = Instant::now();
    let mut b = ShardBuilder::default();
    let mut texts = HashMap::new();
    let mut scans = HashMap::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let cands = pc.path_candidates(&rel);
        let (scan, bytes) = if pc.wants_content(&cands, size) {
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            (Some(cerag_classify::scan(&bytes)), Some(bytes))
        } else {
            (None, None)
        };
        let d = pc.classify(&rel, size, scan.as_ref());
        let policy = d.classes.policy();
        if policy.lexical == cerag_classify::class::Lexical::None {
            continue;
        }
        let mut meta = DocMeta {
            path: rel.clone(),
            blob: format!("worktree:{rel}"),
            classes: d.classes.0,
            language: None,
            tier: 3,
            lines: 0,
        };
        let doc = match (scan, bytes, policy.content) {
            (Some(scan), Some(bytes), true) => {
                let (_, text) = cerag_classify::decode(&bytes);
                let Some(text) = text else { continue };
                let mut masked = text.into_owned().into_bytes();
                cerag_catalog::ingest::mask_secrets(
                    &mut masked,
                    &scan
                        .secrets
                        .iter()
                        .map(|s| (s.start as usize, s.end as usize))
                        .collect::<Vec<_>>(),
                );
                let masked = String::from_utf8_lossy(&masked).into_owned();
                let lang = reg.detect(&rel, Some(masked.as_bytes()), &overrides);
                let facts = lang.and_then(|l| {
                    cerag_parse::extract_text(l, masked.as_bytes(), &cerag_parse::ExtractOptions::default())
                        .ok()
                });
                meta.language = lang.map(|l| l.name.clone());
                meta.tier = lang.map(|l| l.tier).unwrap_or(3);
                meta.lines = masked.lines().count() as u32;
                let doc = cerag_lexical::lex_doc(&masked, facts.as_ref());
                texts.insert(rel.clone(), masked);
                scans.insert(rel.clone(), (text_len_of(&bytes), scan, d.classes));
                doc
            }
            _ => cerag_lexical::lex_doc("", None),
        };
        b.add(meta, doc);
    }
    let shards = vec![b.build()];
    let built = t.elapsed();
    let src = Worktree(texts);
    let t = Instant::now();
    let result = match run_mode(&shards, &src, a, limits) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let took = t.elapsed();
    for h in &result.hits {
        if a.mode == "symbol" {
            print_symbol(h, "worktree");
            continue;
        }
        println!("{}", header(h, "worktree"));
        if h.start_line > 0
            && let (Some(raw), Some((_, scan, classes))) = (
                std::fs::read(Path::new(root).join(&h.path)).ok(),
                scans.get(&h.path),
            )
        {
            let (_, text) = cerag_classify::decode(&raw);
            if let Some(text) = text
                && let Ok(view) = ContentView::new(&text, scan, *classes)
            {
                print_lines(
                    &view.render_lines(
                        h.start_line as usize,
                        h.end_line as usize,
                        &RenderOptions::default(),
                    ),
                    h.start_line,
                    &h.match_lines,
                );
            }
        }
        println!();
    }
    summary(&result, took.as_secs_f64() * 1000.0, None);
    eprintln!(
        "live scan of the working tree: {:.1} ms to read and index",
        built.as_secs_f64() * 1000.0
    );
    if result.hits.is_empty() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn text_len_of(bytes: &[u8]) -> u64 {
    cerag_classify::decode(bytes)
        .1
        .map(|t| t.len() as u64)
        .unwrap_or(0)
}
