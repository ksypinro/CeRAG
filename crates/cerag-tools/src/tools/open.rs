//! `open`: read source with line numbers and a citation (TOOL-010, TOOL-020).

use super::{parse, target};
use crate::common::{Common, Finish, Page, SNIPPET_MAX_LINES, finish, item, overhead, resume, snippet};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Detail, Elided, Envelope, ToolError};
use crate::schema::{boolean, common, detail, integer, object, string};
use crate::text::visible;
use crate::tokens;
use cerag_catalog::Rendered;
use serde::Deserialize;
use serde_json::Value;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        (
            "target",
            string("path, path:LINE, path:START-END, a citation, or a symbol id."),
        ),
        (
            "context_lines",
            integer("Extra lines around the target.", 0, 200, 0),
        ),
        ("elide", boolean("Only the start and end of long ranges.")),
        ("anchors", boolean("LINE#HASH| per line, for anchored edits.")),
        ("goal", string("Prunes unrelated lines.")),
        ("detail", detail()),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "open",
        title: "Read source",
        description: "Returns file content with line numbers and a citation, secrets redacted, for a path, range, citation or symbol id; pages long files. Use it to read code found by search or outline. Example: {\"target\": \"src/a.rs:40-80\"}",
        input: object(props, &["target"]),
        core: true,
    }
}

