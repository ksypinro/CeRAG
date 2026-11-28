//! Structured edits (CHG-050, CHG-051, CHG-090). There is no fuzzy application anywhere.
//!
//! - **`replace`** (exact): `old` must occur exactly once in the file. None or several is an
//!   error showing where.
//! - **`diff`** (strict unified diff): every hunk's context and removed lines must equal the file
//!   at the hunk's stated position, byte for byte. No offset, no fuzz, no whitespace leniency.
//! - **`anchored`**: replaces the lines from one anchor to another (or inserts after one), and is
//!   rejected outright if any anchor no longer matches its line.
//! - **`create`** and **`delete`** for whole files.
//!
//! A call's operations apply all together or not at all. Before anything is written, every
//! changed path passes the guards ([`crate::guard`]), and a file that parsed cleanly before must
//! still parse cleanly after. Errors carry the current content of the region, with anchors, so the
//! next attempt can be exact.

use crate::anchors::{self, Anchor};
use crate::guard;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// An anchored operation: first anchor, last anchor, new text, insert (rather than replace).
type AnchoredOp = (Anchor, Option<Anchor>, String, bool);

/// One operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    /// Replace the single occurrence of `old` with `new`.
    Replace {
        /// File.
        path: String,
        /// Exact text that occurs once.
        old: String,
        /// Replacement.
        new: String,
    },
    /// A unified diff, applied strictly; it may cover several files.
    Diff {
        /// The diff.
        patch: String,
    },
    /// Replace lines `anchor..=end` (or just `anchor`) with `new`; empty `new` deletes them.
    Anchored {
        /// File.
        path: String,
        /// First line, as `41#7kq`.
        anchor: String,
        /// Last line, as `45#x2a`; the first line when absent.
        #[serde(default)]
        end: Option<String>,
        /// Replacement lines.
        new: String,
    },
    /// Insert `new` after the anchored line (`0` inserts at the top).
    InsertAfter {
        /// File.
        path: String,
        /// The line to insert after, as `41#7kq`, or `0`.
        anchor: String,
        /// Lines to insert.
        new: String,
    },
    /// A new file.
    Create {
        /// File.
        path: String,
        /// Content.
        content: String,
    },
    /// Delete a file.
    Delete {
        /// File.
        path: String,
    },
}

/// Why an edit failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EditError {
    /// `not_found`, `ambiguous`, `mismatch`, `stale_anchor`, `syntax`, `refused`, `invalid`.
    pub kind: String,
    /// File.
    pub path: String,
    /// What went wrong.
    pub message: String,
    /// The current content of the region, with anchors.
    pub current: Option<String>,
}

fn error(kind: &str, path: &str, message: impl Into<String>, current: Option<String>) -> EditError {
    EditError {
        kind: kind.into(),
        path: path.into(),
        message: message.into(),
        current,
    }
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}): {}", self.path, self.kind, self.message)?;
        if let Some(c) = &self.current {
            write!(f, "\ncurrent content:\n{c}")?;
        }
        Ok(())
    }
}

/// A changed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    /// File.
    pub path: String,
    /// `modified`, `created` or `deleted`.
    pub kind: String,
    /// The changed region of the new text, with fresh anchors (two lines of context).
    pub region: Option<String>,
}

fn window(text: &str, first: usize, last: usize, ctx: usize) -> String {
    anchors::render(text, first.saturating_sub(ctx).max(1), Some(last + ctx))
}

/// The line number (1-based) where byte offset `i` falls.
fn line_of(text: &str, i: usize) -> usize {
    text[..i].matches('\n').count() + 1
}

