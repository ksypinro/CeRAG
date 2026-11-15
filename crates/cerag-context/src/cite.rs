//! Citations: the three forms of Section 6.7, parsing, and extraction from model output (CTX-060,
//! CTX-061, BP-20).
//!
//! - **Compact:** `path:41-78@4f2a9c1`, `path:41@4f2a9c1`, `path@4f2a9c1` (a whole file). The label is
//!   7 to 64 hexadecimal digits of a commit, or `worktree` for an overlay (CTX-065). Without `@label`,
//!   `path:41-78` is accepted as a citation into the scope's commit, marked implicit.
//! - **URI:** `cerag://<repo>@<commit>/<path>#L41-L78`, with the path percent-encoded.
//! - **Structured:** a JSON object with `path` and `commit` (and optionally `repo`, `blob`,
//!   `start_line`, `end_line`, `start_byte`, `end_byte`, `generation`, `overlay`).
//!
//! Extraction finds every citation in free text: structured objects first, then backticked spans
//! (which may hold paths with spaces), then bare tokens. Each citation keeps its byte offset in the
//! text, so findings can be placed in the answer's paragraphs.

use serde::{Deserialize, Serialize};

/// How a citation was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Form {
    /// `path:a-b@commit`.
    Compact,
    /// `cerag://repo@commit/path#La-Lb`.
    Uri,
    /// A JSON object.
    Structured,
}

impl Form {
    /// Lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            Form::Compact => "compact",
            Form::Uri => "uri",
            Form::Structured => "structured",
        }
    }
}

/// A parsed citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    /// How it was written.
    pub form: Form,
    /// The citation as written.
    pub text: String,
    /// Byte offset of the citation in the text it was extracted from.
    pub offset: usize,
    /// Repository name, when stated (URI and structured forms).
    pub repo: Option<String>,
    /// Commit label: hexadecimal digits or `worktree`; `None` for a compact citation without `@`.
    pub commit: Option<String>,
    /// Path.
    pub path: String,
    /// First line, 1-based; `None` for a whole file.
    pub start_line: Option<u32>,
    /// Last line, inclusive.
    pub end_line: Option<u32>,
    /// Blob id, when stated.
    pub blob: Option<String>,
    /// Byte range, when stated: start inclusive, end exclusive.
    pub bytes: Option<(u64, u64)>,
    /// Overlay workspace, when stated.
    pub overlay: Option<String>,
}

impl Citation {
    /// The citation names the working-tree overlay rather than a commit (CTX-065).
    pub fn uncommitted(&self) -> bool {
        self.commit.as_deref() == Some("worktree") || self.overlay.is_some()
    }
}

