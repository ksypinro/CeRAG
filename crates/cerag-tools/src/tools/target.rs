//! Location arguments (TOOL-003): a path, a path with a line or range, a symbol handle, or a citation in
//! compact form.

use crate::common::{closest, item, parse_symbol_id, symbol_id};
use crate::envelope::{Data, ErrorCode, Item, ToolError};
use crate::text::visible;
use crate::view::{FileInfo, View};

/// A resolved location.
#[derive(Debug, Clone)]
pub struct Target {
    /// The file.
    pub file: FileInfo,
    /// Lines, 1-based inclusive; `None` for the whole file.
    pub range: Option<(u32, u32)>,
    /// The symbol, for a handle: its handle and outline index.
    pub symbol: Option<(String, u32)>,
    /// The commit label of a citation, when it differs from the scope's.
    pub other_label: Option<String>,
}

fn is_label(s: &str) -> bool {
    s == "worktree" || ((7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn range(s: &str) -> Option<(u32, u32)> {
    match s.split_once('-') {
        Some((a, b)) => {
            let (a, b) = (a.parse().ok()?, b.parse().ok()?);
            (a >= 1 && b >= a).then_some((a, b))
        }
        None => {
            let a: u32 = s.parse().ok()?;
            (a >= 1).then_some((a, a))
        }
    }
}

fn near_paths(view: &View<'_>, want: &str) -> Vec<Item> {
    let files = view.files().unwrap_or_default();
    closest(want, files.iter().map(|f| f.path.as_str()), 3)
        .into_iter()
        .filter_map(|p| files.iter().find(|f| f.path == p))
        .map(|f| {
            item(
                view,
                &f.path,
                f.classes,
                Data::Location {
                    path: visible(&f.path),
                    start_line: 0,
                    end_line: 0,
                },
                0,
                0,
                None,
                None,
            )
        })
        .collect()
}

/// Resolves `target` in `view` (`param` names the argument in errors).
pub fn resolve(view: &View<'_>, param: &str, target: &str) -> Result<Target, ToolError> {
    let t = target.trim().trim_start_matches("./");
    if t.is_empty() {
        return Err(ToolError::param(param, format!("`{param}` is empty"), &[]));
    }
    let file = |p: &str| view.file(p).map_err(ToolError::internal);
    if let Some(f) = file(t)? {
        return Ok(Target {
            file: f,
            range: None,
            symbol: None,
            other_label: None,
        });
    }
    let (body, label) = match t.rsplit_once('@') {
        Some((b, l)) if is_label(l) && !b.is_empty() => (b, Some(l.to_string())),
        _ => (t, None),
    };
    let other_label = label.filter(|l| *l != view.cite_label());
    if let Some(f) = file(body)? {
        return Ok(Target {
            file: f,
            range: None,
            symbol: None,
            other_label,
        });
    }
    if let Some((p, r)) = body.rsplit_once(':')
        && let Some(r) = range(r)
        && let Some(f) = file(p)?
    {
        return Ok(Target {
            file: f,
            range: Some(r),
            symbol: None,
            other_label,
        });
    }
    if let Some((p, q, nth)) = parse_symbol_id(body)
        && let Some(f) = file(p)?
    {
        let facts = view.facts(p).map_err(ToolError::internal)?.ok_or_else(|| {
            ToolError::new(
                ErrorCode::Unavailable,
                "that file has no symbol data (its language is lexical-only); open it by path instead",
            )
        })?;
        let matches: Vec<&cerag_facts::Symbol> =
            facts.outline.iter().filter(|s| s.qualified_name == q).collect();
        let s = matches
            .get(nth - 1)
            .copied()
            .or_else(|| facts.outline.iter().find(|s| nth == 1 && s.name == q));
        if let Some(s) = s {
            let id = symbol_id(p, &s.qualified_name, nth);
            return Ok(Target {
                range: Some((
                    facts.line_of(s.body_range.start),
                    facts.line_of(s.body_range.end.saturating_sub(1).max(s.body_range.start)),
                )),
                symbol: Some((id, s.id)),
                file: f,
                other_label,
            });
        }
        let names: Vec<&str> = facts.outline.iter().map(|s| s.qualified_name.as_str()).collect();
        let near = closest(q, names, 3)
            .into_iter()
            .filter_map(|n| facts.outline.iter().find(|s| s.qualified_name == n))
            .map(|s| {
                let (a, b) = (
                    facts.line_of(s.name_range.start),
                    facts.line_of(s.body_range.end.saturating_sub(1)),
                );
                let mut it = item(
                    view,
                    p,
                    f.classes,
                    Data::Location {
                        path: visible(p),
                        start_line: a,
                        end_line: b,
                    },
                    a,
                    b.max(a),
                    None,
                    None,
                );
                it.id = Some(symbol_id(p, &s.qualified_name, 1));
                it
            })
            .collect();
        return Err(ToolError::new(
            ErrorCode::NotFound,
            "no symbol with that name in the file; see `near` for close names, or use `outline` on the file",
        )
        .with_near(near));
    }
    let want = body.rsplit_once('#').map(|(p, _)| p).unwrap_or(body);
    let want = want
        .rsplit_once(':')
        .filter(|(_, r)| range(r).is_some())
        .map(|(p, _)| p)
        .unwrap_or(want);
    Err(ToolError::new(
        ErrorCode::NotFound,
        format!(
            "no file at `{param}` in this scope; see `near` for close paths, or use `search` with mode `path`"
        ),
    )
    .with_near(near_paths(view, want)))
}
