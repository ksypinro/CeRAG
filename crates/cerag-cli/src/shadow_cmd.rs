//! `cerag capture …` and `cerag shadow history|replay` (BP-33: REL-001, REL-002).
//!
//! **Capture** is the opt-in shim (`cerag_tools::capture`): consent per repository, retention, and
//! events from an agent's hooks.
//!
//! **Shadow replay** compares CERAG's top results with the files developers went on to touch:
//! - `history`: merged pull requests from a repository's history. The query is the pull request's
//!   title and description, the touched files are the files it changed, and the repository is indexed at
//!   the commit before it. CERAG is compared with a grep baseline: the query's rarest words searched as
//!   literal text, as a developer would with `rg -il`.
//! - `replay`: captured sessions. Each query is run again on today's index and compared with the files
//!   the session opened or edited after it, and with the results of the tool the session used.
//!
//! Citation validity: every citation CERAG returned is checked by `validate`. Latency: every call is
//! timed, and `history --load N` replays the queries again on N threads (shadow load).

use crate::eval_cmd::{
    caller, cap, citation_span, embedder, gateway, need, opts, pct, reranker, value, write,
};
use crate::index_cmd::{fail, open, parse_isolation};
use cerag_tools::capture::{Capture, Event, RETENTION_DAYS};
use cerag_tools::{CallContext, Engine, RepoTarget};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::Instant;

const USAGE: &str = "usage: cerag capture enable --by NAME [--repo DIR] [--retention-days N]
       cerag capture disable|status|purge [--repo DIR]
       cerag capture event --kind open|edit|query [--path P] [--tool T --query TEXT --results a,b] [--repo DIR] [--session S]
       cerag shadow history --repo DIR --out DIR [--rev TIP] [--prs N] [--profiles B2,B4] [--model ID --reranker ID --ledger FILE --cap USD] [--k 10] [--load THREADS]
       cerag shadow replay --repo DIR --out DIR [--k 10]";