fn replace(path: &str, text: &str, old: &str, new: &str) -> Result<String, EditError> {
    if old.is_empty() {
        return Err(error("invalid", path, "`old` is empty", None));
    }
    let hits: Vec<usize> = text.match_indices(old).map(|(i, _)| i).collect();
    match hits.len() {
        1 => {
            // `old` that starts inside a line's indentation, replaced by indented text, would
            // double the indentation: the classic sign of a search string that lost its leading
            // whitespace. Refuse rather than apply it wrongly.
            let i = hits[0];
            let line_start = text[..i].rfind('\n').map_or(0, |k| k + 1);
            let prefix = &text[line_start..i];
            if !prefix.is_empty() && prefix.trim().is_empty() && new.starts_with([' ', '\t']) {
                let l = line_of(text, i);
                return Err(error(
                    "mismatch",
                    path,
                    format!(
                        "`old` starts inside the indentation of line {l} while `new` is indented: include the line's leading whitespace in `old`"
                    ),
                    Some(window(text, l, l, 1)),
                ));
            }
            Ok(format!("{}{new}{}", &text[..i], &text[i + old.len()..]))
        }
        0 => {
            // Show where the first line of `old` (ignoring indentation) is, if anywhere.
            let first = old.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
            let near: Vec<usize> = anchors::lines(text)
                .iter()
                .enumerate()
                .filter(|(_, l)| !first.is_empty() && l.trim() == first)
                .map(|(i, _)| i + 1)
                .collect();
            let current = near.first().map(|n| window(text, *n, n + old.lines().count(), 2));
            Err(error(
                "not_found",
                path,
                if near.is_empty() {
                    "`old` does not occur in the file".to_string()
                } else {
                    format!(
                        "`old` does not occur exactly; its first line appears at line(s) {near:?} with different surrounding text or whitespace"
                    )
                },
                current,
            ))
        }
        n => {
            let at: Vec<usize> = hits.iter().map(|i| line_of(text, *i)).collect();
            Err(error(
                "ambiguous",
                path,
                format!("`old` occurs {n} times (lines {at:?}); add surrounding lines so it occurs once"),
                Some(
                    at.iter()
                        .map(|l| window(text, *l, *l, 1))
                        .collect::<Vec<_>>()
                        .join("…\n"),
                ),
            ))
        }
    }
}

/// A hunk of a unified diff.
#[derive(Debug)]
struct Hunk {
    old_start: usize,
    old: Vec<String>,
    new: Vec<String>,
    old_count: usize,
    new_count: usize,
}

/// A file in a unified diff.
#[derive(Debug)]
struct FileDiff {
    old_path: Option<String>,
    new_path: Option<String>,
    hunks: Vec<Hunk>,
    no_newline_new: bool,
}

fn strip_prefix(p: &str) -> Option<String> {
    let p = p.split('\t').next().unwrap_or(p).trim();
    if p == "/dev/null" {
        return None;
    }
    Some(
        p.strip_prefix("a/")
            .or_else(|| p.strip_prefix("b/"))
            .unwrap_or(p)
            .to_string(),
    )
}

fn parse_diff(patch: &str) -> Result<Vec<FileDiff>, EditError> {
    let mut files: Vec<FileDiff> = Vec::new();
    let lines: Vec<&str> = patch.lines().collect();
    let mut i = 0;
    let bad = |m: String| error("invalid", "", m, None);
    while i < lines.len() {
        let l = lines[i];
        if let Some(o) = l.strip_prefix("--- ") {
            let n = lines
                .get(i + 1)
                .and_then(|x| x.strip_prefix("+++ "))
                .ok_or_else(|| bad(format!("line {}: `---` without `+++`", i + 1)))?;
            files.push(FileDiff {
                old_path: strip_prefix(o),
                new_path: strip_prefix(n),
                hunks: Vec::new(),
                no_newline_new: false,
            });
            i += 2;
            continue;
        }
        if let Some(h) = l.strip_prefix("@@ ") {
            let f = files
                .last_mut()
                .ok_or_else(|| bad("a hunk before any `---`/`+++` header".into()))?;
            let spec = h.split(" @@").next().unwrap_or("");
            let mut parts = spec.split_whitespace();
            let range = |s: Option<&str>, sign: char| -> Option<(usize, usize)> {
                let s = s?.strip_prefix(sign)?;
                let (a, b) = s.split_once(',').unwrap_or((s, "1"));
                Some((a.parse().ok()?, b.parse().ok()?))
            };
            let (os, oc) = range(parts.next(), '-')
                .ok_or_else(|| bad(format!("line {}: malformed hunk header", i + 1)))?;
            let (_, nc) = range(parts.next(), '+')
                .ok_or_else(|| bad(format!("line {}: malformed hunk header", i + 1)))?;
            let mut hunk = Hunk {
                old_start: os,
                old: Vec::new(),
                new: Vec::new(),
                old_count: oc,
                new_count: nc,
            };
            i += 1;
            while i < lines.len() && (hunk.old.len() < oc || hunk.new.len() < nc) {
                let x = lines[i];
                match x.chars().next() {
                    Some(' ') => {
                        hunk.old.push(x[1..].to_string());
                        hunk.new.push(x[1..].to_string());
                    }
                    None => {
                        // An empty context line whose leading space was stripped.
                        hunk.old.push(String::new());
                        hunk.new.push(String::new());
                    }
                    Some('-') => hunk.old.push(x[1..].to_string()),
                    Some('+') => hunk.new.push(x[1..].to_string()),
                    Some('\\') => {}
                    _ => return Err(bad(format!("line {}: unexpected line in a hunk: {x:?}", i + 1))),
                }
                i += 1;
            }
            if lines.get(i).is_some_and(|x| x.starts_with('\\')) {
                f.no_newline_new = true;
                i += 1;
            }
            if hunk.old.len() != oc || hunk.new.len() != nc {
                return Err(bad(format!(
                    "a hunk's header says -{oc} +{nc} lines; it has -{} +{}",
                    hunk.old.len(),
                    hunk.new.len()
                )));
            }
            f.hunks.push(hunk);
            continue;
        }
        i += 1;
    }
    if files.is_empty() {
        return Err(bad("no `---`/`+++` file headers: not a unified diff".into()));
    }
    Ok(files)
}

