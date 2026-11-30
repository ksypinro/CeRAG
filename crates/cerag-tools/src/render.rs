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
    match (&it.project, &it.licence) {
        (Some(p), Some(l)) => {
            let _ = write!(s, "  {{{p} · {l}}}");
        }
        (Some(p), None) => {
            let _ = write!(s, "  {{{p}}}");
        }
        (None, Some(l)) => {
            let _ = write!(s, "  {{{l}}}");
        }
        (None, None) => {}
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
            uses,
            ..
        } => {
            let indent = "  ".repeat(*depth as usize);
            let counts = uses
                .map(|u| {
                    format!(
                        " · {} use{}, {} caller{}{}",
                        u.references,
                        if u.references == 1 { "" } else { "s" },
                        u.callers,
                        if u.callers == 1 { "" } else { "s" },
                        if u.candidates > 0 {
                            format!(", {} candidate", u.candidates)
                        } else {
                            String::new()
                        }
                    )
                })
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!("{indent}{symbol_kind} {qualified} · tier {tier}{counts}")
                )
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
        Data::Project {
            path,
            ecosystem,
            name,
            version,
            licence,
            targets,
            dependencies,
            ..
        } => {
            let _ = writeln!(out, "{}", header(it, &format!("project {path} · {ecosystem}")));
            if let Some(n) = name {
                let mut line = format!("    {n}");
                if let Some(v) = version {
                    line.push_str(&format!(" {v}"));
                }
                if let Some(l) = licence {
                    line.push_str(&format!(" · {l}"));
                }
                if let Some(d) = dependencies {
                    line.push_str(&format!(" · {d} dependencies"));
                }
                if let Some(t) = targets {
                    line.push_str(&format!(" · {t}"));
                }
                let _ = writeln!(out, "{line}");
            }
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
        Data::Artefact {
            artefact: kind,
            number,
            title,
            state,
            labels,
            entry,
            author,
            association,
            review_state,
            path,
            line,
            updated,
            text,
            truncated,
        } => {
            let _ = writeln!(out, "{}", header(it, ""));
            let mut meta = format!("    {kind} #{number} [{state}] {}", crate::text::visible(title));
            if !labels.is_empty() {
                let _ = write!(meta, " ({})", labels.join(", "));
            }
            let _ = writeln!(out, "{meta}");
            let mut who = format!("    {entry} by {author} ({association}), updated {updated}");
            if let Some(r) = review_state {
                let _ = write!(who, ", {r}");
            }
            if let Some(p) = path {
                let _ = write!(
                    who,
                    ", on {p}{}",
                    line.map(|l| format!(":{l}")).unwrap_or_default()
                );
            }
            if *truncated {
                who.push_str(", truncated");
            }
            let _ = writeln!(out, "{who}");
            for l in text.lines() {
                let _ = writeln!(out, "    | {l}");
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
        Data::References {
            group_by,
            count,
            uses,
            ..
        } => {
            let n = if *count == 1 {
                "1 use".to_string()
            } else {
                format!("{count} uses")
            };
            let _ = writeln!(out, "{}", header(it, &format!("{n} · by {group_by}")));
            for u in uses {
                let from = u.from.as_deref().map(|f| format!(" in {f}")).unwrap_or_default();
                let _ = writeln!(out, "    {}:{} {} [{}]{from}", u.path, u.line, u.role, u.tier);
                if let Some(t) = &u.text {
                    let _ = writeln!(out, ">{:>5} | {t}", u.line);
                }
            }
        }
        Data::GraphNode {
            id,
            node_kind,
            depth,
            relation,
            tier,
            evidence,
            ..
        } => {
            let indent = "  ".repeat(depth.saturating_sub(1) as usize);
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!("{indent}{relation} {node_kind} · depth {depth} · {tier}")
                )
            );
            let _ = writeln!(out, "    {id} · via {evidence}");
        }
        Data::Dependency {
            target,
            dependency_kind,
            direction,
            imports,
            depth,
            via,
            package,
            version,
            licence,
            manifest,
        } => {
            let mut pkg = package.as_deref().map(|p| format!(" · {p}")).unwrap_or_default();
            if let Some(v) = version {
                pkg.push_str(&format!(" {v}"));
            }
            if let Some(l) = licence {
                pkg.push_str(&format!(" · {l}"));
            }
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!(
                        "{direction} {dependency_kind} · {imports} import{} · depth {depth}{pkg}",
                        if *imports == 1 { "" } else { "s" }
                    )
                )
            );
            let _ = writeln!(out, "    {target}");
            if !via.is_empty() {
                let _ = writeln!(out, "    via {}", via.join(", "));
            }
            if let Some(m) = manifest {
                let _ = writeln!(out, "    declared in {m}");
            }
        }
        Data::Package {
            name,
            dependency_kind,
            direction,
            project,
            requirement,
            version,
            scope,
            direct,
            licence,
            manifest,
            ..
        } => {
            let ver = version.as_deref().map(|v| format!(" {v}")).unwrap_or_default();
            let how = if *direct { "direct" } else { "transitive" };
            let lic = licence.as_deref().map(|l| format!(" · {l}")).unwrap_or_default();
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!("{direction} {dependency_kind} · {scope} · {how}{lic}")
                )
            );
            let req = if requirement.is_empty() {
                String::new()
            } else {
                format!(" (requires {requirement})")
            };
            let _ = writeln!(out, "    {name}{ver}{req}");
            let _ = writeln!(out, "    {project} · declared in {manifest}");
        }
        Data::SymbolChange {
            commit,
            author,
            date,
            subject,
            symbol,
            change,
            from,
            ..
        } => {
            let short: String = commit.chars().take(7).collect();
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!("{change} · {short} · {}", date.get(..10).unwrap_or(date))
                )
            );
            if !symbol.is_empty() {
                let from = from
                    .as_deref()
                    .map(|f| format!(" (from {f})"))
                    .unwrap_or_default();
                let _ = writeln!(out, "    {symbol}{from}");
            }
            let _ = writeln!(out, "    {author}: {subject}");
        }
        Data::CoChange {
            support,
            confidence,
            last_commit,
            ..
        } => {
            let short: String = last_commit.chars().take(7).collect();
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!("co-changed {support}× · confidence {confidence:.2} · last {short}")
                )
            );
        }
        Data::Test {
            id,
            framework,
            signals,
            run,
            history,
            ..
        } => {
            let fw = if framework.is_empty() { "test" } else { framework };
            let _ = writeln!(out, "{}", header(it, &format!("test · {fw}")));
            let _ = writeln!(out, "    {id}");
            let _ = writeln!(out, "    signals: {}", signals.join("; "));
            if let Some(r) = run {
                let _ = writeln!(out, "    run: {r}");
            }
            if let Some(history) = history {
                let _ = writeln!(
                    out,
                    "    CI history · {} passes · {} failures",
                    history.passes, history.failures
                );
                if let Some(rate) = history.flakiness {
                    let _ = writeln!(out, "    flakiness {rate:.2}");
                }
                for result in &history.results {
                    let duration = result
                        .duration_ms
                        .map(|ms| format!(" · {ms} ms"))
                        .unwrap_or_default();
                    let _ = writeln!(
                        out,
                        "    {} · {} · {}{duration}",
                        crate::text::visible(&result.run),
                        crate::text::visible(&result.job),
                        result.status
                    );
                    if result.suspected_injection {
                        let _ = writeln!(out, "    suspected prompt injection in CI history");
                    }
                }
            }
        }
        Data::Build {
            commit,
            run,
            job,
            status,
            failing_step,
            failure_excerpt,
            suspected_injection,
            failing_tests,
            failure_count,
        } => {
            let _ = writeln!(
                out,
                "{}",
                header(it, &format!("{} · {status}", crate::text::visible(job)))
            );
            let _ = writeln!(out, "    {} at {commit}", crate::text::visible(run));
            if let Some(step) = failing_step {
                let _ = writeln!(out, "    failing step {}", crate::text::visible(step));
            }
            if *suspected_injection {
                let _ = writeln!(out, "    suspected prompt injection");
            }
            if let Some(excerpt) = failure_excerpt {
                for line in excerpt.lines() {
                    let _ = writeln!(out, "    | {}", crate::text::visible(line));
                }
            }
            if *failure_count > 0 {
                let _ = writeln!(out, "    {failure_count} failed tests");
                for name in failing_tests {
                    let _ = writeln!(out, "    {}", crate::text::visible(name));
                }
            }
        }
        Data::Impact {
            id,
            node_kind,
            depth,
            tier,
            via,
            owners,
            ..
        } => {
            let _ = writeln!(
                out,
                "{}",
                header(it, &format!("impact {node_kind} · depth {depth} · {tier}"))
            );
            let _ = writeln!(out, "    {id}");
            if !via.is_empty() {
                let _ = writeln!(out, "    via {}", via.join(" <- "));
            }
            if !owners.is_empty() {
                let _ = writeln!(out, "    owners {}", owners.join(" "));
            }
        }
        Data::Context(c) => {
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!("{} · {} · {} · {}", c.item_kind, c.level, c.category, c.tier)
                )
            );
            if !c.name.is_empty() {
                let _ = writeln!(out, "    {}", c.name);
            }
            for l in c.text.lines() {
                let _ = writeln!(out, "       | {l}");
            }
            if !c.similar.is_empty() {
                let _ = writeln!(out, "    similar code at {} other locations", c.similar.len());
            }
        }
        Data::Candidate(c) => {
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!(
                        "{} · omitted ({}) · {} · ~{} tokens",
                        c.item_kind, c.excluded, c.category, c.tokens
                    )
                )
            );
            if !c.name.is_empty() {
                let _ = writeln!(out, "    {}", c.name);
            }
        }
        Data::CitationCheck(c) => {
            let mut extra = format!("{} · {} · answer line {}", c.status, c.form, c.answer_line);
            if c.uncommitted {
                extra.push_str(" · uncommitted");
            }
            if c.implicit {
                extra.push_str(" · no commit stated");
            }
            if !c.quotes.is_empty() {
                extra.push_str(&format!(" · quote {}", c.quotes.join(", ")));
            }
            let _ = writeln!(out, "{}", header(it, &extra));
            if c.status != "valid" {
                let _ = writeln!(out, "    {}", c.message);
            }
        }
        Data::UncitedClaim(u) => {
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!("uncited {} · answer line {}", u.block, u.answer_line)
                )
            );
            let _ = writeln!(out, "    {}", u.excerpt);
        }
        Data::Owner { owner, files, rule } => {
            let _ = writeln!(
                out,
                "{}",
                header(
                    it,
                    &format!(
                        "owner · {files} affected file{}",
                        if *files == 1 { "" } else { "s" }
                    )
                )
            );
            let _ = writeln!(out, "    {owner} · {rule}");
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
    // A context pack is its own rendering, in the format the call asked for (CTX-041).
    if let Some(p) = &e.pack
        && !p.text.is_empty()
    {
        return p.text.clone();
    }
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