fn repo_name(args: &[&str]) -> Result<(PathBuf, String), String> {
    let dir = PathBuf::from(value(args, "--repo").unwrap_or("."));
    let t = RepoTarget::local(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok((t.root, t.name))
}

/// `cerag capture …`.
pub fn capture(args: &[&str]) -> ExitCode {
    let c = Capture::from_env();
    let r = (|| -> Result<(), String> {
        match args {
            ["enable", rest @ ..] => {
                let (_, name) = repo_name(rest)?;
                let by = need(rest, "--by")?;
                let days: u32 = value(rest, "--retention-days")
                    .map_or(Ok(RETENTION_DAYS), str::parse)
                    .map_err(|_| "--retention-days takes a number")?;
                let consent = c.enable(&name, by, days).map_err(|e| e.to_string())?;
                println!(
                    "capture enabled for {name} by {} (sessions kept {} days; disable deletes them all)",
                    consent.by, consent.retention_days
                );
            }
            ["disable", rest @ ..] => {
                let (_, name) = repo_name(rest)?;
                c.disable(&name).map_err(|e| e.to_string())?;
                println!("capture disabled for {name}; every captured session was deleted");
            }
            ["purge", rest @ ..] => {
                let (_, name) = repo_name(rest)?;
                println!("{} sessions past retention deleted", c.purge(&name));
            }
            ["status", rest @ ..] => {
                let (_, name) = repo_name(rest)?;
                match c.consent(&name) {
                    Some(k) => println!(
                        "{name}: enabled by {} at {}, kept {} days; {} sessions",
                        k.by,
                        cerag_git::iso_utc(k.at as i64),
                        k.retention_days,
                        c.sessions(&name).len()
                    ),
                    None => println!("{name}: not enabled"),
                }
            }
            ["event", rest @ ..] => {
                let (_, name) = repo_name(rest)?;
                let kind = need(rest, "--kind")?;
                if !["open", "edit", "query"].contains(&kind) {
                    return Err("--kind is open, edit or query".into());
                }
                let event = Event {
                    at_ms: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as u64),
                    kind: kind.into(),
                    tool: value(rest, "--tool").map(str::to_string),
                    cerag: false,
                    args: value(rest, "--query").map_or(Value::Null, |q| {
                        cerag_tools::capture::redact(&json!({"query": q}))
                    }),
                    results: value(rest, "--results")
                        .map(|r| {
                            r.split(',')
                                .filter(|x| !x.is_empty())
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    path: value(rest, "--path").map(str::to_string),
                };
                // Without consent nothing is written, and the hook still succeeds.
                c.record(&name, value(rest, "--session"), &event)
                    .map_err(|e| e.to_string())?;
            }
            _ => return Err(USAGE.into()),
        }
        Ok(())
    })();
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `cerag shadow …`.
pub fn shadow(args: &[&str]) -> ExitCode {
    let r = match args {
        ["history", rest @ ..] => history(rest),
        ["replay", rest @ ..] => replay(rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// A merged pull request from history.
struct Pr {
    commit: String,
    parent: String,
    number: Option<u64>,
    query: String,
    touched: Vec<String>,
}

/// Merged pull requests on the first-parent history of HEAD, newest first: merge commits ("Merge pull
/// request #N", diffed against their first parent) and squash merges ("… (#N)"). The query is the title
/// and the first paragraph of the description; pull requests touching more than 15 files, or with a
/// title of fewer than four words, are skipped.
fn pull_requests(dir: &Path, tip: &str, n: usize) -> Result<Vec<Pr>, String> {
    let log = git(
        dir,
        &[
            "log",
            "--first-parent",
            "-n",
            &(n * 6).to_string(),
            "--format=%H%x1f%P%x1f%an%x1f%B%x1e",
            tip,
        ],
    )?;
    let pr_no = regex::Regex::new(r"(?:Merge pull request #(\d+)|\(#(\d+)\)\s*$)").expect("valid");
    let mut out = Vec::new();
    for rec in log.split('\u{1e}') {
        let f: Vec<&str> = rec.trim_start_matches('\n').splitn(4, '\u{1f}').collect();
        if f.len() < 4 {
            continue;
        }
        let (commit, parents, author, body) = (f[0].trim(), f[1].trim(), f[2], f[3].trim());
        // Bots (dependency bumps, release automation) are not developers searching.
        if author.contains("[bot]") || author.ends_with("-bot") {
            continue;
        }
        let Some(parent) = parents.split_whitespace().next() else {
            continue;
        };
        let mut lines = body.lines();
        let subject = lines.next().unwrap_or_default();
        let Some(c) = pr_no.captures(subject) else {
            continue;
        };
        let number = c.get(1).or(c.get(2)).and_then(|m| m.as_str().parse().ok());
        let rest: Vec<&str> = lines.collect();
        let (title, description) = if subject.starts_with("Merge pull request") {
            // The title is the first line of the body.
            let mut it = rest.iter().skip_while(|l| l.trim().is_empty());
            let t = it.next().map_or("", |l| l.trim()).to_string();
            let d: Vec<&str> = it
                .skip_while(|l| l.trim().is_empty())
                .take_while(|l| !l.trim().is_empty())
                .copied()
                .collect();
            (t, d.join(" "))
        } else {
            let t = pr_no.replace(subject, "").trim().to_string();
            let d: Vec<&str> = rest
                .iter()
                .skip_while(|l| l.trim().is_empty())
                .take_while(|l| !l.trim().is_empty())
                .copied()
                .collect();
            (t, d.join(" "))
        };
        if title.split_whitespace().count() < 4 {
            continue;
        }
        let diff = git(dir, &["diff", "--name-status", "--no-renames", parent, commit])?;
        let touched: Vec<String> = diff
            .lines()
            .filter_map(|l| {
                // Files the change modified: a file it added did not exist to be found, and a deleted
                // one is not touched after the change.
                let (st, path) = l.split_once('\t')?;
                (st == "M").then(|| path.to_string())
            })
            .collect();
        if touched.is_empty() || touched.len() > 15 {
            continue;
        }
        let query = if description.is_empty() {
            title
        } else {
            format!("{title}\n\n{description}")
        };
        out.push(Pr {
            commit: commit.into(),
            parent: parent.into(),
            number,
            query,
            touched,
        });
        if out.len() >= n {
            break;
        }
    }
    Ok(out)
}

const STOP: &[&str] = &[
    "the", "and", "for", "with", "this", "that", "from", "into", "when", "add", "fix", "use", "make",
    "allow", "support", "update", "remove", "new", "not", "are", "was", "can", "should", "does", "more",
    "now",
];

/// The grep baseline: the query's three rarest-looking words (identifiers first, then the longest
/// words), each searched as literal text ignoring case; files in order of first appearance, taking one
/// file from each word in turn.
fn grep_baseline(engine: &Engine, ctx: &CallContext, query: &str, ref_name: &str, k: usize) -> Vec<String> {
    let title = query.lines().next().unwrap_or(query);
    let mut words: Vec<&str> = title
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .map(|w| w.trim_matches('.'))
        .filter(|w| w.len() >= 4 && !STOP.contains(&w.to_lowercase().as_str()))
        .collect();
    words.sort_by_key(|w| {
        let ident = w.contains('_') || w.contains('.') || w.chars().skip(1).any(char::is_uppercase);
        (!ident, std::cmp::Reverse(w.len()))
    });
    words.dedup();
    let lists: Vec<Vec<String>> = words
        .iter()
        .take(3)
        .map(|w| {
            cerag_tools::call(
                engine,
                cerag_tools::Profile::Full,
                "search",
                &json!({"query": w, "mode": "literal", "ignore_case": true, "limit": 50, "ref": ref_name, "detail": "locations", "max_tokens": 20000}),
                ctx,
            )
            .map(|e| files_of(&e))
            .unwrap_or_default()
        })
        .collect();
    let mut out: Vec<String> = Vec::new();
    for i in 0..50 {
        for l in &lists {
            if let Some(f) = l.get(i)
                && !out.contains(f)
            {
                out.push(f.clone());
            }
        }
        if out.len() >= k {
            break;
        }
    }
    out.truncate(k);
    out
}

fn files_of(e: &cerag_tools::Envelope) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in &e.results {
        let (p, _, _) = citation_span(&i.citation);
        if !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    }
    out
}

fn recall(found: &[String], touched: &[String], k: usize) -> f64 {
    let t: BTreeSet<&String> = touched.iter().collect();
    found.iter().take(k).filter(|f| t.contains(f)).count() as f64 / t.len().max(1) as f64
}

fn profile_layers(p: &str) -> Result<(bool, bool), String> {
    // (dense, rerank)
    match p {
        "B2" => Ok((false, false)),
        "B4" => Ok((true, true)),
        _ => Err(format!("unknown profile {p}: B2 or B4")),
    }
}

/// `cerag shadow history`.
fn history(args: &[&str]) -> Result<(), String> {
    let dir = std::fs::canonicalize(need(args, "--repo")?).map_err(|e| e.to_string())?;
    let out = PathBuf::from(need(args, "--out")?);
    let n: usize = value(args, "--prs")
        .unwrap_or("40")
        .parse()
        .map_err(|_| "--prs takes a number")?;
    let k: usize = value(args, "--k")
        .unwrap_or("10")
        .parse()
        .map_err(|_| "--k takes a number")?;
    let load: usize = value(args, "--load")
        .unwrap_or("0")
        .parse()
        .map_err(|_| "--load takes a number")?;
    let profiles: Vec<&str> = value(args, "--profiles").unwrap_or("B2").split(',').collect();
    let models = profiles.iter().any(|p| profile_layers(p).is_ok_and(|x| x.0));
    for p in &profiles {
        profile_layers(p)?;
    }
    // The default branch's tip, not HEAD: replay checks out older commits.
    let tip = match value(args, "--rev") {
        Some(r) => r.to_string(),
        None => ["origin/HEAD", "origin/main", "origin/master", "main", "master"]
            .iter()
            .find(|r| git(&dir, &["rev-parse", "--verify", "-q", r]).is_ok())
            .map_or_else(|| "HEAD".to_string(), |r| r.to_string()),
    };
    let prs = pull_requests(&dir, &tip, n)?;
    if prs.is_empty() {
        return Err("no merged pull requests with 1 to 15 files and a title of four words or more".into());
    }
    let target = RepoTarget::local(&dir).map_err(|e| e.to_string())?;
    let repo = cerag_git::Repo::open(&dir).map_err(|e| e.to_string())?;
    let idx = open()?;
    let capped = if models { Some(cap(args)?) } else { None };
    let g = capped.as_ref().map(|c| Arc::new(gateway(c.clone())));
    let model = if models {
        Some(embedder(need(args, "--model")?)?.1)
    } else {
        None
    };
    let mut index_usd = 0.0;
    let mut refs = Vec::new();
    for pr in &prs {
        // Partial clones fetch the commit's blobs in one go on checkout.
        git(&dir, &["checkout", "-q", "--force", &pr.parent])?;
        let ref_name = format!("shadow/{}", &pr.commit[..12]);
        let r = cerag_catalog::ingest(
            &repo,
            &idx.store,
            &idx.catalog,
            &cerag_catalog::IngestOptions {
                repo_name: target.name.clone(),
                rev: pr.parent.clone(),
                ref_name: ref_name.clone(),
                config_hash: "cli-defaults".into(),
                isolation: parse_isolation(),
            },
        )
        .map_err(|e| format!("{}: {e}", pr.commit))?;
        if let (Some(g), Some(m), Some(c)) = (&g, &model, &capped) {
            let before = c.spent();
            let (key, _) = cerag_catalog::embed::embed_generation(
                &repo,
                &idx.store,
                &r.generation,
                g,
                m.as_ref(),
                &caller(&target.name, "shadow-index"),
                &opts(),
            )
            .map_err(|e| format!("{}: embedding: {e}", pr.commit))?;
            cerag_catalog::embed::publish(&idx.catalog, &r.generation, &key, &m.info().key(), &ref_name)
                .map_err(|e| e.to_string())?;
            index_usd += c.spent() - before;
        }
        refs.push(ref_name);
        eprintln!("indexed {}", &pr.commit[..12]);
    }
    let mut engine = Engine::new(
        idx,
        cerag_tools::cursor::CursorKey::from_bytes([0; 32]),
        vec![target.clone()],
    );
    engine.capture = None;
    if let Some(w) = value(args, "--symbol-weight") {
        engine.layers.symbol_weight = w.parse().map_err(|_| "--symbol-weight takes a number")?;
    }
    if let (Some(g), Some(m)) = (&g, &model) {
        engine.gateway = g.clone();
        engine.embedders = vec![m.clone()];
    }
    let rr = if models {
        Some(reranker(need(args, "--reranker")?)?)
    } else {
        None
    };
    let ctx = CallContext::default();
    let mut summary = Vec::new();
    let mut load_queries: Vec<(String, String)> = Vec::new();
    for p in &profiles {
        let (dense, rerank) = profile_layers(p)?;
        engine.layers.dense = dense;
        engine.reranker = if rerank { rr.clone() } else { None };
        let mut rows = Vec::new();
        let mut lat = Vec::new();
        let (mut checked, mut valid) = (0u64, 0u64);
        for (pr, ref_name) in prs.iter().zip(&refs) {
            let spent = capped.as_ref().map_or(0.0, |c| c.spent());
            let t = Instant::now();
            let r = cerag_tools::call(
                &engine,
                cerag_tools::Profile::Full,
                "search",
                // Results are ranges, several to a file: ask for more, and compare the first k files.
                &json!({"query": pr.query, "ref": ref_name, "limit": (3 * k).min(50), "detail": "locations", "max_tokens": 20000}),
                &ctx,
            );
            let ms = t.elapsed().as_secs_f64() * 1e3;
            lat.push(ms);
            let (found, cites, route, err) = match &r {
                Ok(e) => (
                    files_of(e),
                    e.results.iter().map(|i| i.citation.clone()).collect::<Vec<_>>(),
                    e.route.as_ref().map(|r| format!("{:?}", r.class).to_lowercase()),
                    None,
                ),
                Err(e) => (Vec::new(), Vec::new(), None, Some(e.message.clone())),
            };
            // Citation validity (REL-010): every citation CERAG returned; the invalid ones are kept.
            let mut invalid: Vec<Value> = Vec::new();
            if !cites.is_empty() {
                let v = cerag_tools::call(
                    &engine,
                    cerag_tools::Profile::Full,
                    "validate",
                    &json!({"text": cites.join("\n"), "ref": ref_name, "max_tokens": 20000}),
                    &ctx,
                );
                if let Ok(v) = v
                    && let Some(cerag_tools::envelope::Data::Status { status }) =
                        v.results.first().map(|i| &i.data)
                {
                    checked += status["checked"].as_u64().unwrap_or(0);
                    valid += status["valid"].as_u64().unwrap_or(0);
                    for it in v.results.iter().skip(1) {
                        if let cerag_tools::envelope::Data::CitationCheck(c) = &it.data
                            && c.status != "valid"
                        {
                            invalid.push(
                                json!({"citation": c.written, "status": c.status, "message": c.message}),
                            );
                        }
                    }
                }
            }
            let base = grep_baseline(&engine, &ctx, &pr.query, ref_name, k);
            if *p == profiles[0] {
                load_queries.push((pr.query.clone(), ref_name.clone()));
            }
            rows.push(json!({
                "query": pr.number.map_or(pr.commit[..12].to_string(), |n| format!("#{n}")),
                "commit": pr.commit, "class": route.clone().unwrap_or_default(),
                "touched": pr.touched.len(),
                "recall_cerag": recall(&found, &pr.touched, k), "recall_grep": recall(&base, &pr.touched, k),
                "hit_cerag": f64::from(found.iter().take(k).any(|f| pr.touched.contains(f))),
                "hit_grep": f64::from(base.iter().take(k).any(|f| pr.touched.contains(f))),
                "latency_ms": ms, "usd": capped.as_ref().map_or(0.0, |c| c.spent()) - spent, "error": err,
                "invalid_citations": invalid,
            }));
        }
        let m =
            |key: &str| rows.iter().filter_map(|r| r[key].as_f64()).sum::<f64>() / rows.len().max(1) as f64;
        let s = json!({
            "profile": p, "repo": need(args, "--repo")?, "prs": rows.len(), "k": k,
            "recall_cerag": m("recall_cerag"), "recall_grep": m("recall_grep"),
            "hit_cerag": m("hit_cerag"), "hit_grep": m("hit_grep"),
            "citations_checked": checked, "citations_valid": valid,
            "latency_ms": {"p50": pct(&lat, 0.5), "p95": pct(&lat, 0.95)},
            "usd_per_query": m("usd"), "index_usd": index_usd,
        });
        println!(
            "  {p}: recall@{k} CERAG {:.3} grep {:.3}  any-touched@{k} {:.3} / {:.3}  citations {valid}/{checked} valid  p95 {:.0} ms",
            m("recall_cerag"),
            m("recall_grep"),
            m("hit_cerag"),
            m("hit_grep"),
            pct(&lat, 0.95)
        );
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
        summary.push(s);
    }
    // Shadow load: the first profile's queries again, on `load` threads at once.
    if load > 0 {
        let (dense, rerank) = profile_layers(profiles[0])?;
        engine.layers.dense = dense;
        engine.reranker = if rerank { rr.clone() } else { None };
        let engine = &engine;
        let started = Instant::now();
        let chunks: Vec<&[(String, String)]> =
            load_queries.chunks(load_queries.len().div_ceil(load)).collect();
        let lat: Vec<f64> = std::thread::scope(|s| {
            let hs: Vec<_> = chunks
                .iter()
                .map(|part| {
                    s.spawn(move || {
                        let ctx = CallContext::default();
                        part.iter()
                            .map(|(q, r)| {
                                let t = Instant::now();
                                let _ = cerag_tools::call(
                                    engine,
                                    cerag_tools::Profile::Full,
                                    "search",
                                    &json!({"query": q, "ref": r, "limit": k}),
                                    &ctx,
                                );
                                t.elapsed().as_secs_f64() * 1e3
                            })
                            .collect::<Vec<f64>>()
                    })
                })
                .collect();
            hs.into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        let secs = started.elapsed().as_secs_f64();
        let s = json!({"profile": profiles[0], "threads": load, "queries": lat.len(),
            "qps": lat.len() as f64 / secs.max(1e-9), "latency_ms": {"p50": pct(&lat, 0.5), "p95": pct(&lat, 0.95)}});
        println!(
            "  load: {} queries on {load} threads, {:.1} qps, p50 {:.0} ms, p95 {:.0} ms",
            lat.len(),
            lat.len() as f64 / secs.max(1e-9),
            pct(&lat, 0.5),
            pct(&lat, 0.95)
        );
        write(
            &out,
            "load.json",
            &serde_json::to_string_pretty(&s).unwrap_or_default(),
        )?;
    }
    if let Some(c) = &capped {
        println!("spent ${:.4} of ${:.2}", c.spent(), c.limit());
    }
    Ok(())
}

/// `cerag shadow replay`: captured sessions of the repository, replayed on today's index.
fn replay(args: &[&str]) -> Result<(), String> {
    let (root, name) = repo_name(args)?;
    let out = PathBuf::from(need(args, "--out")?);
    let k: usize = value(args, "--k")
        .unwrap_or("10")
        .parse()
        .map_err(|_| "--k takes a number")?;
    let c = Capture::from_env();
    let sessions = c.sessions(&name);
    let mut engine = Engine::new(
        open()?,
        cerag_tools::cursor::CursorKey::from_bytes([0; 32]),
        vec![RepoTarget::local(&root).map_err(|e| e.to_string())?],
    );
    // Replaying must not capture itself.
    engine.capture = None;
    let ctx = CallContext::default();
    let mut rows = Vec::new();
    for s in &sessions {
        let events = Capture::read(s);
        for (i, e) in events.iter().enumerate() {
            if e.kind != "query" {
                continue;
            }
            // Files the session went on to open or edit, after this query.
            let touched: Vec<String> = events[i + 1..]
                .iter()
                .filter(|x| x.kind == "open" || x.kind == "edit")
                .filter_map(|x| x.path.clone())
                .fold(Vec::new(), |mut v, p| {
                    if !v.contains(&p) {
                        v.push(p);
                    }
                    v
                });
            if touched.is_empty() {
                continue;
            }
            let query = e.args["query"].as_str().map(str::to_string);
            let now = match (e.cerag, e.tool.as_deref(), &query) {
                // A CERAG call runs again with its own arguments.
                (true, Some(tool), _) => {
                    cerag_tools::call(&engine, cerag_tools::Profile::Full, tool, &e.args, &ctx).ok()
                }
                // Another tool's query goes to CERAG's search.
                (false, _, Some(q)) => cerag_tools::call(
                    &engine,
                    cerag_tools::Profile::Full,
                    "search",
                    &json!({"query": q, "limit": k}),
                    &ctx,
                )
                .ok(),
                _ => None,
            };
            let Some(now) = now else { continue };
            let found = files_of(&now);
            rows.push(json!({
                "session": s.file_stem().and_then(|x| x.to_str()), "tool": e.tool, "cerag_tool": e.cerag,
                "touched": touched.len(),
                "recall_cerag": recall(&found, &touched, k), "recall_recorded": recall(&e.results, &touched, k),
            }));
        }
    }
    let m = |key: &str| rows.iter().filter_map(|r| r[key].as_f64()).sum::<f64>() / rows.len().max(1) as f64;
    let s = json!({"repo": name, "sessions": sessions.len(), "queries": rows.len(), "k": k,
        "recall_cerag": m("recall_cerag"), "recall_recorded": m("recall_recorded")});
    write(
        &out,
        "replay.json",
        &serde_json::to_string_pretty(&s).unwrap_or_default(),
    )?;
    write(
        &out,
        "replay.perquery.jsonl",
        &rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )?;
    println!(
        "{} sessions, {} queries with touched files: recall@{k} CERAG {:.3}, the tool used {:.3}",
        sessions.len(),
        rows.len(),
        m("recall_cerag"),
        m("recall_recorded")
    );
    Ok(())
}