fn apply_hunks(path: &str, text: &str, f: &FileDiff) -> Result<String, EditError> {
    let ends_nl = text.ends_with('\n') || text.is_empty();
    let mut ls: Vec<String> = anchors::lines(text).iter().map(|s| s.to_string()).collect();
    let mut delta: isize = 0;
    for h in &f.hunks {
        let start = if h.old_count == 0 {
            h.old_start
        } else {
            h.old_start.saturating_sub(1)
        };
        let at = (start as isize + delta) as usize;
        let current: Vec<&String> = ls.iter().skip(at).take(h.old.len()).collect();
        if current.len() != h.old.len() || current.iter().zip(&h.old).any(|(a, b)| *a != b) {
            let shown = window(text, start + 1, start + h.old.len().max(1), 2);
            let first_diff = current
                .iter()
                .zip(&h.old)
                .position(|(a, b)| *a != b)
                .map(|k| at + k + 1);
            return Err(error(
                "mismatch",
                path,
                format!(
                    "the hunk at line {} does not match the file{} (diffs apply exactly: no offset, no fuzz)",
                    h.old_start,
                    first_diff
                        .map(|l| format!(" (first difference at line {l})"))
                        .unwrap_or_default()
                ),
                Some(shown),
            ));
        }
        ls.splice(at..at + h.old.len(), h.new.iter().cloned());
        delta += h.new_count as isize - h.old_count as isize;
    }
    let mut out = ls.join("\n");
    if !ls.is_empty() && (ends_nl && !f.no_newline_new) {
        out.push('\n');
    }
    Ok(out)
}

/// Lines of an inserted text (one final newline is not an extra empty line).
fn new_lines(new: &str) -> Vec<String> {
    anchors::lines(new).iter().map(|s| s.to_string()).collect()
}

