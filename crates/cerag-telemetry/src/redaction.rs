//! The log redaction lint (NFR-042, C-05).
//!
//! Logs and spans carry identifiers, counts, sizes, durations and statuses. Content (source code,
//! file text, prompts, model answers, diffs, secrets) goes only to the trace store under the
//! data-governance policy, never into `tracing` fields. This lint scans Rust source for `tracing`
//! macros whose fields or format arguments use a content-like name, and the workspace test
//! `tests/redaction_lint.rs` runs it over every crate.
//!
//! A line may opt out with a `telemetry: allow` comment and a reason, for fields that look like content
//! but are not (for example a token count named `token`).

/// Field names that suggest content. Matched against whole dotted segments.
pub const CONTENT_NAMES: &[&str] = &[
    "answer",
    "body",
    "code",
    "content",
    "contents",
    "diff",
    "file_text",
    "password",
    "patch",
    "prompt",
    "secret",
    "snippet",
    "source",
    "text",
    "token",
];

const MACROS: &[&str] = &[
    "trace!",
    "debug!",
    "info!",
    "warn!",
    "error!",
    "event!",
    "span!",
    "trace_span!",
    "debug_span!",
    "info_span!",
    "warn_span!",
    "error_span!",
];

/// A suspected content field in a `tracing` macro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// 1-based line of the macro.
    pub line: usize,
    /// The offending field or argument name.
    pub name: String,
}

fn is_content(name: &str) -> bool {
    name.split('.').any(|seg| CONTENT_NAMES.contains(&seg))
}

/// Finds the text of the macro's argument list starting at `open` (the index of `(`).
fn macro_args(src: &str, open: usize) -> &str {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut prev = '\0';
    for (i, ch) in src[open..].char_indices() {
        if in_str {
            if ch == '"' && prev != '\\' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return &src[open + 1..open + i];
            }
        }
        prev = ch;
    }
    &src[open + 1..]
}

/// Splits macro arguments on top-level commas.
fn split_args(args: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut in_str, mut prev, mut start) = (0i32, false, '\0', 0usize);
    for (i, ch) in args.char_indices() {
        if in_str {
            if ch == '"' && prev != '\\' {
                in_str = false;
            }
        } else {
            match ch {
                '"' => in_str = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(&args[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        prev = ch;
    }
    out.push(&args[start..]);
    out
}

fn field_name(arg: &str) -> Option<String> {
    let a = arg.trim();
    if a.starts_with('"') {
        return None;
    }
    let a = a.trim_start_matches(['%', '?']);
    let name: String = a
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
        .collect();
    if name.is_empty() { None } else { Some(name) }
}

fn format_captures(arg: &str) -> Vec<String> {
    let a = arg.trim();
    if !a.starts_with('"') {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rest = a;
    while let Some(i) = rest.find('{') {
        rest = &rest[i + 1..];
        if rest.starts_with('{') {
            rest = &rest[1..];
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            out.push(name);
        }
    }
    out
}

/// Scans Rust source text and returns every suspected content field.
pub fn scan_source(src: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    for m in MACROS {
        let mut from = 0;
        while let Some(pos) = src[from..].find(m) {
            let at = from + pos;
            from = at + m.len();
            let before = src[..at].chars().last();
            if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue; // part of a longer identifier, for example `my_info!`
            }
            let Some(open_rel) = src[at..].find('(') else {
                continue;
            };
            let open = at + open_rel;
            let line_no = src[..at].matches('\n').count() + 1;
            let line_text = src.lines().nth(line_no - 1).unwrap_or("");
            if line_text.contains("telemetry: allow") {
                continue;
            }
            let args = macro_args(src, open);
            for arg in split_args(args) {
                let (lhs, is_assign) = match arg.split_once('=') {
                    Some((l, r)) if !r.starts_with('=') && !l.ends_with(['!', '<', '>']) => (l, true),
                    _ => (arg, false),
                };
                if let Some(name) = field_name(lhs)
                    && (is_assign
                        || lhs.trim_start().starts_with(['%', '?'])
                        || !lhs.contains(['(', '"', ' ']))
                    && is_content(&name)
                {
                    out.push(Violation { line: line_no, name });
                }
                for cap in format_captures(arg) {
                    if is_content(&cap) {
                        out.push(Violation {
                            line: line_no,
                            name: cap,
                        });
                    }
                }
            }
        }
    }
    out.sort_by_key(|v| v.line);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_seeded_violations() {
        let src = r#"
fn f(content: &str, path: &str, n: usize) {
    tracing::info!(path, bytes = n, "read file");
    tracing::info!(content, "read file");
    tracing::debug!(file.text = %content);
    tracing::warn!(?prompt);
    tracing::error!("failed on {snippet}");
    let _s = tracing::info_span!("x", gen_ai.usage.input_tokens = 3);
    tracing::info!(token = 3); // telemetry: allow, this is a count
}
"#;
        let v = scan_source(src);
        let names: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["content", "file.text", "prompt", "snippet"], "{v:?}");
        assert_eq!(v[0].line, 4);
    }

    #[test]
    fn ignores_clean_code_and_other_macros() {
        let src = r#"
tracing::info!(cerag.event = "x", cerag.payload = %json, "{}", name);
println!("{content}");
my_info!(content);
"#;
        assert!(scan_source(src).is_empty());
    }
}
