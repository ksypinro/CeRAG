//! Router v0 (TOOL-050 to TOOL-053): deterministic rules that classify a query and choose retrieval
//! paths.
//!
//! | Class | Signals | Paths |
//! |---|---|---|
//! | Path | path separators or a known file extension, no spaces | path, then symbol when unsure |
//! | Identifier | one token of identifier characters, or a qualified name (`.`, `::`, `#`, `/`, `->`) | symbol, literal (whole word) |
//! | Literal | quoted text, a stack frame, a format string, an error or log line | literal (stack frames resolve to file and line; format strings become patterns) |
//! | Regex | regular-expression syntax that is not prose | regex |
//! | Concept | natural language | ranked (BM25F), dense over code, ranked over the repository's own vocabulary for the query's words, plus symbol for identifier-like words |
//! | Change or architecture | a request to change behaviour, or a question about structure | ranked, dense over code and over documentation, vocabulary expansion, symbol for identifier-like words |
//!
//! Path, Identifier, Literal and Regex queries never use an embedding model (TOOL-051): only Concept
//! and Change routes hold a dense path. When no rule is decisive the router runs several paths and
//! fuses them (TOOL-052). Graph expansion from the top symbols (RET-043) is ablation-gated and not run;
//! a Change route's note points at `graph`, `impact`, `repo_map` and `history`.

use crate::envelope::QueryClass;
use regex::Regex;
use std::sync::OnceLock;

/// One retrieval path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Path {
    /// Match file paths.
    Path(String),
    /// Symbol names.
    Symbol(String),
    /// Exact text.
    Literal {
        /// Text.
        text: String,
        /// Whole words only.
        word: bool,
    },
    /// A regular expression.
    Regex(String),
    /// BM25F.
    Ranked(String),
    /// Dense retrieval in one space (RET-033): the query embedded and its nearest chunks.
    Dense {
        /// Query.
        query: String,
        /// Which index.
        space: Space,
    },
    /// Ranked search over the repository's own identifiers for the query's words (TOOL-055).
    Expanded(String),
    /// A stack frame: open the file at the line.
    Frame {
        /// Path as written in the frame.
        path: String,
        /// Line.
        line: u32,
    },
    /// Ranked search over a long text's rarest identifiers in this repository (the issue route,
    /// RET-064): the terms are chosen by document frequency when the path runs.
    Salient(String),
}

/// A dense index (RET-033).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Space {
    /// Code chunks.
    Code,
    /// Documentation and other prose.
    Text,
}

impl Space {
    /// Name, as stored with each vector.
    pub fn name(self) -> &'static str {
        match self {
            Space::Code => "code",
            Space::Text => "text",
        }
    }
}

impl Path {
    /// Name reported in the route.
    pub fn name(&self) -> &'static str {
        match self {
            Path::Path(_) => "path",
            Path::Symbol(_) => "symbol",
            Path::Literal { .. } => "literal",
            Path::Regex(_) => "regex",
            Path::Ranked(_) => "ranked",
            Path::Dense {
                space: Space::Code, ..
            } => "dense",
            Path::Dense {
                space: Space::Text, ..
            } => "dense_text",
            Path::Expanded(_) => "expanded",
            Path::Frame { .. } => "frame",
            Path::Salient(_) => "salient",
        }
    }

    /// Whether the path calls an embedding model.
    pub fn uses_model(&self) -> bool {
        matches!(self, Path::Dense { .. })
    }
}

/// Whether a query is a multi-hop or "why" question (RET-065): it asks for a cause or a path through
/// several pieces of code. "Why", "how does … reach", "what happens when", "from … to", flows and call
/// chains. Change and issue routes count as multi-hop on their own.
pub fn is_multi_hop(q: &str) -> bool {
    let lower = q.to_lowercase();
    let first = lower.split_whitespace().next().unwrap_or_default();
    const CUES: [&str; 12] = [
        "what happens when",
        "what happens if",
        " reach ",
        " reaches ",
        "end up",
        "flow from",
        "flows from",
        "call chain",
        "who calls",
        "what calls",
        "how come",
        "led to",
    ];
    let from_to = lower.contains(" from ") && lower.contains(" to ") && lower.split_whitespace().count() >= 6;
    first == "why" || lower.contains(" why ") || CUES.iter().any(|c| lower.contains(c)) || from_to
}

