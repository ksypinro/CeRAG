//! `history`: commits that changed a path or range, blame, syntax-level diffs and co-change (TOOL-020).
//!
//! - `log`: commits that changed the target, following file renames.
//! - `blame`: the last commit per line.
//! - `diff` (BP-16): per commit, which symbols changed and how (added, removed, signature, body,
//!   formatting, renamed, moved). For a symbol id, the symbol's own history across renames and moves.
//!   Old versions are parsed in this process with a time limit, as the live scan parses the work tree.
//! - `cochange` (BP-16): files that change together with the target, over the newest
//!   [`COCHANGE_COMMITS`] commits, following renames and skipping bulk commits (GRA-063).
//!
//! Commit messages and author names are labelled `X`: local mode cannot tell whether their author is
//! inside the organisation.

use super::{parse, target};
use crate::common::{Common, Finish, Page, cite, finish, overhead, resume};
use crate::engine::COCHANGE_COMMITS;
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, ErrorCode, Item, ToolError};
use crate::schema::{common, enumeration, integer, object, string};
use crate::text::visible;
use cerag_core::trust::TrustClass;
use serde::Deserialize;
use serde_json::Value;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        (
            "target",
            string("Path, range, citation or symbol id; empty: whole repository."),
        ),
        (
            "mode",
            enumeration("Mode.", &["log", "blame", "diff", "cochange"], "log"),
        ),
        ("since", string("Date, e.g. 2 weeks ago.")),
        ("until", string("Date.")),
        ("limit", integer("Commits.", 1, 100, 20)),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "history",
        title: "See how code changed",
        description: "Commits that changed a file, range or symbol, following renames (log); last commit per line (blame); symbol changes (diff); co-changed files (cochange). Use it to learn why code changed. Example: {\"target\": \"src/a.rs:1-30\", \"mode\": \"blame\"}",
        input: object(props, &[]),
        core: true,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    target: String,
    #[serde(default = "log")]
    mode: String,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default = "twenty")]
    limit: usize,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn log() -> String {
    "log".into()
}

fn twenty() -> usize {
    20
}

