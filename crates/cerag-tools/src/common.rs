//! Pieces every tool shares: common arguments, citations, trust labels, snippets, token-capped pages
//! and the final envelope.

use crate::engine::{CallContext, Engine, Resolved};
use crate::envelope::{Data, Elided, Envelope, Item, Route, Scope, ToolError, round_score};
use crate::text::visible;
use crate::tokens::{self, DEFAULT_CAP, MAX_CAP};
use crate::view::View;
use cerag_catalog::Rendered;
use cerag_core::trust::TrustClass;
use schemars::JsonSchema;
use serde::Deserialize;

/// Arguments every tool accepts.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct Common {
    /// Repository name or root path. Default: the server's repository.
    #[serde(default)]
    pub repo: Option<String>,
    /// Ref to read, such as `HEAD`. Default: the working-tree overlay if there is one, else `HEAD`.
    #[serde(default, rename = "ref")]
    pub ref_name: Option<String>,
    /// Return an error instead of results when the index is behind the repository.
    #[serde(default)]
    pub require_fresh: bool,
    /// Token cap for this result (default 4000, at most 20000).
    #[serde(default)]
    pub max_tokens: Option<u64>,
}

impl Common {
    /// The token cap and a note if it was lowered.
    pub fn cap(&self) -> (u64, Option<String>) {
        match self.max_tokens {
            None => (DEFAULT_CAP, None),
            Some(n) if n > MAX_CAP => (MAX_CAP, Some(format!("max_tokens is capped at {MAX_CAP}"))),
            Some(n) => (n.max(200), None),
        }
    }
}

/// A compact citation: `path:start-end@commit`, or `path@commit` for a whole file (TOOL-005).
pub fn cite(path: &str, start: u32, end: u32, label: &str) -> String {
    let p = visible(path);
    match (start, end) {
        (0, _) => format!("{p}@{label}"),
        (s, e) if s == e => format!("{p}:{s}@{label}"),
        (s, e) => format!("{p}:{s}-{e}@{label}"),
    }
}

/// Trust class of a file's content in local mode (TOOL-008). Vendored code is third-party (`D`).
/// Everything else is `R2`: local mode cannot establish that the content passed review, which needs the
/// code host's rules (BP-23, BP-24).
pub fn trust_for(classes: u32) -> TrustClass {
    if classes & cerag_classify::class::VENDORED != 0 {
        TrustClass::ThirdParty
    } else {
        TrustClass::UnreviewedRepo
    }
}

/// A stable symbol handle: `path#qualified`, with `~N` for the N-th symbol of that name in the file
/// (N from 2), accepted verbatim by `open` and `symbol` (TOOL-005).
pub fn symbol_id(path: &str, qualified: &str, nth: usize) -> String {
    if nth <= 1 {
        format!("{path}#{qualified}")
    } else {
        format!("{path}#{qualified}~{nth}")
    }
}

/// Splits a symbol handle into path, qualified name and occurrence.
pub fn parse_symbol_id(id: &str) -> Option<(&str, &str, usize)> {
    let (path, rest) = id.rsplit_once('#')?;
    if path.is_empty() || rest.is_empty() {
        return None;
    }
    match rest.rsplit_once('~') {
        Some((q, n)) if n.parse::<usize>().is_ok_and(|n| n >= 2) => Some((path, q, n.parse().ok()?)),
        _ => Some((path, rest, 1)),
    }
}

/// Lines of context kept around each matched line in an elided snippet.
pub const SNIPPET_CONTEXT: u32 = 2;
/// Snippets longer than this are elided around their matches.
pub const SNIPPET_MAX_LINES: u32 = 16;