/// A request to change behaviour, or a question about structure (TOOL-050, Change or architecture):
/// an imperative change verb opening a request of five words or more, a structural keyword, or several
/// clauses.
pub fn is_change_or_architecture(q: &str) -> bool {
    let lower = q.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    const VERBS: [&str; 12] = [
        "add",
        "implement",
        "change",
        "refactor",
        "remove",
        "rename",
        "migrate",
        "support",
        "replace",
        "split",
        "extract",
        "introduce",
    ];
    const STRUCTURE: [&str; 9] = [
        "architecture",
        "depend on",
        "depends on",
        "dependencies between",
        "module structure",
        "layering",
        "fit together",
        "call graph",
        "data flow",
    ];
    let imperative = words.first().is_some_and(|w| VERBS.contains(w)) && words.len() >= 5;
    let structural = STRUCTURE.iter().any(|k| lower.contains(k));
    let clauses =
        lower.matches(" and ").count() + lower.matches(", then ").count() + lower.matches("; ").count();
    imperative || structural || (clauses >= 1 && words.len() >= 12)
}

/// A routing decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Query class.
    pub class: QueryClass,
    /// Paths to run, in fusion order.
    pub paths: Vec<Path>,
    /// One rule decided.
    pub confident: bool,
}

const EXTENSIONS: &[&str] = &[
    "rs", "py", "pyi", "js", "jsx", "mjs", "cjs", "ts", "tsx", "go", "java", "kt", "kts", "c", "h", "cc",
    "cpp", "cxx", "hpp", "hh", "cs", "rb", "php", "swift", "scala", "dart", "ex", "exs", "lua", "sh", "bash",
    "zsh", "md", "rst", "txt", "json", "yaml", "yml", "toml", "xml", "html", "css", "scss", "sql", "proto",
    "graphql", "gradle", "lock", "cfg", "ini", "mod", "sum", "env", "tf", "vue", "svelte",
];

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("router pattern"))
}

fn has_extension(token: &str) -> bool {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    base.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    })
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// An identifier or a qualified name: identifier characters joined by `.`, `::`, `#`, `/` or `->`.
fn is_identifier(q: &str) -> bool {
    let normalised = q.replace("::", ".").replace("->", ".");
    !normalised.is_empty()
        && normalised.split(['.', '#', '/']).all(|p| {
            !p.is_empty()
                && p.chars().all(is_ident_char)
                && !p.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
}

/// The last segment of a qualified name, and the name with `::` kept for qualified symbol matching.
fn symbol_query(q: &str) -> String {
    q.replace("->", "::").replace('#', "::")
}

/// Words that look like code identifiers: snake_case, camelCase, or qualified.
fn identifier_words(q: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in q.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '?' | '!' | '"' | '\'' | '`' | '(' | ')')
    }) {
        let w = w.trim_end_matches('.');
        if w.len() < 3 || !is_identifier(w) {
            continue;
        }
        let snake = w.contains('_') && w.chars().any(|c| c.is_alphabetic());
        let camel = w.chars().skip(1).any(|c| c.is_uppercase()) && w.chars().any(|c| c.is_lowercase());
        let qualified = w.contains("::") || (w.contains('.') && w.split('.').count() > 1);
        if (snake || camel || qualified) && !out.contains(&w.to_string()) {
            out.push(w.to_string());
        }
    }
    out
}

/// Whether a query is shaped like an issue (RET-064): a long text of prose, logs or stack traces. Fifty
/// words or more; or at least four lines and twenty-five words with a stack frame, a code block or a
/// traceback.
pub fn is_issue(q: &str) -> bool {
    let words = q.split_whitespace().count();
    let lines = q.lines().filter(|l| !l.trim().is_empty()).count();
    words >= 50
        || (lines >= 4 && words >= 25 && (q.contains("```") || q.contains("Traceback") || frame(q).is_some()))
}

/// Every stack frame in a text, in order, without repeats (at most `max`).
pub fn frames(q: &str, max: usize) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    for line in q.lines() {
        if let Some(f) = frame(line)
            && !out.contains(&f)
        {
            out.push(f);
        }
        if out.len() >= max {
            break;
        }
    }
    out
}

