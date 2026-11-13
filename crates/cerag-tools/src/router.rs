//! Router v0 (TOOL-050 to TOOL-053): deterministic rules that classify a query and choose retrieval
//! paths.
//!
//! | Class | Signals | Paths |
//! |---|---|---|
//! | Path | path separators or a known file extension, no spaces | path, then symbol when unsure |
//! | Identifier | one token of identifier characters, or a qualified name (`.`, `::`, `#`, `/`, `->`) | symbol, literal (whole word) |
//! | Literal | quoted text, a stack frame, a format string, an error or log line | literal (stack frames resolve to file and line; format strings become patterns) |
//! | Regex | regular-expression syntax that is not prose | regex |
//! | Concept | natural language | ranked (BM25F), plus symbol for identifier-like words |
//!
//! Dense retrieval does not exist yet, so Concept queries go to BM25F; Path, Identifier, Literal and Regex
//! queries never use an embedding model (TOOL-051). When no rule is decisive the router runs several
//! paths and fuses them (TOOL-052). Change and architecture questions are treated as Concept queries
//! until the graph and repository map can serve them (BP-14, BP-18).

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
    /// A stack frame: open the file at the line.
    Frame {
        /// Path as written in the frame.
        path: String,
        /// Line.
        line: u32,
    },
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
            Path::Frame { .. } => "frame",
        }
    }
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
    let q = query.trim();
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
    let mut paths = vec![Path::Ranked(q.to_string())];
    paths.extend(idents.iter().map(|w| Path::Symbol(symbol_query(w))));
    Plan {
        class: QueryClass::Concept,
        confident: idents.is_empty(),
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
        assert_eq!(p.paths[1], Path::Symbol("handle_request".into()));
    }
}