/// Builds the data of a range: a location, a snippet (elided around `match_lines` when long), or the
/// whole range (TOOL-004, TOOL-010).
pub fn snippet(
    view: &View<'_>,
    path: &str,
    start: u32,
    end: u32,
    match_lines: &[u32],
    detail: crate::envelope::Detail,
) -> Result<Data, ToolError> {
    use crate::envelope::Detail;
    if detail == Detail::Locations || start == 0 {
        return Ok(Data::Location {
            path: visible(path),
            start_line: start,
            end_line: end,
        });
    }
    let total = view.line_count(path).map_err(ToolError::internal)?.unwrap_or(0);
    let end = end.min(total.max(start));
    let keep: Vec<(u32, u32)> = if detail == Detail::Full || end - start < SNIPPET_MAX_LINES {
        vec![(start, end)]
    } else {
        // The first line (the signature, for expanded symbols) and context around each match.
        let mut spans = vec![(start, start)];
        for &m in match_lines {
            spans.push((
                m.saturating_sub(SNIPPET_CONTEXT).max(start),
                (m + SNIPPET_CONTEXT).min(end),
            ));
        }
        spans.sort();
        let mut merged: Vec<(u32, u32)> = Vec::new();
        for (a, b) in spans {
            match merged.last_mut() {
                Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        merged
    };
    let mut text = Vec::new();
    let mut elided = Vec::new();
    let mut prev_end = start - 1;
    for (a, b) in &keep {
        if *a > prev_end + 1 {
            elided.push(Elided {
                start_line: prev_end + 1,
                end_line: a - 1,
            });
        }
        match view
            .render(path, Some((*a as usize, *b as usize)))
            .map_err(ToolError::internal)?
        {
            Rendered::Text(t) => text.push(t.strip_suffix('\n').unwrap_or(&t).to_string()),
            Rendered::Withheld(w) => {
                return Ok(Data::Withheld {
                    path: visible(path),
                    reason: w.to_string(),
                });
            }
            Rendered::Missing => {
                return Ok(Data::Location {
                    path: visible(path),
                    start_line: start,
                    end_line: end,
                });
            }
        }
        prev_end = *b;
    }
    if prev_end < end {
        elided.push(Elided {
            start_line: prev_end + 1,
            end_line: end,
        });
    }
    Ok(Data::Snippet {
        path: visible(path),
        start_line: start,
        end_line: end,
        match_lines: match_lines.to_vec(),
        elided,
        text: text.join("\n"),
        total_lines: total,
    })
}

/// A labelled result for a file range.
#[allow(clippy::too_many_arguments)]
pub fn item(
    view: &View<'_>,
    path: &str,
    classes: u32,
    data: Data,
    start: u32,
    end: u32,
    score: Option<f64>,
    reason: Option<String>,
) -> Item {
    Item {
        citation: cite(path, start, end, &view.cite_label()),
        trust: trust_for(classes),
        class: View::class_names(classes),
        data,
        score: score.map(round_score),
        reason,
        id: None,
        project: None,
        licence: None,
    }
}

/// Results that fit the token cap and the item limit.
#[derive(Debug)]
pub struct Page {
    cap: u64,
    used: u64,
    limit: usize,
    family: crate::tokens::ModelFamily,
    /// Items kept.
    pub items: Vec<Item>,
    /// Stopped by the cap or the limit.
    pub full: bool,
}

impl Page {
    /// A page with `cap` tokens and room for `limit` items. `overhead` is the envelope without items.
    pub fn new(cap: u64, limit: usize, overhead: u64, family: crate::tokens::ModelFamily) -> Self {
        Self {
            cap,
            used: overhead,
            limit,
            family,
            items: Vec::new(),
            full: false,
        }
    }

    /// Tokens of an item as serialised.
    pub fn cost(&self, item: &Item) -> u64 {
        tokens::estimate(&serde_json::to_string(item).unwrap_or_default(), self.family) + 1
    }

    /// Adds an item if it fits. The first item is always taken, shrunk to fit if needed.
    pub fn push(&mut self, mut item: Item) -> bool {
        if self.full || self.items.len() >= self.limit {
            self.full = true;
            return false;
        }
        let mut cost = self.cost(&item);
        if self.used + cost > self.cap {
            if !self.items.is_empty() {
                self.full = true;
                return false;
            }
            shrink(&mut item, self.cap.saturating_sub(self.used), self.family);
            cost = self.cost(&item);
        }
        self.used += cost;
        self.items.push(item);
        true
    }

    /// Tokens used so far, overhead included.
    pub fn used(&self) -> u64 {
        self.used
    }
}

/// Cuts a snippet's text from the end, marking the cut lines as elided, until the item fits `budget`.
fn shrink(item: &mut Item, budget: u64, family: crate::tokens::ModelFamily) {
    if matches!(
        item.data,
        Data::Build { .. } | Data::Test { history: Some(_), .. }
    ) {
        while tokens::estimate(&serde_json::to_string(item).unwrap_or_default(), family) > budget {
            match &mut item.data {
                Data::Build { failing_tests, .. } if !failing_tests.is_empty() => {
                    failing_tests.truncate(failing_tests.len() / 2);
                }
                Data::Build {
                    failure_excerpt: Some(text),
                    ..
                } if text.len() > 128 => {
                    text.truncate(text.floor_char_boundary(text.len() / 2));
                    text.push_str(" …");
                }
                Data::Test { history: Some(h), .. } if !h.results.is_empty() => {
                    h.results.pop();
                }
                _ => break,
            }
        }
        return;
    }
    if let Data::Artefact { text, truncated, .. } = &mut item.data {
        let fixed =
            tokens::estimate(&serde_json::to_string(&item.citation).unwrap_or_default(), family) + 160;
        let mut lines: Vec<&str> = text.split('\n').collect();
        let before = lines.len();
        while lines.len() > 1 && fixed + tokens::estimate(&lines.join("\n"), family) > budget {
            lines.pop();
        }
        if lines.len() < before {
            *text = lines.join("\n");
            *truncated = true;
        }
        return;
    }
    let Data::Snippet {
        text,
        elided,
        end_line,
        ..
    } = &mut item.data
    else {
        return;
    };
    let mut lines: Vec<&str> = text.split('\n').collect();
    let mut cut = 0u32;
    let fixed = tokens::estimate(&serde_json::to_string(&item.citation).unwrap_or_default(), family) + 120;
    while lines.len() > 1 && fixed + tokens::estimate(&lines.join("\n"), family) > budget {
        lines.pop();
        cut += 1;
    }
    if cut == 0 {
        return;
    }
    let new_text = lines.join("\n");
    // Lines are dropped from the end of the last kept span.
    let last = *end_line;
    let first_cut = last + 1 - cut;
    elided.retain(|e| e.end_line < first_cut);
    elided.push(Elided {
        start_line: first_cut,
        end_line: last,
    });
    *text = new_text;
}

/// Hash of the arguments a cursor binds to: everything except `cursor` and `max_tokens`.
pub fn args_hash(args: &serde_json::Value) -> String {
    let mut a = args.clone();
    if let Some(o) = a.as_object_mut() {
        o.remove("cursor");
        o.remove("max_tokens");
    }
    let h = blake3::hash(serde_json::to_string(&a).unwrap_or_default().as_bytes());
    h.to_hex()[..16].to_string()
}

/// The offset a cursor resumes at, or 0.
pub fn resume(
    engine: &Engine,
    tool: &str,
    args: &serde_json::Value,
    cursor: Option<&str>,
    generation: &str,
) -> Result<u64, ToolError> {
    match cursor {
        None | Some("") => Ok(0),
        Some(c) => engine
            .cursor_key
            .verify(c, tool, &args_hash(args), generation, engine.clock.now())
            .map(|s| s.offset)
            .map_err(|e| ToolError::param("cursor", e.to_string(), &[])),
    }
}

/// Tokens of the envelope without results: the page's starting overhead.
pub fn overhead(scope: &Scope, notes: &[String], ctx: &CallContext) -> u64 {
    let skeleton = serde_json::json!({ "scope": scope, "notes": notes, "trace_id": ctx.trace_id });
    tokens::estimate(&skeleton.to_string(), ctx.family) + 80
}

/// What [`finish`] needs besides the page.
pub struct Finish<'a> {
    /// Tool name, for the cursor.
    pub tool: &'a str,
    /// The call's arguments, for the cursor.
    pub args: &'a serde_json::Value,
    /// Items before this page.
    pub offset: u64,
    /// Items in all pages.
    pub total: u64,
    /// The route, for `search`.
    pub route: Option<Route>,
    /// Near misses for an empty result.
    pub near: Vec<Item>,
    /// Extra notes.
    pub notes: Vec<String>,
    /// Units this page consumed, when they are not items (`open` pages by lines).
    pub advance: Option<u64>,
    /// What `total` counts: `results` or `lines`.
    pub unit: &'a str,
}

impl<'a> Finish<'a> {
    /// A page of items.
    pub fn items(tool: &'a str, args: &'a serde_json::Value, offset: u64, total: u64) -> Self {
        Self {
            tool,
            args,
            offset,
            total,
            route: None,
            near: Vec::new(),
            notes: Vec::new(),
            advance: None,
            unit: "results",
        }
    }

    /// Sets the notes.
    pub fn notes(mut self, notes: Vec<String>) -> Self {
        self.notes = notes;
        self
    }
}

/// Builds the envelope: omitted count, the next cursor, and the token estimate (TOOL-004, TOOL-012).
pub fn finish(
    engine: &Engine,
    ctx: &CallContext,
    resolved: Resolved<'_>,
    page: Page,
    f: Finish<'_>,
) -> Envelope {
    let shown = f.advance.unwrap_or(page.items.len() as u64);
    let omitted = f.total.saturating_sub(f.offset + shown);
    let generation = resolved.view.generation_id();
    let next_cursor = (omitted > 0).then(|| {
        engine.cursor_key.sign(&crate::cursor::CursorState {
            tool: f.tool.to_string(),
            generation,
            offset: f.offset + shown,
            expires: engine.clock.now() + crate::cursor::CURSOR_TTL_SECS,
            args: args_hash(f.args),
        })
    });
    cerag_telemetry::recorder::decide("cap", || {
        serde_json::json!({
            "tool": f.tool, "unit": f.unit, "offset": f.offset, "total": f.total, "returned": shown,
            "omitted": omitted, "used_tokens": page.used(), "stopped_by_cap": page.full,
        })
    });
    let mut notes = resolved.notes;
    notes.extend(f.notes);
    if omitted > 0 {
        notes.push(format!(
            "{omitted} more {}; pass `next_cursor` as `cursor` to continue, or narrow the query",
            f.unit
        ));
    }
    let mut env = Envelope {
        scope: resolved.scope,
        route: f.route,
        results: page.items,
        near: f.near,
        omitted,
        next_cursor,
        tokens: 0,
        token_family: ctx.family,
        notes,
        trace_id: ctx.trace_id.clone(),
        pack: None,
    };
    env.tokens = tokens::estimate(&serde_json::to_string(&env).unwrap_or_default(), ctx.family);
    env
}

/// Closest strings to `want` among `candidates`: shared-prefix and edit-distance ranking, at most
/// `n`, ties by name (TOOL-009).
pub fn closest<'a>(want: &str, candidates: impl IntoIterator<Item = &'a str>, n: usize) -> Vec<&'a str> {
    let w = want.to_lowercase();
    let mut scored: Vec<(usize, &str)> = candidates
        .into_iter()
        .map(|c| {
            let lc = c.to_lowercase();
            let base = lc.rsplit('/').next().unwrap_or(&lc).to_string();
            let wb = w.rsplit('/').next().unwrap_or(&w);
            let d = levenshtein(wb, &base).min(levenshtein(&w, &lc));
            let bonus = if lc.contains(wb) || base.contains(wb) {
                0
            } else {
                2
            };
            (d + bonus, c)
        })
        .collect();
    scored.sort();
    scored.dedup_by(|a, b| a.1 == b.1);
    let limit = (w.len() / 2).max(3) + 2;
    scored
        .into_iter()
        .filter(|(d, _)| *d <= limit)
        .take(n)
        .map(|(_, c)| c)
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != *cb);
            cur.push(sub.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_ids_round_trip() {
        assert_eq!(
            parse_symbol_id("src/a.rs#Store::new"),
            Some(("src/a.rs", "Store::new", 1))
        );
        assert_eq!(
            parse_symbol_id(&symbol_id("a#b.py", "f", 3)),
            Some(("a#b.py", "f", 3))
        );
        assert_eq!(parse_symbol_id("src/a.rs#x~y"), Some(("src/a.rs", "x~y", 1)));
        assert_eq!(parse_symbol_id("nohash"), None);
    }

    #[test]
    fn citations() {
        assert_eq!(cite("a.rs", 3, 9, "abc1234"), "a.rs:3-9@abc1234");
        assert_eq!(cite("a.rs", 3, 3, "abc1234"), "a.rs:3@abc1234");
        assert_eq!(cite("a\u{202E}.rs", 0, 0, "worktree"), "a⟦U+202E⟧.rs@worktree");
    }

    #[test]
    fn closest_matches() {
        let c = ["src/server.rs", "src/service.rs", "docs/readme.md"];
        assert_eq!(closest("src/sever.rs", c, 2), ["src/server.rs", "src/service.rs"]);
        assert!(closest("zzzzzzzzzzzz", c, 2).is_empty());
    }
}
