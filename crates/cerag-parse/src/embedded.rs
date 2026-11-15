//! Embedded languages (ING-025): Markdown code fences, `<script>` blocks in HTML, Vue, Svelte and Astro
//! files, and Jupyter notebook cells.
//!
//! Each region is parsed with its own language and every range is mapped back to a byte offset in the
//! host blob (ING-023). Fences and script blocks are contiguous, so the mapping is a shift. Notebook
//! cells are JSON strings with escapes, so a per-byte table maps decoded text back to the raw JSON.
//! Not handled yet: SQL inside string literals and template languages.

use crate::extract::{ExtractOptions, empty_segment};
use crate::registry::{Language, Registry};
use cerag_facts::{FactSegment, Precision, Range, Region};
use regex::Regex;
use std::sync::OnceLock;

/// Host formats whose regions are extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// Markdown.
    Markdown,
    /// HTML and single-file components.
    Html,
    /// Jupyter notebook.
    Notebook,
}

impl Host {
    /// The host format of a path, if any.
    pub fn of(path: &str) -> Option<Host> {
        let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
        match ext.as_str() {
            "md" | "markdown" | "mdx" => Some(Host::Markdown),
            "html" | "htm" | "xhtml" | "vue" | "svelte" | "astro" => Some(Host::Html),
            "ipynb" => Some(Host::Notebook),
            _ => None,
        }
    }

    /// Name used as the segment's language.
    pub fn name(self) -> &'static str {
        match self {
            Host::Markdown => "markdown",
            Host::Html => "html",
            Host::Notebook => "notebook",
        }
    }
}

/// Extractor ID for embedded extraction: it depends on every language's pack.
pub fn extractor() -> String {
    format!("facts/embedded/{}", Registry::builtin().hash())
}

/// A language for a fence info string or a script `lang`/`type` attribute.
fn by_alias<'a>(reg: &'a Registry, tag: &str) -> Option<&'a Language> {
    let t = tag
        .trim()
        .trim_start_matches('{')
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let t = t
        .split(|c: char| c == ',' || c == '}' || c.is_whitespace())
        .next()
        .unwrap_or("");
    let t = match t {
        "js" | "node" | "jsx" | "module" | "text/javascript" | "application/javascript" => "javascript",
        "ts" => "typescript",
        "py" | "python3" | "ipython" | "ipython3" => "python",
        "sh" | "shell" | "zsh" | "console" | "shell-session" => "bash",
        "c++" | "cxx" => "cpp",
        "cs" | "c#" => "csharp",
        "rb" => "ruby",
        "kt" | "kts" => "kotlin",
        "golang" => "go",
        "rs" => "rust",
        "proto" => "protobuf",
        "gql" => "graphql",
        other => other,
    };
    reg.get(t).or_else(|| {
        reg.languages()
            .iter()
            .find(|l| l.extensions.iter().any(|e| e == t))
    })
}

/// A region found in a host: language, contiguous source span (or a decoded text with a map).
struct Found<'a> {
    lang: &'a Language,
    kind: &'static str,
    range: Range,
    text: String,
    /// Raw blob offset for each decoded byte, plus one entry for the end. `None`: contiguous at `range.start`.
    map: Option<Vec<u32>>,
}