fn anchored(path: &str, text: &str, ops: &[AnchoredOp]) -> Result<(String, usize, usize), EditError> {
    let ls = anchors::lines(text);
    // Every anchor must hold against the file as it is now, before anything changes.
    for (a, e, _, _) in ops {
        for x in std::iter::once(a).chain(e.iter()).filter(|x| x.line > 0) {
            if !x.holds(&ls) {
                let cur = (x.line <= ls.len()).then(|| window(text, x.line, x.line, 2));
                return Err(error(
                    "stale_anchor",
                    path,
                    format!(
                        "anchor {x} no longer matches line {}: the file changed since it was read; read it again",
                        x.line
                    ),
                    cur,
                ));
            }
        }
    }
    let mut ranges: Vec<(usize, usize, &str, bool)> = Vec::new();
    for (a, e, new, insert) in ops {
        let end = e.as_ref().map_or(a.line, |e| e.line);
        if end < a.line {
            return Err(error(
                "invalid",
                path,
                format!("end anchor line {end} is before {}", a.line),
                None,
            ));
        }
        ranges.push((a.line, end, new.as_str(), *insert));
    }
    ranges.sort_by_key(|r| (r.0, r.1));
    for w in ranges.windows(2) {
        if !w[0].3 && !w[1].3 && w[1].0 <= w[0].1 {
            return Err(error(
                "invalid",
                path,
                format!(
                    "anchored ranges {}..{} and {}..{} overlap",
                    w[0].0, w[0].1, w[1].0, w[1].1
                ),
                None,
            ));
        }
    }
    let mut out: Vec<String> = ls.iter().map(|s| s.to_string()).collect();
    let (mut first, mut last) = (usize::MAX, 0);
    for (s, e, new, insert) in ranges.iter().rev() {
        let nl = new_lines(new);
        if *insert {
            out.splice(*s..*s, nl.iter().cloned());
            first = first.min(s + 1);
            last = last.max(s + nl.len());
        } else {
            out.splice(s - 1..*e, nl.iter().cloned());
            first = first.min(*s);
            last = last.max(s + nl.len().saturating_sub(1));
        }
    }
    let mut t = out.join("\n");
    if !out.is_empty() && (text.ends_with('\n') || text.is_empty()) {
        t.push('\n');
    }
    Ok((t, first, last))
}

fn parse_anchor(path: &str, s: &str) -> Result<Anchor, EditError> {
    if s.trim() == "0" {
        return Ok(Anchor {
            line: 0,
            hash: String::new(),
        });
    }
    Anchor::parse(s).ok_or_else(|| {
        error(
            "invalid",
            path,
            format!("`{s}` is not an anchor like 41#7kq"),
            None,
        )
    })
}

/// What a batch did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Applied {
    /// Files changed.
    pub changed: Vec<Changed>,
}