/// Most lines blamed in one call.
const BLAME_MAX_LINES: u32 = 2_000;

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let Some(repo) = r.view.repo() else {
        return Err(ToolError::new(
            ErrorCode::Unavailable,
            "history needs a Git repository; this directory is not one",
        )
        .with_scope(r.scope));
    };
    let commit = match r
        .view
        .commit()
        .map(str::to_string)
        .or_else(|| r.scope.commit.clone())
    {
        Some(c) => c,
        None => {
            return Err(
                ToolError::new(ErrorCode::Unavailable, "the repository has no commits yet")
                    .with_scope(r.scope),
            );
        }
    };
    let mut notes = Vec::new();
    if r.scope.served_by != crate::envelope::ServedBy::Generation {
        notes.push(
            "history covers commits only; uncommitted changes in the working tree are not attributed".into(),
        );
    }
    let target = if a.target.trim().is_empty() {
        None
    } else {
        match target::resolve(&r.view, "target", &a.target) {
            Ok(t) => Some(t),
            Err(e) => return Err(e.with_scope(r.scope)),
        }
    };
    let (cap, cap_note) = a.common.cap();
    notes.extend(cap_note);
    let offset = resume(
        engine,
        "history",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let mut page = Page::new(cap, 500, overhead(&r.scope, &r.notes, ctx), ctx.family);
    let short = |c: &str| c.chars().take(7).collect::<String>();
    let items: Vec<Item> = match a.mode.as_str() {
        "blame" => {
            let Some(t) = &target else {
                return Err(
                    ToolError::param("target", "blame needs a file or a range", &[]).with_scope(r.scope)
                );
            };
            let lines = r
                .view
                .line_count(&t.file.path)
                .map_err(ToolError::internal)?
                .unwrap_or(0);
            if lines == 0 {
                return Err(ToolError::new(
                    ErrorCode::Unavailable,
                    "the file's content is not readable, so it cannot be blamed",
                )
                .with_scope(r.scope));
            }
            let (s, mut e) = t.range.unwrap_or((1, lines));
            e = e.min(lines);
            if e - s + 1 > BLAME_MAX_LINES {
                e = s + BLAME_MAX_LINES - 1;
                notes.push(format!(
                    "blame is limited to {BLAME_MAX_LINES} lines per call; pass a range for the rest"
                ));
            }
            let ranges = repo.blame(&commit, &t.file.path, s, e).map_err(|err| {
                ToolError::new(
                    ErrorCode::Unavailable,
                    format!("blame failed: {}", visible(&err.message)),
                )
            })?;
            ranges
                .into_iter()
                .map(|b| Item {
                    citation: cite(&t.file.path, b.start_line, b.end_line, &short(&b.commit)),
                    id: None,
                    trust: TrustClass::External,
                    class: Vec::new(),
                    data: Data::Blame {
                        path: visible(&b.path),
                        start_line: b.start_line,
                        end_line: b.end_line,
                        commit: b.commit,
                        author: visible(&b.author),
                        date: cerag_git::iso_utc(b.time),
                        subject: visible(&b.summary),
                    },
                    score: None,
                    reason: None,
                    project: None,
                    licence: None,
                })
                .collect()
        }
        "diff" => {
            let Some(t) = &target else {
                return Err(
                    ToolError::param("target", "diff needs a file or a symbol id", &[]).with_scope(r.scope),
                );
            };
            let want = offset as usize + a.limit + 1;
            if t.symbol.is_none() && t.range.is_some() {
                notes.push(
                    "diff lists every symbol change in the file; pass a symbol id for one symbol".into(),
                );
            }
            let key = format!(
                "{commit}\0{}\0{}\0{want}",
                t.file.path,
                t.symbol.as_ref().map(|s| s.0.as_str()).unwrap_or("")
            );
            let compute = || -> Result<Vec<Item>, ToolError> {
                let mut out = Vec::new();
                if let Some((handle, _)) = &t.symbol {
                    let q = crate::common::parse_symbol_id(handle)
                        .map(|(_, q, _)| q.to_string())
                        .unwrap_or_default();
                    let ev = cerag_history::symbol_history(
                        repo,
                        &commit,
                        &t.file.path,
                        &q,
                        want,
                        DIFF_COMMITS,
                        &parse_blob,
                    )
                    .map_err(|e| {
                        ToolError::new(ErrorCode::Unavailable, format!("history failed: {}", visible(&e)))
                    })?;
                    for e in ev {
                        let (change, from) = change_parts(&e.change);
                        out.push(change_item(
                            &e.commit,
                            &e.author,
                            e.time,
                            &e.subject,
                            &e.path,
                            &e.qualified,
                            change,
                            from,
                            0,
                        ));
                    }
                } else {
                    let ev = cerag_history::file_history(
                        repo,
                        &commit,
                        &t.file.path,
                        want.min(DIFF_COMMITS),
                        &parse_blob,
                    )
                    .map_err(|e| {
                        ToolError::new(ErrorCode::Unavailable, format!("history failed: {}", visible(&e)))
                    })?;
                    for e in ev {
                        if e.changes.is_empty() {
                            out.push(change_item(
                                &e.commit, &e.author, e.time, &e.subject, &e.path, "", "lines", None, 0,
                            ));
                        }
                        for c in &e.changes {
                            let (change, from) = change_parts(&c.change);
                            out.push(change_item(
                                &e.commit,
                                &e.author,
                                e.time,
                                &e.subject,
                                &e.path,
                                &c.qualified,
                                change,
                                from,
                                c.line,
                            ));
                        }
                    }
                }
                Ok(out)
            };
            match engine.diff_cached(key, compute) {
                Ok(v) => v.as_ref().clone(),
                Err(e) => return Err(e.with_scope(r.scope)),
            }
        }
        "cochange" => {
            let Some(t) = &target else {
                return Err(ToolError::param("target", "cochange needs a file", &[]).with_scope(r.scope));
            };
            let co = engine.cochange(repo, &commit).map_err(|e| {
                ToolError::new(ErrorCode::Unavailable, format!("history failed: {}", visible(&e)))
            })?;
            let own = co.changes_of(&t.file.path);
            notes.push(format!(
                "mined {} commits (at most {COCHANGE_COMMITS}); {} bulk commits of more than {} files were skipped; the target changed in {own} of them",
                co.commits,
                co.bulk_skipped,
                cerag_history::cochange::DEFAULT_BULK
            ));
            if own < 2 {
                notes.push("too few commits changed the target to say what changes with it".into());
            }
            co.coupled(&t.file.path, 2)
                .into_iter()
                .map(|c| {
                    let classes = r
                        .view
                        .file(&c.path)
                        .ok()
                        .flatten()
                        .map(|f| f.classes)
                        .unwrap_or(0);
                    let mut it = crate::common::item(
                        &r.view,
                        &c.path,
                        classes,
                        Data::CoChange {
                            path: visible(&c.path),
                            support: c.support,
                            confidence: (c.confidence * 1000.0).round() / 1000.0,
                            last_commit: c.last_commit.clone(),
                        },
                        0,
                        0,
                        Some((c.confidence * 100.0).round() / 100.0),
                        None,
                    );
                    it.citation = cite(&c.path, 0, 0, &short(&c.last_commit));
                    it
                })
                .collect()
        }
        _ => {
            let path = target.as_ref().map(|t| t.file.path.clone());
            if target.as_ref().is_some_and(|t| t.range.is_some()) {
                notes.push(
                    "log lists commits that changed the file; use mode `blame` for a line range".into(),
                );
            }
            let q = cerag_git::LogQuery {
                path: path.as_deref(),
                follow: path.is_some(),
                max: (offset as usize + a.limit + 1).min(1_000),
                since: a.since.as_deref().filter(|s| !s.is_empty()),
                until: a.until.as_deref().filter(|s| !s.is_empty()),
            };
            let log = repo.log(&commit, &q).map_err(|err| {
                ToolError::param("since", format!("history failed: {}", visible(&err.message)), &[])
            })?;
            log.into_iter()
                .map(|c| Item {
                    citation: if c.path.is_empty() {
                        short(&c.id)
                    } else {
                        cite(&c.path, 0, 0, &short(&c.id))
                    },
                    id: None,
                    trust: TrustClass::External,
                    class: Vec::new(),
                    data: Data::Commit {
                        id: c.id,
                        author: visible(&c.author),
                        date: cerag_git::iso_utc(c.time),
                        subject: visible(&c.subject),
                        path: visible(&c.path),
                    },
                    score: None,
                    reason: None,
                    project: None,
                    licence: None,
                })
                .collect()
        }
    };
    let items = match r.view.gate() {
        Some(gate) => held_to(engine, repo, gate, &r.view, items, &mut notes),
        None => items,
    };
    if matches!(a.mode.as_str(), "diff" | "cochange") && (a.since.is_some() || a.until.is_some()) {
        notes.push("`since` and `until` apply to log and blame only".into());
    }
    let mut total = items.len() as u64;
    if a.mode == "log" && total > offset + a.limit as u64 {
        // One extra commit was read to know there are more; the exact count is not computed.
        total = offset + a.limit as u64 + 1;
    }
    if items.is_empty() {
        notes.push(if a.mode == "cochange" {
            "no file changed together with the target in at least two commits".into()
        } else if a.since.is_some() || a.until.is_some() {
            "no commits in that date range; widen `since` or `until`".into()
        } else {
            "no commits changed the target".into()
        });
    }
    for it in items
        .into_iter()
        .skip(offset as usize)
        .take(if a.mode == "blame" { usize::MAX } else { a.limit })
    {
        if !page.push(it) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("history", raw, offset, total).notes(notes),
    ))
}