fn markdown<'a>(reg: &'a Registry, src: &str) -> Vec<Found<'a>> {
    let mut out = Vec::new();
    let mut lines = Vec::new();
    let mut pos = 0;
    for l in src.split_inclusive('\n') {
        lines.push((pos, l));
        pos += l.len();
    }
    let mut i = 0;
    while i < lines.len() {
        let (_, l) = lines[i];
        let t = l.trim_start_matches(' ');
        let indent = l.len() - t.len();
        let fence_char = t.chars().next();
        if indent <= 3 && matches!(fence_char, Some('`') | Some('~')) {
            let c = fence_char.expect("checked");
            let n = t.chars().take_while(|x| *x == c).count();
            if n >= 3 {
                let info = t[n..].trim();
                let close = (i + 1..lines.len()).find(|&j| {
                    let u = lines[j].1.trim_start_matches(' ');
                    lines[j].1.len() - u.len() <= 3
                        && u.chars().take_while(|x| *x == c).count() >= n
                        && u.trim_start_matches(c).trim().is_empty()
                });
                let end_line = close.unwrap_or(lines.len());
                if let Some(lang) = by_alias(reg, info) {
                    let start = if i + 1 < lines.len() {
                        lines[i + 1].0
                    } else {
                        src.len()
                    };
                    let end = if end_line < lines.len() {
                        lines[end_line].0
                    } else {
                        src.len()
                    };
                    if start < end {
                        out.push(Found {
                            lang,
                            kind: "markdown-fence",
                            range: Range::new(start, end),
                            text: src[start..end].to_string(),
                            map: None,
                        });
                    }
                }
                i = end_line + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn html<'a>(reg: &'a Registry, src: &str) -> Vec<Found<'a>> {
    static RE: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?is)<script\b([^>]*)>(.*?)</script\s*>").expect("valid"));
    let attr = ATTR.get_or_init(|| Regex::new(r#"(?i)\b(lang|type)\s*=\s*["']?([\w/+.-]+)"#).expect("valid"));
    let mut out = Vec::new();
    for cap in re.captures_iter(src) {
        let attrs = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let body = cap.get(2).expect("group");
        let mut tag = "javascript".to_string();
        for a in attr.captures_iter(attrs) {
            let v = a[2].to_ascii_lowercase();
            if &a[1].to_ascii_lowercase() == "lang" {
                tag = v;
            } else if v != "module" && v != "text/javascript" && v != "application/javascript" {
                tag = v; // JSON, templates and other types do not map to a language
            }
        }
        if let Some(lang) = by_alias(reg, &tag)
            && !body.as_str().trim().is_empty()
        {
            out.push(Found {
                lang,
                kind: "html-script",
                range: Range::new(body.start(), body.end()),
                text: body.as_str().to_string(),
                map: None,
            });
        }
    }
    out
}

// --- A small JSON reader that keeps the byte span of every string -------------------------------

enum J {
    Obj(Vec<(String, J)>),
    Arr(Vec<J>),
    Str(usize, usize),
    Other,
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
    depth: u32,
}

impl Reader<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Option<J> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        self.ws();
        let v = match *self.b.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.ws();
                    if self.b.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        break;
                    }
                    let J::Str(s, e) = self.value()? else { return None };
                    let key = decode(&self.b[s..e])?.0;
                    self.ws();
                    if self.b.get(self.i) != Some(&b':') {
                        return None;
                    }
                    self.i += 1;
                    let v = self.value()?;
                    items.push((key, v));
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                J::Obj(items)
            }
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.ws();
                    if self.b.get(self.i) == Some(&b']') {
                        self.i += 1;
                        break;
                    }
                    items.push(self.value()?);
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                J::Arr(items)
            }
            b'"' => {
                let start = self.i + 1;
                let mut j = start;
                while j < self.b.len() && self.b[j] != b'"' {
                    j += if self.b[j] == b'\\' { 2 } else { 1 };
                }
                if j >= self.b.len() {
                    return None;
                }
                self.i = j + 1;
                J::Str(start, j)
            }
            _ => {
                while self.i < self.b.len() && !matches!(self.b[self.i], b',' | b'}' | b']') {
                    self.i += 1;
                }
                J::Other
            }
        };
        self.depth -= 1;
        Some(v)
    }
}

/// Decodes a JSON string body, returning the text and, for each decoded byte, its raw offset (plus the end).
fn decode(raw: &[u8]) -> Option<(String, Vec<u32>)> {
    let mut out = String::new();
    let mut map = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let start = i;
        let c = if raw[i] == b'\\' {
            let e = *raw.get(i + 1)?;
            i += 2;
            match e {
                b'n' => '\n',
                b't' => '\t',
                b'r' => '\r',
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'/' => '/',
                b'\\' => '\\',
                b'"' => '"',
                b'u' => {
                    let hex = |k: usize| {
                        std::str::from_utf8(raw.get(k..k + 4)?)
                            .ok()
                            .and_then(|h| u32::from_str_radix(h, 16).ok())
                    };
                    let mut cp = hex(i)?;
                    i += 4;
                    if (0xD800..0xDC00).contains(&cp) && raw.get(i..i + 2) == Some(b"\\u") {
                        let lo = hex(i + 2)?;
                        cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                        i += 6;
                    }
                    char::from_u32(cp)?
                }
                _ => return None,
            }
        } else {
            let s = std::str::from_utf8(&raw[i..raw.len().min(i + 4)])
                .or_else(|e| std::str::from_utf8(&raw[i..i + e.valid_up_to()]))
                .ok()?;
            let ch = s.chars().next()?;
            i += ch.len_utf8();
            ch
        };
        for _ in 0..c.len_utf8() {
            map.push(start as u32);
        }
        out.push(c);
    }
    map.push(raw.len() as u32);
    Some((out, map))
}