#[derive(Deserialize)]
struct Args {
    target: String,
    #[serde(default)]
    context_lines: u32,
    #[serde(default)]
    elide: bool,
    #[serde(default)]
    anchors: bool,
    #[serde(default)]
    goal: Option<String>,
    #[serde(default)]
    detail: Detail,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let t = match target::resolve(&r.view, "target", &a.target) {
        Ok(t) => t,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    let path = t.file.path.clone();
    let mut notes = Vec::new();
    if let Some(l) = &t.other_label {
        notes.push(format!(
            "the citation names `{l}`, which is not this scope; showing the file as it is in this scope"
        ));
    }
    let total = r.view.line_count(&path).map_err(ToolError::internal)?;
    let (cap, cap_note) = a.common.cap();
    notes.extend(cap_note);
    let over = overhead(&r.scope, &r.notes, ctx);
    let mut page = Page::new(cap, 1, over, ctx.family);
    let id = t.symbol.as_ref().map(|(id, _)| id.clone());
    let Some(total) = total else {
        // Not readable: say why.
        let data = match r.view.render(&path, None).map_err(ToolError::internal)? {
            Rendered::Withheld(w) => Data::Withheld {
                path: visible(&path),
                reason: w.to_string(),
            },
            _ => Data::Withheld {
                path: visible(&path),
                reason: "content withheld: the file was not read".into(),
            },
        };
        page.push(item(&r.view, &path, t.file.classes, data, 0, 0, None, None));
        return Ok(finish(
            engine,
            ctx,
            r,
            page,
            Finish::items("open", raw, 0, 1).notes(notes),
        ));
    };
    if total == 0 {
        notes.push("the file is empty".into());
        page.push(item(
            &r.view,
            &path,
            t.file.classes,
            Data::Location {
                path: visible(&path),
                start_line: 0,
                end_line: 0,
            },
            0,
            0,
            None,
            None,
        ));
        return Ok(finish(
            engine,
            ctx,
            r,
            page,
            Finish::items("open", raw, 0, 1).notes(notes),
        ));
    }
    let (mut start, mut end) = t.range.unwrap_or((1, total));
    if start > total {
        return Err(ToolError::param(
            "target",
            format!("the file has {total} lines; the range starts after the end"),
            &[],
        )
        .with_scope(r.scope));
    }
    start = start.saturating_sub(a.context_lines).max(1);
    end = (end + a.context_lines).min(total);

    if a.detail == Detail::Locations {
        let mut it = item(
            &r.view,
            &path,
            t.file.classes,
            Data::Location {
                path: visible(&path),
                start_line: start,
                end_line: end,
            },
            start,
            end,
            None,
            None,
        );
        it.id = id;
        page.push(it);
        return Ok(finish(
            engine,
            ctx,
            r,
            page,
            Finish::items("open", raw, 0, 1).notes(notes),
        ));
    }
    if a.elide && end - start + 1 > SNIPPET_MAX_LINES {
        // Head and tail of the range.
        let head_end = start + 9;
        let tail_start = end - 4;
        let data = snippet(&r.view, &path, start, end, &[], Detail::Full)?;
        let data = match data {
            Data::Snippet {
                path: p,
                text,
                total_lines,
                ..
            } => {
                let lines: Vec<&str> = text.split('\n').collect();
                let head = &lines[..(head_end - start + 1) as usize];
                let tail = &lines[(tail_start - start) as usize..];
                Data::Snippet {
                    path: p,
                    start_line: start,
                    end_line: end,
                    match_lines: Vec::new(),
                    elided: vec![Elided {
                        start_line: head_end + 1,
                        end_line: tail_start - 1,
                    }],
                    text: [head, tail].concat().join("\n"),
                    total_lines,
                }
            }
            other => other,
        };
        let mut it = item(&r.view, &path, t.file.classes, data, start, end, None, None);
        it.id = id;
        page.push(it);
        return Ok(finish(
            engine,
            ctx,
            r,
            page,
            Finish::items("open", raw, 0, 1).notes(notes),
        ));
    }

    // Goal-aware pruning (TOOL-065): on a first page of a long range, lines unrelated to the goal become
    // elided regions with their line numbers. Ablation-gated: off unless the gate turned it on.
    if let Some(goal) = a.goal.as_deref().filter(|g| !g.trim().is_empty())
        && a.cursor.is_none()
        && (end - start + 1) as usize >= crate::prune::MIN_LINES
    {
        if !engine.layers.pruning {
            notes.push("goal-aware pruning is off in this profile; the range is not pruned".into());
        } else if let Data::Snippet {
            path: p,
            text,
            total_lines,
            ..
        } = snippet(&r.view, &path, start, end, &[], Detail::Full)?
        {
            let lines: Vec<&str> = text.split('\n').collect();
            let keep = crate::prune::spans(&lines, start, goal);
            let mut kept_text = Vec::new();
            let mut elided = Vec::new();
            let mut prev = start - 1;
            for (a, b) in &keep {
                if *a > prev + 1 {
                    elided.push(Elided {
                        start_line: prev + 1,
                        end_line: a - 1,
                    });
                }
                kept_text.extend_from_slice(&lines[(a - start) as usize..=(b - start) as usize]);
                prev = *b;
            }
            if prev < end {
                elided.push(Elided {
                    start_line: prev + 1,
                    end_line: end,
                });
            }
            let pruned: u32 = elided.iter().map(|e| e.end_line - e.start_line + 1).sum();
            if pruned > 0 {
                notes.push(format!(
                    "pruned {pruned} of {} lines unrelated to the goal; `open` without `goal` returns them",
                    end - start + 1
                ));
            }
            let data = Data::Snippet {
                path: p,
                start_line: start,
                end_line: end,
                match_lines: Vec::new(),
                elided,
                text: kept_text.join("\n"),
                total_lines,
            };
            let mut it = item(&r.view, &path, t.file.classes, data, start, end, None, None);
            it.id = id;
            page.push(it);
            return Ok(finish(
                engine,
                ctx,
                r,
                page,
                Finish::items("open", raw, 0, 1).notes(notes),
            ));
        }
    }

    // Pages are counted in lines: the cursor resumes after the last line returned.
    let range_lines = (end - start + 1) as u64;
    let offset = resume(engine, "open", raw, a.cursor.as_deref(), &r.view.generation_id())?;
    if offset >= range_lines {
        return Err(
            ToolError::param("cursor", "the cursor is past the end of the range", &[]).with_scope(r.scope),
        );
    }
    let from = start + offset as u32;
    let data = snippet(&r.view, &path, from, end, &[], Detail::Full)?;
    let (data, shown) = match data {
        Data::Snippet {
            path: p,
            text,
            total_lines,
            ..
        } => {
            let budget = cap.saturating_sub(over + 120);
            let mut kept = Vec::new();
            let mut used = 0u64;
            for line in text.split('\n') {
                let c = tokens::estimate(line, ctx.family) + 2;
                if used + c > budget && !kept.is_empty() {
                    break;
                }
                used += c;
                kept.push(line);
            }
            let last = from + kept.len() as u32 - 1;
            // Anchors hash the text as served: a line whose secret was redacted gets an anchor that
            // will not match the file, so an edit there is refused rather than misplaced.
            let text = if a.anchors {
                kept.iter()
                    .enumerate()
                    .map(|(i, l)| format!("{}#{}|{l}", from + i as u32, cerag_core::anchor::hash(l)))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                kept.join("\n")
            };
            (
                Data::Snippet {
                    path: p,
                    start_line: from,
                    end_line: last,
                    match_lines: Vec::new(),
                    elided: Vec::new(),
                    text,
                    total_lines,
                },
                kept.len() as u64,
            )
        }
        other => (other, range_lines - offset),
    };
    let (s, e) = match &data {
        Data::Snippet {
            start_line, end_line, ..
        } => (*start_line, *end_line),
        _ => (from, end),
    };
    let mut it = item(&r.view, &path, t.file.classes, data, s, e, None, None);
    it.id = id;
    page.push(it);
    let mut f = Finish::items("open", raw, offset, range_lines).notes(notes);
    f.advance = Some(shown);
    f.unit = "lines";
    Ok(finish(engine, ctx, r, page, f))
}