/// The identifiers an issue names most: code spans first, then snake_case, CamelCase and qualified
/// names in the prose, most frequent first (at most `max`).
fn issue_identifiers(q: &str, max: usize) -> Vec<String> {
    let mut counts: Vec<(String, usize, usize)> = Vec::new();
    let mut add = |w: &str, weight: usize, order: usize| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if w.len() < 3 || !is_identifier(w) {
            return;
        }
        match counts.iter_mut().find(|(x, _, _)| x == w) {
            Some((_, n, _)) => *n += weight,
            None => counts.push((w.to_string(), weight, order)),
        }
    };
    for (i, span) in q.split('`').enumerate() {
        if i % 2 == 1 && !span.contains(char::is_whitespace) {
            add(span.trim_end_matches("()"), 2, i);
        }
    }
    for (i, w) in identifier_words(q).iter().enumerate() {
        add(w, 1, 10_000 + i);
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
    counts.into_iter().take(max).map(|(w, _, _)| w).collect()
}

/// The head of a long text, for models with input limits: up to `max` bytes, cut at a line end.
pub fn head(q: &str, max: usize) -> &str {
    if q.len() <= max {
        return q;
    }
    let mut cut = max;
    while !q.is_char_boundary(cut) {
        cut -= 1;
    }
    let s = &q[..cut];
    s.rfind('\n').map_or(s, |i| &s[..i])
}

/// The issue route (RET-064): every stack frame, the identifiers the issue names, a ranked search over
/// its rarest identifiers, and dense retrieval over its head.
fn issue_plan(q: &str) -> Plan {
    let mut paths: Vec<Path> = frames(q, 8)
        .into_iter()
        .map(|(path, line)| Path::Frame { path, line })
        .collect();
    paths.push(Path::Salient(q.to_string()));
    paths.push(Path::Dense {
        query: head(q, 2_000).to_string(),
        space: Space::Code,
    });
    paths.extend(
        issue_identifiers(q, 12)
            .iter()
            .map(|w| Path::Symbol(symbol_query(w))),
    );
    Plan {
        class: QueryClass::Issue,
        paths,
        confident: false,
    }
}

/// Strong regular-expression signals.
fn looks_like_regex(q: &str) -> bool {
    static STRONG: OnceLock<Regex> = OnceLock::new();
    let strong = re(
        &STRONG,
        r"\\[bdwsDWSB]|\.\*|\.\+|\.\?|\[[^\]]+\]|\(\?[imsx:]|^\^|[^\\]\$$|\{\d+(,\d*)?\}|\\[.()\[\]{}|*+?]|\w\|\w",
    );
    strong.is_match(q) && regex::Regex::new(q).is_ok()
}

/// A stack frame: `File "x.py", line 12`, `at f (src/a.js:3:9)`, `src/main.rs:41:5`.
fn frame(q: &str) -> Option<(String, u32)> {
    static PY: OnceLock<Regex> = OnceLock::new();
    static GENERIC: OnceLock<Regex> = OnceLock::new();
    let py = re(&PY, r#"File "([^"]+)", line (\d+)"#);
    if let Some(c) = py.captures(q) {
        return Some((c[1].to_string(), c[2].parse().ok()?));
    }
    let generic = re(
        &GENERIC,
        r"([A-Za-z0-9_@~.\-/\\]+\.[A-Za-z0-9]{1,8}):(\d+)(?::\d+)?",
    );
    let c = generic.captures(q)?;
    if !has_extension(&c[1]) {
        return None;
    }
    Some((c[1].replace('\\', "/"), c[2].parse().ok()?))
}

/// Printf-style and brace format specifiers.
fn format_specifiers() -> &'static Regex {
    static FMT: OnceLock<Regex> = OnceLock::new();
    re(
        &FMT,
        r"%[-+ #0]*(\d+|\*)?(\.(\d+|\*))?(hh|h|ll|l|L|z|j|t)?[sdifuxXoeEgGcpqv%]|\{[A-Za-z0-9_:.?#]*\}",
    )
}

/// Converts a format string to a pattern: literal text escaped, each specifier matching any text.
pub fn format_to_regex(q: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    for m in format_specifiers().find_iter(q) {
        out.push_str(&regex::escape(&q[last..m.start()]));
        if m.as_str() == "%%" {
            out.push('%');
        } else {
            out.push_str(".+?");
        }
        last = m.end();
    }
    out.push_str(&regex::escape(&q[last..]));
    out
}

/// Whether text reads as an error or log line rather than prose: punctuation that prose rarely has.
fn looks_like_message(q: &str) -> bool {
    static MSG: OnceLock<Regex> = OnceLock::new();
    let msg = re(
        &MSG,
        r#"(^|\s)[A-Z][A-Za-z]*(Error|Exception)\b|^(ERROR|WARN|WARNING|INFO|DEBUG|FATAL|panic)\b|[:=<>{}\[\]()"]|\d{2}:\d{2}"#,
    );
    msg.is_match(q)
}