/// Commits a `diff` call reads at most.
const DIFF_COMMITS: usize = 300;

/// Parses an old version of a file in this process, with a time limit.
pub(super) fn parse_blob(path: &str, bytes: &[u8]) -> Option<cerag_facts::FactSegment> {
    let reg = cerag_parse::Registry::builtin();
    let lang = reg.detect(path, Some(bytes), &cerag_parse::Overrides::default())?;
    let opts = cerag_parse::ExtractOptions {
        timeout: std::time::Duration::from_secs(2),
        occurrences: false,
        ..cerag_parse::ExtractOptions::default()
    };
    cerag_parse::extract_text(lang, bytes, &opts).ok()
}

fn change_parts(c: &cerag_history::Change) -> (&'static str, Option<String>) {
    match c {
        cerag_history::Change::Renamed { from } | cerag_history::Change::Moved { from } => {
            (c.name(), Some(visible(from)))
        }
        _ => (c.name(), None),
    }
}

#[allow(clippy::too_many_arguments)]
fn change_item(
    commit: &str,
    author: &str,
    time: i64,
    subject: &str,
    path: &str,
    symbol: &str,
    change: &str,
    from: Option<String>,
    line: u32,
) -> Item {
    Item {
        citation: cite(path, line, line, &commit.chars().take(7).collect::<String>()),
        id: None,
        trust: TrustClass::External,
        class: Vec::new(),
        data: Data::SymbolChange {
            commit: commit.to_string(),
            author: visible(author),
            date: cerag_git::iso_utc(time),
            subject: visible(subject),
            path: visible(path),
            symbol: visible(symbol),
            change: change.to_string(),
            from,
            line,
        },
        score: None,
        reason: None,
        project: None,
        licence: None,
    }
}

/// History for a caller held to path-level rules (SEC-025): commits that changed any path they may not
/// read are left out (log, diff), or shown as withheld (blame lines keep their range, nothing else), and
/// co-changed files they may not read are left out.
fn held_to(
    engine: &Engine,
    repo: &cerag_git::Repo,
    gate: &cerag_authz::Audience,
    view: &crate::view::View<'_>,
    items: Vec<Item>,
    notes: &mut Vec<String>,
) -> Vec<Item> {
    let before = items.len();
    let mut redacted = false;
    let out: Vec<Item> = items
        .into_iter()
        .filter_map(|mut it| {
            let keep = match &mut it.data {
                Data::Commit { id, path, .. } => {
                    engine.commit_visible(repo, gate, id) && (path.is_empty() || view.allows(path))
                }
                Data::SymbolChange { commit, path, .. } => {
                    engine.commit_visible(repo, gate, commit) && view.allows(path)
                }
                Data::CoChange { path, .. } => view.allows(path),
                Data::Blame {
                    commit,
                    author,
                    date,
                    subject,
                    path,
                    ..
                } => {
                    if !engine.commit_visible(repo, gate, commit) || !view.allows(path) {
                        *commit = "withheld".into();
                        author.clear();
                        date.clear();
                        subject.clear();
                        redacted = true;
                        let cited = it.citation.split('@').next().unwrap_or_default().to_string();
                        *path = cited.split(':').next().unwrap_or_default().to_string();
                        it.citation = cited;
                    }
                    true
                }
                _ => true,
            };
            keep.then_some(it)
        })
        .collect();
    if out.len() < before || redacted {
        notes.push("commits that also changed paths you may not read are withheld".into());
    }
    out
}