fn get<'a>(obj: &'a J, key: &str) -> Option<&'a J> {
    match obj {
        J::Obj(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn notebook<'a>(reg: &'a Registry, bytes: &[u8]) -> Vec<Found<'a>> {
    let mut r = Reader {
        b: bytes,
        i: 0,
        depth: 0,
    };
    let Some(root) = r.value() else { return Vec::new() };
    let string = |j: &J| match j {
        J::Str(s, e) => decode(&bytes[*s..*e]).map(|(t, _)| t),
        _ => None,
    };
    let meta = get(&root, "metadata");
    let lang_name = meta
        .and_then(|m| get(m, "kernelspec"))
        .and_then(|k| get(k, "language"))
        .and_then(string)
        .or_else(|| {
            meta.and_then(|m| get(m, "language_info"))
                .and_then(|l| get(l, "name"))
                .and_then(string)
        })
        .unwrap_or_else(|| "python".into());
    let Some(lang) = by_alias(reg, &lang_name) else {
        return Vec::new();
    };
    let Some(J::Arr(cells)) = get(&root, "cells") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for cell in cells {
        if get(cell, "cell_type").and_then(string).as_deref() != Some("code") {
            continue;
        }
        let parts: Vec<(usize, usize)> = match get(cell, "source") {
            Some(J::Str(s, e)) => vec![(*s, *e)],
            Some(J::Arr(items)) => items
                .iter()
                .filter_map(|j| {
                    if let J::Str(s, e) = j {
                        Some((*s, *e))
                    } else {
                        None
                    }
                })
                .collect(),
            _ => continue,
        };
        let (mut text, mut map) = (String::new(), Vec::new());
        for (s, e) in &parts {
            let Some((t, m)) = decode(&bytes[*s..*e]) else {
                continue;
            };
            text.push_str(&t);
            map.extend(m[..m.len() - 1].iter().map(|x| x + *s as u32));
        }
        let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
            continue;
        };
        map.push(last.1 as u32);
        if text.trim().is_empty() {
            continue;
        }
        out.push(Found {
            lang,
            kind: "notebook-cell",
            range: Range::new(first.0, last.1),
            text,
            map: Some(map),
        });
    }
    out
}

fn remap(r: &mut Range, shift: u32, map: Option<&[u32]>) {
    match map {
        None => {
            r.start += shift;
            r.end += shift;
        }
        Some(m) => {
            let n = m.len() - 1; // decoded length
            let s = r.start as usize;
            let e = r.end as usize;
            r.start = m[s.min(n)];
            // The raw end is just after the last decoded byte: the start of the next one.
            r.end = if e == 0 { m[0] } else { m[e.min(n)] };
        }
    }
}

/// Extracts every region of a host file into one segment (language = the host format, tier 3).
pub fn extract_host(reg: &Registry, host: Host, bytes: &[u8], opts: &ExtractOptions) -> FactSegment {
    let mut seg = empty_segment(host.name(), 3, &extractor(), Precision::Syntax, bytes);
    let src = String::from_utf8_lossy(bytes);
    if host == Host::Markdown {
        let (sections, links) = crate::docs::markdown(&src);
        seg.sections = sections;
        seg.links = links;
    }
    let found = match host {
        Host::Markdown => markdown(reg, &src),
        Host::Html => html(reg, &src),
        Host::Notebook => notebook(reg, bytes),
    };
    for f in found {
        let region = seg.regions.len() as u32;
        seg.regions.push(Region {
            language: f.lang.name.clone(),
            range: f.range,
            kind: f.kind.to_string(),
        });
        let part = crate::extract_text(f.lang, f.text.as_bytes(), opts);
        let Ok(mut part) = part else { continue };
        let shift = f.range.start;
        let map = f.map.as_deref();
        let id_base = seg.outline.len() as u32;
        let scope_base = seg.scopes.len() as u32;
        for s in &mut part.outline {
            remap(&mut s.name_range, shift, map);
            remap(&mut s.body_range, shift, map);
            s.id += id_base;
            s.parent = s.parent.map(|p| p + id_base);
            s.region = Some(region);
        }
        for o in &mut part.occurrences {
            remap(&mut o.range, shift, map);
            o.enclosing = o.enclosing.map(|p| p + id_base);
            // Region scope 0 becomes a child scope of the host file.
            o.binding = o.binding.map(|(s, b)| (s + scope_base, b));
        }
        for i in &mut part.imports {
            remap(&mut i.range, shift, map);
        }
        for (k, sc) in part.scopes.iter_mut().enumerate() {
            remap(&mut sc.range, shift, map);
            sc.parent = Some(match sc.parent {
                Some(p) => p + scope_base,
                None if k == 0 => 0,
                None => scope_base,
            });
            for b in &mut sc.bindings {
                remap(&mut b.name_range, shift, map);
                b.symbol = b.symbol.map(|x| x + id_base);
            }
        }
        for r in part.comments.iter_mut().chain(part.strings.iter_mut()) {
            remap(r, shift, map);
        }
        for r in &mut part.parse_status.error_ranges {
            remap(r, shift, map);
        }
        seg.parse_status.error_count += part.parse_status.error_count;
        seg.parse_status
            .error_ranges
            .extend(part.parse_status.error_ranges);
        seg.parse_status.error_ranges.truncate(100);
        if seg.parse_status.incomplete.is_none() {
            seg.parse_status.incomplete = part.parse_status.incomplete;
        }
        seg.outline.extend(part.outline);
        seg.occurrences.extend(part.occurrences);
        seg.imports.extend(part.imports);
        seg.scopes.extend(part.scopes);
        seg.comments.extend(part.comments);
        seg.strings.extend(part.strings);
    }
    crate::docs::annotate(&mut seg, bytes);
    seg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_strings_map_back_to_raw_offsets() {
        let raw = format!("a\\nb\\{}00e9\\\"c", 'u');
        let raw = raw.as_bytes();
        let (t, m) = decode(raw).unwrap();
        assert_eq!(t, "a\nb\u{e9}\"c");
        assert_eq!(m, [0, 1, 3, 4, 4, 10, 12, 13]);
    }
}
