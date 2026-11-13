//! Compact text rendering of an envelope (TOOL-011, TOOL-023), for the MCP text content and the CLI.
//!
//! The layout keeps repository text from posing as anything else (TOOL-008):
//! - every result starts with a header line beginning `▸ [trust]`;
//! - file content appears only on gutter lines, `>   41 | …` or `    41 | …`;
//! - other repository strings (names, signatures, messages) are one line each, made display-safe, and
//!   either follow a header on its own line or sit on lines indented by four spaces;
//! - CERAG's notes are on lines beginning `note:` and never contain repository text.
//!
//! A line that begins with `▸` or `note:` therefore always comes from CERAG.

use crate::envelope::{Data, Envelope, Item, ToolError};
use std::fmt::Write;

fn header(it: &Item, extra: &str) -> String {
    let mut s = format!("▸ [{}] {}", it.trust.code(), it.citation);
    if !extra.is_empty() {
        s.push_str("  ");
        s.push_str(extra);
    }
    if let Some(sc) = it.score {
        let _ = write!(s, "  [{sc:.2}");
        if let Some(r) = &it.reason {
            let _ = write!(s, " · {r}");
        }
        s.push(']');
    } else if let Some(r) = &it.reason {
        let _ = write!(s, "  [{r}]");
    }
    if let Some(id) = &it.id {
        let _ = write!(s, "  id={id}");
    }
    let classes: Vec<&str> = it
        .class
        .iter()
        .map(String::as_str)
        .filter(|c| *c != "source")
        .collect();
    if !classes.is_empty() {
        let _ = write!(s, "  ({})", classes.join(", "));
    }
    s
}

fn size(n: u64) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

/// One item.
pub fn item(out: &mut String, it: &Item) {
    match &it.data {
        Data::Location { .. } => {
            let _ = writeln!(out, "{}", header(it, ""));
        }
        Data::Snippet {
            start_line,
            text,
            match_lines,
            elided,
            ..
        } => {
            let _ = writeln!(out, "{}", header(it, ""));
            let mut n = *start_line;
            let mut gaps = elided.iter().peekable();
            for line in text.split('\n') {
                while let Some(g) = gaps.peek() {
                    if g.start_line == n {
                        let _ = writeln!(out, "      ⋮ lines {}-{} elided", g.start_line, g.end_line);
                        n = g.end_line + 1;
                        gaps.next();
                    } else {
                        break;
                    }
                }
                let mark = if match_lines.contains(&n) { '>' } else { ' ' };
                let _ = writeln!(out, "{mark}{n:>5} | {line}");
                n += 1;
            }
            for g in gaps {
                let _ = writeln!(out, "      ⋮ lines {}-{} elided", g.start_line, g.end_line);
            }
        }
        Data::Withheld { reason, .. } => {
            let _ = writeln!(out, "{}", header(it, ""));
            let _ = writeln!(out, "    ({reason})");
        }
        Data::Entry {
            entry,
            size: sz,
            files,
            language,
            ..
        } => {
            let extra = match (entry.as_str(), files) {
                ("dir", Some(f)) => format!("dir · {f} files · {}", size(*sz)),
                _ => format!(
                    "file · {}{}",
                    size(*sz),
                    language.as_deref().map(|l| format!(" · {l}")).unwrap_or_default()
                ),
            };
            let _ = writeln!(out, "{}", header(it, &extra));
        }
        Data::Symbol {
            symbol_kind,
            qualified,
            signature,
            doc,
            depth,
            tier,
            ..
        } => {
            let indent = "  ".repeat(*depth as usize);
            let _ = writeln!(
                out,
                "{}",
                header(it, &format!("{indent}{symbol_kind} {qualified} · tier {tier}"))
            );
            if !signature.is_empty() {
                let _ = writeln!(out, "    {signature}");
            }
            for l in doc.iter().flat_map(|d| d.lines()) {
                let _ = writeln!(out, "    // {l}");
            }
        }
        Data::Commit {
            id,
            author,
            date,
            subject,
            ..
        } => {
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!(
                        "{} · {} · {}",
                        &id[..id.len().min(12)],
                        &date[..10.min(date.len())],
                        author
                    )
                )
            );
            let _ = writeln!(out, "    {subject}");
        }
        Data::Blame {
            commit,
            author,
            date,
            subject,
            ..
        } => {
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!(
                        "{} · {} · {}",
                        &commit[..commit.len().min(12)],
                        &date[..10.min(date.len())],
                        author
                    )
                )
            );
            let _ = writeln!(out, "    {subject}");
        }
        Data::Project { path, ecosystem, .. } => {
            let _ = writeln!(out, "{}", header(it, &format!("project {path} · {ecosystem}")));
        }
        Data::MapFile {
            role,
            language,
            symbols,
            ..
        } => {
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!(
                        "{role}{}",
                        language.as_deref().map(|l| format!(" · {l}")).unwrap_or_default()
                    )
                )
            );
            for s in symbols {
                let _ = writeln!(out, "    {s}");
            }
        }
        Data::Status { status } => {
            let _ = writeln!(out, "{}", header(it, ""));
            if let Some(o) = status.as_object() {
                for (k, v) in o {
                    let _ = writeln!(out, "    {k}: {}", serde_json::to_string(v).unwrap_or_default());
                }
            }
        }
    }
}

fn scope_line(e: &Envelope) -> String {
    let s = &e.scope;
    let mut line = format!("scope: {}", s.repo);
    if let Some(c) = &s.commit {
        let _ = write!(line, " @ {}", &c[..c.len().min(12)]);
    }
    if let Some(g) = &s.generation {
        let _ = write!(line, " · {g}");
    }
    let served = serde_json::to_value(s.served_by)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default();
    let fresh = serde_json::to_value(s.freshness)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default();
    let _ = write!(line, " · {served} · {fresh}");
    if let Some(n) = s.lag_commits.filter(|n| *n > 0) {
        let _ = write!(line, " ({n} commits behind)");
    }
    line
}

/// The whole envelope.
pub fn envelope(e: &Envelope) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}", scope_line(e));
    if let Some(r) = &e.route {
        let class = serde_json::to_value(r.class)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "route: {class} → {} ({}{})",
            r.paths.join("+"),
            r.confidence,
            if r.overridden { ", chosen by mode" } else { "" }
        );
    }
    for it in &e.results {
        item(&mut out, it);
    }
    if !e.near.is_empty() {
        let _ = writeln!(out, "near misses:");
        for it in &e.near {
            item(&mut out, it);
        }
    }
    for n in &e.notes {
        let _ = writeln!(out, "note: {n}");
    }
    let _ = write!(out, "{} results", e.results.len());
    if e.omitted > 0 {
        let _ = write!(out, " · {} omitted", e.omitted);
    }
    if let Some(c) = &e.next_cursor {
        let _ = write!(out, " · next_cursor: {c}");
    }
    let _ = writeln!(out, " · ~{} tokens", e.tokens);
    out
}

/// An error.
pub fn error(e: &ToolError) -> String {
    let mut out = format!(
        "error ({}): {}\n",
        serde_json::to_value(e.code)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default(),
        e.message
    );
    if let Some(p) = &e.parameter {
        let _ = writeln!(out, "note: parameter `{p}`");
    }
    if !e.accepted.is_empty() {
        let _ = writeln!(out, "note: accepted: {}", e.accepted.join(", "));
    }
    if !e.near.is_empty() {
        let _ = writeln!(out, "near misses:");
        for it in &e.near {
            item(&mut out, it);
        }
    }
    out
}
