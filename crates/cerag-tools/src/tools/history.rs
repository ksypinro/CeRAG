//! `history`: commits that changed a path or range, and blame (TOOL-020, modes `log` and `blame`).
//!
//! Commit messages and author names are labelled `X`: local mode cannot tell whether their author is
//! inside the organisation. Rename-aware history of symbols, diffs and co-change arrive with the history
//! graph (BP-16).

use super::{parse, target};
use crate::common::{Common, Finish, Page, cite, finish, overhead, resume};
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
            enumeration(
                "Commits that changed it, or last commit per line.",
                &["log", "blame"],
                "log",
            ),
        ),
        ("since", string("Date, e.g. 2026-01-31 or 2 weeks ago.")),
        ("until", string("Date.")),
        ("limit", integer("Commits.", 1, 100, 20)),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "history",
        title: "See how code changed",
        description: "Lists commits that changed a file, range or symbol, following renames (log), or who last \
changed each line (blame), with ids, authors, dates and subjects. Use it to learn why code changed or who \
owns it; use open for current content. Example: {\"target\": \"src/a.rs:1-30\", \"mode\": \"blame\"}",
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
                })
                .collect()
        }
    };
    let mut total = items.len() as u64;
    if a.mode != "blame" && total > offset + a.limit as u64 {
        // One extra commit was read to know there are more; the exact count is not computed.
        total = offset + a.limit as u64 + 1;
    }
    if items.is_empty() {
        notes.push(if a.since.is_some() || a.until.is_some() {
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