/// Classifies a query (TOOL-050).
pub fn route(query: &str) -> Plan {
    route_with(query, true)
}

/// [`route`], with the issue route on or off (an ablation, RET-040).
pub fn route_with(query: &str, issue_route: bool) -> Plan {
    let q = query.trim();
    if issue_route && is_issue(q) {
        return issue_plan(q);
    }
    let quoted = q.len() >= 2
        && ["\"", "'", "`"]
            .iter()
            .any(|d| q.starts_with(d) && q.ends_with(d));
    if quoted {
        let inner = &q[1..q.len() - 1];
        return Plan {
            class: QueryClass::Literal,
            paths: vec![Path::Literal {
                text: inner.to_string(),
                word: false,
            }],
            confident: true,
        };
    }
    if let Some((path, line)) = frame(q) {
        let mut paths = vec![Path::Frame { path, line }];
        if q.contains(char::is_whitespace) {
            paths.push(Path::Literal {
                text: q.to_string(),
                word: false,
            });
        }
        return Plan {
            class: QueryClass::Literal,
            paths,
            confident: true,
        };
    }
    let spaced = q.contains(char::is_whitespace);
    if !spaced && (q.contains('/') || q.contains('\\') || has_extension(q)) && !looks_like_regex(q) {
        let clear = has_extension(q) || q.ends_with('/') || q.contains('\\');
        let mut paths = vec![Path::Path(q.replace('\\', "/"))];
        if !clear && is_identifier(q) {
            paths.push(Path::Symbol(symbol_query(q)));
        }
        return Plan {
            class: QueryClass::Path,
            confident: paths.len() == 1,
            paths,
        };
    }
    if looks_like_regex(q) && !(spaced && !looks_like_message(q) && q.split_whitespace().count() > 3) {
        return Plan {
            class: QueryClass::Regex,
            paths: vec![Path::Regex(q.to_string())],
            confident: true,
        };
    }
    if !spaced && is_identifier(q) {
        let last = q
            .rsplit(['.', '#', '/', ':', '>'])
            .next()
            .unwrap_or(q)
            .to_string();
        return Plan {
            class: QueryClass::Identifier,
            paths: vec![
                Path::Symbol(symbol_query(q)),
                Path::Literal {
                    text: last,
                    word: true,
                },
            ],
            confident: true,
        };
    }
    if format_specifiers().is_match(q) && spaced {
        return Plan {
            class: QueryClass::Literal,
            paths: vec![Path::Regex(format_to_regex(q))],
            confident: true,
        };
    }
    if spaced && looks_like_message(q) {
        // An error or log line, or prose with punctuation: run both and fuse (TOOL-052).
        return Plan {
            class: QueryClass::Literal,
            paths: vec![
                Path::Literal {
                    text: q.to_string(),
                    word: false,
                },
                Path::Ranked(q.to_string()),
            ],
            confident: false,
        };
    }
    if !spaced {
        // One token with punctuation: an operator, a fragment of code.
        return Plan {
            class: QueryClass::Literal,
            paths: vec![
                Path::Literal {
                    text: q.to_string(),
                    word: false,
                },
                Path::Ranked(q.to_string()),
            ],
            confident: false,
        };
    }
    let idents = identifier_words(q);
    let change = is_change_or_architecture(q);
    let mut paths = vec![
        Path::Ranked(q.to_string()),
        Path::Dense {
            query: q.to_string(),
            space: Space::Code,
        },
    ];
    if change {
        paths.push(Path::Dense {
            query: q.to_string(),
            space: Space::Text,
        });
    }
    paths.push(Path::Expanded(q.to_string()));
    paths.extend(idents.iter().map(|w| Path::Symbol(symbol_query(w))));
    Plan {
        class: if change {
            QueryClass::Change
        } else {
            QueryClass::Concept
        },
        confident: idents.is_empty() && !change,
        paths,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(q: &str) -> QueryClass {
        route(q).class
    }

    #[test]
    fn issues_take_the_issue_route_with_frames_identifiers_and_dense() {
        let issue = "`Session.resolve_redirects` copies the original request for all subsequent requests\n\n\
            When a 303 is followed by a 307 the method is wrong. Here is what I see when I run it against my \
            server with the default adapter and a retry policy, which is what most users will have:\n\
            ```\nTraceback (most recent call last):\n  File \"requests/sessions.py\", line 120, in resolve_redirects\n\
            prepared_request.method = method\nAttributeError: oops\n```\n\
            The copy happens in `resolve_redirects` before rebuild_method is called on the PreparedRequest.";
        let p = route(issue);
        assert_eq!(p.class, QueryClass::Issue);
        let names: Vec<&str> = p.paths.iter().map(Path::name).collect();
        assert_eq!(names[0], "frame");
        assert!(
            names.contains(&"salient") && names.contains(&"dense"),
            "{names:?}"
        );
        assert!(
            p.paths.contains(&Path::Symbol(symbol_query("resolve_redirects"))),
            "{:?}",
            p.paths
        );
        assert!(
            p.paths.iter().all(|x| !matches!(x, Path::Literal { .. })),
            "no literal path for a long text"
        );
        // Off, the old rules apply: a stack frame makes it Literal.
        assert_eq!(route_with(issue, false).class, QueryClass::Literal);
        // Short queries are unaffected.
        assert_eq!(
            class("how does the session follow redirects"),
            QueryClass::Concept
        );
        assert_eq!(head("line one\nline two\nline three", 12), "line one");
    }

    #[test]
    fn classes() {
        assert_eq!(class("src/lib.rs"), QueryClass::Path);
        assert_eq!(class("Cargo.toml"), QueryClass::Path);
        assert_eq!(class("parse_config"), QueryClass::Identifier);
        assert_eq!(class("Store::new"), QueryClass::Identifier);
        assert_eq!(class("os.path.join"), QueryClass::Identifier);
        assert_eq!(class("\"connection refused\""), QueryClass::Literal);
        assert_eq!(class("panicked at src/main.rs:41:5"), QueryClass::Literal);
        assert_eq!(class("failed to open %s: %d"), QueryClass::Literal);
        assert_eq!(class(r"fn \w+_request"), QueryClass::Regex);
        assert_eq!(class("^import .*os$"), QueryClass::Regex);
        assert_eq!(class("where are retries configured"), QueryClass::Concept);
    }

    #[test]
    fn frames_resolve_to_file_and_line() {
        let p = route(r#"File "pkg/server.py", line 12, in handle"#);
        assert_eq!(
            p.paths[0],
            Path::Frame {
                path: "pkg/server.py".into(),
                line: 12
            }
        );
        let p = route("at handle (src/app.ts:30:7)");
        assert!(matches!(&p.paths[0], Path::Frame { path, line: 30 } if path == "src/app.ts"));
    }

    #[test]
    fn format_strings_become_patterns() {
        let r = format_to_regex("failed to open %s (%d%%)");
        assert_eq!(r, r"failed to open .+? \(.+?%\)");
        assert!(Regex::new(&r).unwrap().is_match("failed to open a.txt (3%)"));
        assert_eq!(format_to_regex("got {} items"), r"got .+? items");
    }

    #[test]
    fn concept_queries_also_look_up_identifiers() {
        let p = route("how does handle_request reach the router");
        assert_eq!(p.class, QueryClass::Concept);
        assert!(!p.confident);
        assert!(p.paths.contains(&Path::Symbol("handle_request".into())));
        // Concept routes hold a dense path and the vocabulary expansion; exact routes never do.
        assert!(p.paths.iter().any(Path::uses_model));
        assert!(
            p.paths
                .contains(&Path::Expanded("how does handle_request reach the router".into()))
        );
        for q in [
            "src/lib.rs",
            "parse_config",
            "\"connection refused\"",
            r"fn \w+_request",
        ] {
            assert!(!route(q).paths.iter().any(Path::uses_model), "{q}");
        }
    }

    #[test]
    fn change_and_architecture_questions_search_documentation_too() {
        let p = route("add rate limiting to the upload endpoint and log rejected requests");
        assert_eq!(p.class, QueryClass::Change);
        assert!(p.paths.contains(&Path::Dense {
            query: "add rate limiting to the upload endpoint and log rejected requests".into(),
            space: Space::Text,
        }));
        assert_eq!(
            route("which modules depend on the storage layer").class,
            QueryClass::Change
        );
        assert_eq!(route("how is the cache invalidated").class, QueryClass::Concept);
        assert_eq!(
            route("add caching").class,
            QueryClass::Concept,
            "too short to be a change request"
        );
    }
}