/// Applies a batch of operations to the workspace at `root`, all or nothing.
pub fn apply(root: &Path, ops: &[Op]) -> Result<Applied, EditError> {
    // Current and original texts of every file touched: None means absent.
    let mut state: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut original: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut regions: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut load =
        |p: &str, state: &mut BTreeMap<String, Option<String>>| -> Result<Option<String>, EditError> {
            if let Some(t) = state.get(p) {
                return Ok(t.clone());
            }
            guard::check(root, p, None).map_err(|r| error("refused", p, r.to_string(), None))?;
            let full = root.join(p);
            let t =
                match std::fs::read(&full) {
                    Ok(b) => Some(String::from_utf8(b).map_err(|_| {
                        error("invalid", p, "not UTF-8 text: binary files are not edited", None)
                    })?),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => return Err(error("invalid", p, e.to_string(), None)),
                };
            original.insert(p.to_string(), t.clone());
            state.insert(p.to_string(), t.clone());
            Ok(t)
        };
    // Anchored operations are checked against the file as read, together, per file.
    let mut anchored_ops: BTreeMap<String, Vec<AnchoredOp>> = BTreeMap::new();
    let mut other_paths: Vec<String> = Vec::new();
    for op in ops {
        match op {
            Op::Replace { path, old, new } => {
                let t =
                    load(path, &mut state)?.ok_or_else(|| error("not_found", path, "no such file", None))?;
                let n = replace(path, &t, old, new)?;
                let at = n.find(new.as_str()).map(|i| line_of(&n, i)).unwrap_or(1);
                regions.insert(path.clone(), (at, at + new.lines().count().saturating_sub(1)));
                state.insert(path.clone(), Some(n));
                other_paths.push(path.clone());
            }
            Op::Diff { patch } => {
                for f in parse_diff(patch)? {
                    match (&f.old_path, &f.new_path) {
                        (None, Some(np)) => {
                            if load(np, &mut state)?.is_some() {
                                return Err(error(
                                    "mismatch",
                                    np,
                                    "the diff creates a file that already exists",
                                    None,
                                ));
                            }
                            let t = apply_hunks(np, "", &f)?;
                            state.insert(np.clone(), Some(t));
                            other_paths.push(np.clone());
                        }
                        (Some(op), None) => {
                            let t = load(op, &mut state)?
                                .ok_or_else(|| error("not_found", op, "no such file", None))?;
                            apply_hunks(op, &t, &f)?;
                            state.insert(op.clone(), None);
                            other_paths.push(op.clone());
                        }
                        (Some(op), Some(np)) => {
                            if op != np {
                                return Err(error(
                                    "invalid",
                                    np,
                                    "renames are structural edits; diffs change a file in place",
                                    None,
                                ));
                            }
                            let t = load(np, &mut state)?
                                .ok_or_else(|| error("not_found", np, "no such file", None))?;
                            let n = apply_hunks(np, &t, &f)?;
                            if let Some(h) = f.hunks.first() {
                                regions.insert(np.clone(), (h.old_start.max(1), h.old_start + h.new_count));
                            }
                            state.insert(np.clone(), Some(n));
                            other_paths.push(np.clone());
                        }
                        (None, None) => {
                            return Err(error(
                                "invalid",
                                "",
                                "a diff file with neither an old nor a new path",
                                None,
                            ));
                        }
                    }
                }
            }
            Op::Anchored {
                path,
                anchor,
                end,
                new,
            } => {
                let a = parse_anchor(path, anchor)?;
                if a.line == 0 {
                    return Err(error("invalid", path, "`0` is only for insert_after", None));
                }
                let e = end.as_deref().map(|e| parse_anchor(path, e)).transpose()?;
                load(path, &mut state)?.ok_or_else(|| error("not_found", path, "no such file", None))?;
                anchored_ops
                    .entry(path.clone())
                    .or_default()
                    .push((a, e, new.clone(), false));
            }
            Op::InsertAfter { path, anchor, new } => {
                let a = parse_anchor(path, anchor)?;
                load(path, &mut state)?.ok_or_else(|| error("not_found", path, "no such file", None))?;
                anchored_ops
                    .entry(path.clone())
                    .or_default()
                    .push((a, None, new.clone(), true));
            }
            Op::Create { path, content } => {
                if load(path, &mut state)?.is_some() {
                    return Err(error("invalid", path, "the file exists: edit it instead", None));
                }
                state.insert(path.clone(), Some(content.clone()));
                other_paths.push(path.clone());
            }
            Op::Delete { path } => {
                load(path, &mut state)?.ok_or_else(|| error("not_found", path, "no such file", None))?;
                state.insert(path.clone(), None);
                other_paths.push(path.clone());
            }
        }
    }
    for (path, ops) in &anchored_ops {
        if other_paths.contains(path) {
            return Err(error(
                "invalid",
                path,
                "anchored edits and other edits to the same file must be separate calls (anchors refer to the file as read)",
                None,
            ));
        }
        let t = state.get(path).cloned().flatten().unwrap_or_default();
        let (n, first, last) = anchored(path, &t, ops)?;
        regions.insert(path.clone(), (first.max(1), last.max(first)));
        state.insert(path.clone(), Some(n));
    }
    // Guards with the original text, then syntax: a clean file must stay clean (CHG-051).
    let mut changed = Vec::new();
    for (path, new) in &state {
        let old = original.get(path).cloned().flatten();
        if *new == old {
            continue;
        }
        guard::check(root, path, old.as_deref()).map_err(|r| error("refused", path, r.to_string(), None))?;
        if let Some(n) = new
            && let Some(errs) = cerag_verify::tamper::parses(path, n)
            && !errs.is_empty()
        {
            let before = old
                .as_deref()
                .and_then(|o| cerag_verify::tamper::parses(path, o))
                .map_or(0, |e| e.len());
            if before == 0 {
                return Err(error(
                    "syntax",
                    path,
                    format!(
                        "the edit introduces a syntax error at line(s) {:?}; nothing was written",
                        errs.iter().take(5).collect::<Vec<_>>()
                    ),
                    Some(window(n, errs[0], errs[0], 3)),
                ));
            }
        }
        changed.push(Changed {
            path: path.clone(),
            kind: match (&old, new) {
                (None, Some(_)) => "created",
                (Some(_), None) => "deleted",
                _ => "modified",
            }
            .into(),
            region: new.as_deref().map(|n| {
                let (a, b) = regions.get(path).copied().unwrap_or((1, 1));
                window(n, a, b, 2)
            }),
        });
    }
    // Write: everything checked, now apply.
    for (path, new) in &state {
        if original.get(path).cloned().flatten() == *new {
            continue;
        }
        let full = root.join(path);
        match new {
            Some(t) => {
                if let Some(d) = full.parent() {
                    std::fs::create_dir_all(d).map_err(|e| error("invalid", path, e.to_string(), None))?;
                }
                std::fs::write(&full, t).map_err(|e| error("invalid", path, e.to_string(), None))?;
            }
            None => std::fs::remove_file(&full).map_err(|e| error("invalid", path, e.to_string(), None))?,
        }
    }
    Ok(Applied { changed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, t) in files {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        d
    }
    fn read(d: &tempfile::TempDir, p: &str) -> String {
        std::fs::read_to_string(d.path().join(p)).unwrap()
    }
    const PY: &str = "def f(x):\n    if x > 0:\n        return x\n    return 0\n\n\ndef g(x):\n    if x > 0:\n        return x\n    return -1\n";

    #[test]
    fn exact_replacement_needs_one_occurrence() {
        let d = ws(&[("m.py", PY)]);
        let e = apply(
            d.path(),
            &[Op::Replace {
                path: "m.py".into(),
                old: "    if x > 0:\n        return x\n".into(),
                new: "x".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(e.kind, "ambiguous");
        assert!(e.message.contains("2 times") && e.current.is_some());
        let e = apply(
            d.path(),
            &[Op::Replace {
                path: "m.py".into(),
                old: "if x>0:".into(),
                new: "".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(e.kind, "not_found");
        // A search string that lost its indentation must not double it.
        let e = apply(
            d.path(),
            &[Op::Replace {
                path: "m.py".into(),
                old: "return -1\n".into(),
                new: "    return -2\n".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(e.kind, "mismatch");
        apply(
            d.path(),
            &[Op::Replace {
                path: "m.py".into(),
                old: "return -1".into(),
                new: "return -2".into(),
            }],
        )
        .unwrap();
        let a = apply(
            d.path(),
            &[Op::Replace {
                path: "m.py".into(),
                old: "    return 0\n".into(),
                new: "    return None\n".into(),
            }],
        )
        .unwrap();
        assert_eq!(a.changed[0].kind, "modified");
        assert_eq!(
            read(&d, "m.py"),
            PY.replace("    return 0\n", "    return None\n")
                .replace("return -1", "return -2")
        );
    }

    #[test]
    fn diffs_apply_exactly_or_not_at_all() {
        let d = ws(&[("m.py", PY)]);
        let good =
            "--- a/m.py\n+++ b/m.py\n@@ -9,2 +9,2 @@\n         return x\n-    return -1\n+    return -2\n";
        apply(d.path(), &[Op::Diff { patch: good.into() }]).unwrap();
        assert!(read(&d, "m.py").ends_with("    return -2\n"));
        // The same hunk one line off: rejected, not shifted.
        let off =
            "--- a/m.py\n+++ b/m.py\n@@ -8,2 +8,2 @@\n         return x\n-    return -2\n+    return -3\n";
        let e = apply(d.path(), &[Op::Diff { patch: off.into() }]).unwrap_err();
        assert_eq!(e.kind, "mismatch");
        assert!(
            e.current.as_deref().unwrap().contains('#'),
            "the error shows the region with anchors"
        );
        // Whitespace differences are not forgiven.
        let ws_drift =
            "--- a/m.py\n+++ b/m.py\n@@ -9,2 +9,2 @@\n        return x\n-    return -2\n+    return -3\n";
        assert_eq!(
            apply(
                d.path(),
                &[Op::Diff {
                    patch: ws_drift.into()
                }]
            )
            .unwrap_err()
            .kind,
            "mismatch"
        );
        // New file and multi-hunk.
        let multi = "--- /dev/null\n+++ b/n.py\n@@ -0,0 +1,2 @@\n+def h():\n+    return 1\n--- a/m.py\n+++ b/m.py\n@@ -1,2 +1,2 @@\n-def f(x):\n+def f(x, y=0):\n     if x > 0:\n@@ -7,2 +7,2 @@\n-def g(x):\n+def g(x, y=0):\n     if x > 0:\n";
        apply(d.path(), &[Op::Diff { patch: multi.into() }]).unwrap();
        assert_eq!(read(&d, "n.py"), "def h():\n    return 1\n");
        assert!(
            read(&d, "m.py").starts_with("def f(x, y=0):") && read(&d, "m.py").contains("def g(x, y=0):")
        );
        assert_eq!(
            apply(
                d.path(),
                &[Op::Diff {
                    patch: "not a diff".into()
                }]
            )
            .unwrap_err()
            .kind,
            "invalid"
        );
    }

    #[test]
    fn anchored_edits_reject_stale_anchors() {
        let d = ws(&[("m.py", PY)]);
        let view = anchors::render(PY, 1, None);
        let anchor = |n: usize| {
            view.lines()
                .nth(n - 1)
                .unwrap()
                .split('|')
                .next()
                .unwrap()
                .to_string()
        };
        let (a3, a4) = (anchor(3), anchor(4));
        // Someone else changes line 3 after it was read: the edit is refused and nothing is written.
        std::fs::write(
            d.path().join("m.py"),
            PY.replacen("        return x\n", "        return x + 1\n", 1),
        )
        .unwrap();
        let e = apply(
            d.path(),
            &[Op::Anchored {
                path: "m.py".into(),
                anchor: a3.clone(),
                end: Some(a4.clone()),
                new: "        return 1\n".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(e.kind, "stale_anchor");
        assert!(read(&d, "m.py").contains("return x + 1"));
        // With fresh anchors it applies; inserting at the top uses `0`.
        std::fs::write(d.path().join("m.py"), PY).unwrap();
        let a = apply(
            d.path(),
            &[
                Op::Anchored {
                    path: "m.py".into(),
                    anchor: a3,
                    end: Some(a4),
                    new: "        return 1\n    return 0\n".into(),
                },
                Op::InsertAfter {
                    path: "m.py".into(),
                    anchor: "0".into(),
                    new: "import os\n".into(),
                },
            ],
        )
        .unwrap();
        let t = read(&d, "m.py");
        assert!(
            t.starts_with("import os\ndef f(x):\n    if x > 0:\n        return 1\n    return 0\n"),
            "{t}"
        );
        assert!(a.changed[0].region.as_deref().unwrap().contains("#"));
    }

    #[test]
    fn batches_are_atomic_and_guarded() {
        let d = ws(&[("m.py", PY), ("Cargo.lock", "x\n")]);
        // The second operation fails: the first is not written either.
        let e = apply(
            d.path(),
            &[
                Op::Replace {
                    path: "m.py".into(),
                    old: "    return 0\n".into(),
                    new: "    return 5\n".into(),
                },
                Op::Replace {
                    path: "m.py".into(),
                    old: "nope".into(),
                    new: "".into(),
                },
            ],
        )
        .unwrap_err();
        assert_eq!(e.kind, "not_found");
        assert_eq!(read(&d, "m.py"), PY);
        assert_eq!(
            apply(
                d.path(),
                &[Op::Replace {
                    path: "Cargo.lock".into(),
                    old: "x".into(),
                    new: "y".into()
                }]
            )
            .unwrap_err()
            .kind,
            "refused"
        );
        assert_eq!(
            apply(
                d.path(),
                &[Op::Create {
                    path: "../evil".into(),
                    content: "x".into()
                }]
            )
            .unwrap_err()
            .kind,
            "refused"
        );
        // A syntax error in a clean file is refused; nothing written.
        let e = apply(
            d.path(),
            &[Op::Replace {
                path: "m.py".into(),
                old: "def g(x):\n".into(),
                new: "def g(x:\n".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(e.kind, "syntax");
        assert_eq!(read(&d, "m.py"), PY);
        // Create and delete.
        apply(
            d.path(),
            &[Op::Create {
                path: "pkg/new.py".into(),
                content: "X = 1\n".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            apply(
                d.path(),
                &[Op::Create {
                    path: "pkg/new.py".into(),
                    content: "".into()
                }]
            )
            .unwrap_err()
            .kind,
            "invalid"
        );
        apply(
            d.path(),
            &[Op::Delete {
                path: "pkg/new.py".into(),
            }],
        )
        .unwrap();
        assert!(!d.path().join("pkg/new.py").exists());
    }
}