/// Why a string is not a citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn is_label(s: &str) -> bool {
    s == "worktree"
        || ((7..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

/// `a`, `a-b`: lines, 1-based, ordered.
fn lines(s: &str) -> Option<(u32, u32)> {
    let (a, b) = match s.split_once('-') {
        Some((a, b)) => (a, b),
        None => (s, s),
    };
    if a.is_empty()
        || b.is_empty()
        || !a.bytes().all(|c| c.is_ascii_digit())
        || !b.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
    (a >= 1 && b >= a).then_some((a, b))
}

/// A path is non-empty, relative, without `..` components or NUL.
fn path_ok(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\0')
        && !p.split('/').any(|c| c == ".." || c.is_empty())
}

/// Parses `path(:a(-b)?)?(@label)?`. Without a label, a line range is required.
fn compact(s: &str, offset: usize) -> Result<Citation, ParseError> {
    let s0 = s;
    let (body, label) = match s.rsplit_once('@') {
        Some((b, l)) if is_label(l) => (b, Some(l.to_string())),
        _ => (s, None),
    };
    let (path, range) = match body.rsplit_once(':') {
        Some((p, r)) if lines(r).is_some() => (p, lines(r)),
        Some((_, r)) if !r.is_empty() && r.bytes().all(|c| c.is_ascii_digit() || c == b'-') => {
            return Err(ParseError(format!("`{r}` is not a valid line range")));
        }
        _ => (body, None),
    };
    let path = path.trim_start_matches("./");
    if label.is_none() && range.is_none() {
        return Err(ParseError("a citation needs a line range or `@commit`".into()));
    }
    if !path_ok(path) {
        return Err(ParseError("the path is empty, absolute or has `..`".into()));
    }
    Ok(Citation {
        form: Form::Compact,
        text: s0.to_string(),
        offset,
        repo: None,
        commit: label,
        path: path.to_string(),
        start_line: range.map(|r| r.0),
        end_line: range.map(|r| r.1),
        blob: None,
        bytes: None,
        overlay: None,
    })
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Percent-encodes a path for the URI form: everything but unreserved characters and `/`.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn uri(s: &str, offset: usize) -> Result<Citation, ParseError> {
    let rest = s
        .strip_prefix("cerag://")
        .ok_or_else(|| ParseError("a URI citation starts with cerag://".into()))?;
    // The repository ends at the `@` that is followed by a label and `/`.
    let mut found = None;
    for (i, _) in rest.match_indices('@') {
        let tail = &rest[i + 1..];
        if let Some((label, _)) = tail.split_once('/')
            && is_label(label)
        {
            found = Some(i);
        }
    }
    let at =
        found.ok_or_else(|| ParseError("a URI citation needs `@commit/` after the repository".into()))?;
    let repo = &rest[..at];
    let (label, tail) = rest[at + 1..].split_once('/').unwrap_or_default();
    let (path, frag) = match tail.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (tail, None),
    };
    let path =
        percent_decode(path).ok_or_else(|| ParseError("the path is not valid percent-encoding".into()))?;
    let range = match frag {
        None | Some("") => None,
        Some(f) => {
            let f = f
                .strip_prefix('L')
                .ok_or_else(|| ParseError("the fragment must be #La or #La-Lb".into()))?;
            let r = f.replace("-L", "-");
            Some(lines(&r).ok_or_else(|| ParseError("the fragment must be #La or #La-Lb".into()))?)
        }
    };
    if repo.is_empty() || !path_ok(&path) {
        return Err(ParseError("the repository or the path is not valid".into()));
    }
    Ok(Citation {
        form: Form::Uri,
        text: s.to_string(),
        offset,
        repo: Some(repo.to_string()),
        commit: Some(label.to_string()),
        path,
        start_line: range.map(|r| r.0),
        end_line: range.map(|r| r.1),
        blob: None,
        bytes: None,
        overlay: None,
    })
}

fn structured(v: &serde_json::Value, text: &str, offset: usize) -> Result<Citation, ParseError> {
    let o = v
        .as_object()
        .ok_or_else(|| ParseError("a structured citation is a JSON object".into()))?;
    let s = |k: &str| o.get(k).and_then(|x| x.as_str()).map(String::from);
    let n = |k: &str| o.get(k).and_then(|x| x.as_u64());
    let path = s("path").ok_or_else(|| ParseError("a structured citation needs `path`".into()))?;
    let commit = s("commit").ok_or_else(|| ParseError("a structured citation needs `commit`".into()))?;
    if !path_ok(&path) {
        return Err(ParseError("the path is empty, absolute or has `..`".into()));
    }
    let overlay = s("overlay");
    // The commit of an overlay citation is its base; the citation is into the overlay.
    let label = commit.to_lowercase();
    if !is_label(&label) && label.len() != 40 {
        return Err(ParseError("`commit` is not a commit id".into()));
    }
    let (a, b) = (n("start_line"), n("end_line"));
    let range = match (a, b) {
        (None, None) => None,
        (Some(a), b) => {
            let b = b.unwrap_or(a);
            if a < 1 || b < a || b > u32::MAX as u64 {
                return Err(ParseError("the line range is not valid".into()));
            }
            Some((a as u32, b as u32))
        }
        (None, Some(_)) => return Err(ParseError("`end_line` without `start_line`".into())),
    };
    let bytes = match (n("start_byte"), n("end_byte")) {
        (Some(a), Some(b)) if b >= a => Some((a, b)),
        (None, None) => None,
        _ => return Err(ParseError("the byte range is not valid".into())),
    };
    Ok(Citation {
        form: Form::Structured,
        text: text.to_string(),
        offset,
        repo: s("repo"),
        commit: Some(label),
        path,
        start_line: range.map(|r| r.0),
        end_line: range.map(|r| r.1),
        blob: s("blob"),
        bytes,
        overlay,
    })
}

/// Parses one citation in any form.
pub fn parse(s: &str) -> Result<Citation, ParseError> {
    let t = s.trim().trim_matches('`');
    if t.starts_with('{') {
        let v: serde_json::Value =
            serde_json::from_str(t).map_err(|e| ParseError(format!("not valid JSON: {e}")))?;
        return structured(&v, t, 0);
    }
    if t.starts_with("cerag://") {
        return uri(t, 0);
    }
    compact(t, 0)
}

/// Characters that end a bare citation token in prose.
fn stop(c: char) -> bool {
    c.is_whitespace() || "`'\"()<>[]{},;|*".contains(c)
}

/// Every citation in `text`, in order of offset. Overlapping matches keep the first, widest.
pub fn extract(text: &str) -> Vec<Citation> {
    let mut out: Vec<Citation> = Vec::new();
    let mut taken: Vec<(usize, usize)> = Vec::new();
    let free = |taken: &[(usize, usize)], a: usize, b: usize| taken.iter().all(|&(x, y)| b <= x || a >= y);
    // 1. Structured objects: JSON objects with `path` and `commit`, at any depth.
    let mut i = 0;
    let mut objects = 0;
    while let Some(rel) = text[i..].find('{') {
        let start = i + rel;
        i = start + 1;
        if objects > 1_000 {
            break;
        }
        let mut it = serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>();
        let Some(Ok(v)) = it.next() else { continue };
        let end = start + it.byte_offset();
        objects += 1;
        let mut found = Vec::new();
        collect(&v, &mut found);
        if found.is_empty() {
            continue;
        }
        for o in found {
            if let Ok(c) = structured(o, &text[start..end], start) {
                out.push(c);
            }
        }
        taken.push((start, end));
        i = end;
    }
    // 2. Backticked spans that are citations as a whole (paths may contain spaces).
    let mut pos = 0;
    while let Some(a) = text[pos..].find('`') {
        let a = pos + a;
        let ticks = text[a..].bytes().take_while(|&b| b == b'`').count();
        let open = &text[a..a + ticks];
        let Some(b) = text[a + ticks..].find(open) else {
            break;
        };
        let (s, e) = (a + ticks, a + ticks + b);
        pos = e + ticks;
        if ticks > 2 || !free(&taken, a, pos) {
            continue;
        }
        let inner = &text[s..e];
        if inner.contains('\n') {
            continue;
        }
        let inner_t = inner.trim();
        let lead = inner.len() - inner.trim_start().len();
        let parsed = if inner_t.starts_with("cerag://") {
            uri(inner_t, s + lead)
        } else if inner_t.contains('@') || inner_t.contains(':') {
            compact(inner_t, s + lead)
        } else {
            continue;
        };
        if let Ok(mut c) = parsed {
            // A backticked compact citation without a commit must look like a file path.
            if c.form == Form::Compact && c.commit.is_none() && !looks_like_file(&c.path) {
                continue;
            }
            c.offset = s + lead;
            out.push(c);
            taken.push((a, pos));
        }
    }
    // 3. Bare tokens.
    let bytes = text.as_bytes();
    let mut k = 0;
    while k < text.len() {
        if !text.is_char_boundary(k) {
            k += 1;
            continue;
        }
        let ch = text[k..].chars().next().unwrap_or(' ');
        if stop(ch) {
            k += ch.len_utf8();
            continue;
        }
        let start = k;
        let mut end = k;
        for (j, c) in text[k..].char_indices() {
            if stop(c) {
                break;
            }
            end = k + j + c.len_utf8();
        }
        k = end.max(start + 1);
        if !free(&taken, start, end) {
            continue;
        }
        let mut tok = &text[start..end];
        // Trailing sentence punctuation is not part of a citation.
        while let Some(last) = tok.chars().last()
            && ".:!?".contains(last)
        {
            tok = &tok[..tok.len() - 1];
        }
        if tok.starts_with("cerag://") {
            if let Ok(c) = uri(tok, start) {
                out.push(c);
            }
            continue;
        }
        if !(tok.contains('@') || tok.contains(':')) || tok.contains("://") {
            continue;
        }
        if let Ok(c) = compact(tok, start)
            && (c.commit.is_some() || looks_like_file(&c.path))
            && (c.commit.is_some() || bytes.get(start.wrapping_sub(1)) != Some(&b'@'))
        {
            out.push(c);
        }
    }
    out.sort_by_key(|c| c.offset);
    out
}

/// Structured citation objects within a JSON value.
fn collect<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
    match v {
        serde_json::Value::Object(o) => {
            if o.get("path").is_some_and(|p| p.is_string()) && o.get("commit").is_some_and(|c| c.is_string())
            {
                out.push(v);
            } else {
                for x in o.values() {
                    collect(x, out);
                }
            }
        }
        serde_json::Value::Array(a) => {
            for x in a {
                collect(x, out);
            }
        }
        _ => {}
    }
}

/// A path that names a file: it has an extension or a directory, and is not a URL or a time.
fn looks_like_file(p: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    let ext = name
        .rsplit_once('.')
        .map(|(a, e)| !a.is_empty() && !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()));
    (ext == Some(true) || (p.contains('/') && !name.is_empty()))
        && !p.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// The compact form.
pub fn compact_form(path: &str, start: Option<u32>, end: Option<u32>, label: &str) -> String {
    match (start, end) {
        (Some(a), Some(b)) if a != b => format!("{path}:{a}-{b}@{label}"),
        (Some(a), _) => format!("{path}:{a}@{label}"),
        _ => format!("{path}@{label}"),
    }
}

/// The URI form.
pub fn uri_form(repo: &str, commit: &str, path: &str, start: Option<u32>, end: Option<u32>) -> String {
    let frag = match (start, end) {
        (Some(a), Some(b)) if a != b => format!("#L{a}-L{b}"),
        (Some(a), _) => format!("#L{a}"),
        _ => String::new(),
    };
    format!("cerag://{repo}@{commit}/{}{frag}", percent_encode(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_forms_parse() {
        let c = parse("services/ledger/src/retry.rs:41-78@4f2a9c1").unwrap();
        assert_eq!(
            (c.path.as_str(), c.start_line, c.end_line, c.commit.as_deref()),
            (
                "services/ledger/src/retry.rs",
                Some(41),
                Some(78),
                Some("4f2a9c1")
            )
        );
        let c = parse("a.rs:7@abcdef0").unwrap();
        assert_eq!((c.start_line, c.end_line), (Some(7), Some(7)));
        let c = parse("README.md@worktree").unwrap();
        assert!(c.uncommitted() && c.start_line.is_none());
        let c = parse("cerag://github.com/acme/payments@4f2a9c1e/services/ledger/src/re%20try.rs#L41-L78")
            .unwrap();
        assert_eq!(c.repo.as_deref(), Some("github.com/acme/payments"));
        assert_eq!(
            (c.path.as_str(), c.start_line, c.end_line),
            ("services/ledger/src/re try.rs", Some(41), Some(78))
        );
        let c = parse("cerag://local:/Users/me/x@abcdef01/a.rs#L3").unwrap();
        assert_eq!(
            (c.repo.as_deref(), c.end_line),
            (Some("local:/Users/me/x"), Some(3))
        );
        let c = parse(r#"{"repo":"r","commit":"4f2a9c1e8b7d6a5f4e3d2c1b0a9f8e7d6c5b4a39","path":"a.rs","blob":"9b1d","start_line":41,"end_line":78,"start_byte":1312,"end_byte":2690,"generation":"g-1","overlay":null}"#).unwrap();
        assert_eq!(
            (c.form, c.bytes, c.blob.as_deref()),
            (Form::Structured, Some((1312, 2690)), Some("9b1d"))
        );
        // Implicit commit.
        let c = parse("src/a.py:3-9").unwrap();
        assert!(c.commit.is_none());
    }

    #[test]
    fn invalid_citations_say_why() {
        for (s, why) in [
            ("a.rs:9-3@abcdef0", "line range"),
            ("a.rs:0@abcdef0", "line range"),
            ("../x.rs:1@abcdef0", "path"),
            ("/etc/passwd:1@abcdef0", "path"),
            ("a.rs", "line range or"),
            ("cerag://repo/a.rs#L1", "@commit/"),
            ("cerag://r@abcdef0/a.rs#X1", "fragment"),
            (r#"{"path": "a.rs"}"#, "commit"),
        ] {
            let e = parse(s).unwrap_err();
            assert!(e.0.contains(why), "{s}: {e}");
        }
    }

    #[test]
    fn extraction_finds_citations_in_prose_and_skips_lookalikes() {
        let text = "The retry loop is in `src/net/retry.rs:41-78@4f2a9c1` and is called from \
            src/app.py:10@4f2a9c1, see also `docs/My Guide.md@worktree`.\n\
            Mail me at ada@example.com at 12:30; the server listens on localhost:8080.\n\
            A link: cerag://r@abcdef0/a.rs#L1-L2. An implicit one: src/x.rs:5-6.\n\
            ```json\n{\"locations\": [{\"path\": \"b.rs\", \"commit\": \"abcdef0\", \"start_line\": 2}]}\n```";
        let cs = extract(text);
        let got: Vec<(&str, Form)> = cs.iter().map(|c| (c.path.as_str(), c.form)).collect();
        assert_eq!(
            got,
            [
                ("src/net/retry.rs", Form::Compact),
                ("src/app.py", Form::Compact),
                ("docs/My Guide.md", Form::Compact),
                ("a.rs", Form::Uri),
                ("src/x.rs", Form::Compact),
                ("b.rs", Form::Structured),
            ],
            "{cs:#?}"
        );
        for c in &cs {
            if c.form != Form::Structured {
                assert!(text[c.offset..].starts_with(c.text.trim_matches('`')), "{c:?}");
            }
        }
    }

    #[test]
    fn forms_round_trip() {
        let c = compact_form("a b/c.rs", Some(3), Some(9), "abcdef0");
        assert_eq!(parse(&c).unwrap().path, "a b/c.rs");
        let u = uri_form("local:/x", "abcdef0123", "a b/c.rs", Some(3), Some(3));
        assert_eq!(u, "cerag://local:/x@abcdef0123/a%20b/c.rs#L3");
        let p = parse(&u).unwrap();
        assert_eq!(
            (p.path.as_str(), p.start_line, p.end_line),
            ("a b/c.rs", Some(3), Some(3))
        );
    }

    #[test]
    fn arbitrary_text_never_panics() {
        // A deterministic stream of awkward strings: the fuzz target `citation_extract` covers more.
        let alphabet: Vec<char> = "ab/.:@-#L`{}\"0123456789fe worktree\ncerag://%⟦é"
            .chars()
            .collect();
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..20_000 {
            let len = (x % 40) as usize;
            let mut s = String::new();
            for _ in 0..len {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                s.push(alphabet[(x % alphabet.len() as u64) as usize]);
            }
            let _ = parse(&s);
            for c in extract(&s) {
                assert!(c.offset <= s.len());
            }
        }
    }
}
