//! Path, text and version helpers shared by the parsers.

use crate::Family;

/// The directory of a path (`""` at the root).
pub fn dir_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

/// The last component of a path.
pub fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Joins a relative path to a directory and normalises `.` and `..`. `None` when it leaves the
/// repository or is absolute.
pub fn join(dir: &str, rel: &str) -> Option<String> {
    let rel = rel.trim().replace('\\', "/");
    if rel.starts_with('/') || rel.contains("://") || rel.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// 1-based line of a byte offset.
pub fn line_at(text: &str, byte: usize) -> u32 {
    text.as_bytes()[..byte.min(text.len())]
        .iter()
        .filter(|&&c| c == b'\n')
        .count() as u32
        + 1
}

/// 1-based line of the first line that contains `needle` after the line containing `after` (when
/// given); 0 when not found.
pub fn line_of(text: &str, needle: &str, after: Option<&str>) -> u32 {
    let start = after.and_then(|a| text.find(a)).unwrap_or(0);
    match text[start..].find(needle) {
        Some(i) => line_at(text, start + i),
        None => text.find(needle).map(|i| line_at(text, i)).unwrap_or(0),
    }
}

/// A key's line in TOML-like text: the first line, after the `[section]` header if given, that starts
/// with the key (bare or quoted).
pub fn key_line(text: &str, section: Option<&str>, key: &str) -> u32 {
    let mut in_section = section.is_none();
    for (i, l) in text.lines().enumerate() {
        let t = l.trim();
        if let Some(s) = section
            && t.starts_with('[')
        {
            let h = t.trim_start_matches('[').trim_end_matches(']').trim();
            in_section = h == s;
            continue;
        }
        if in_section {
            let k = t.trim_start_matches('"').trim_start_matches('\'');
            if k.starts_with(key)
                && k[key.len()..]
                    .trim_start_matches(['"', '\''])
                    .trim_start()
                    .starts_with(['=', '.', ' '])
            {
                return i as u32 + 1;
            }
        }
    }
    0
}

/// A name normalised for matching within a family: PEP 503 for Python, case-insensitive for .NET,
/// `-` and `_` equal for Cargo.
pub fn norm_name(family: Family, name: &str) -> String {
    match family {
        Family::Python => {
            let mut out = String::new();
            let mut sep = false;
            for c in name.chars() {
                if matches!(c, '-' | '_' | '.') {
                    sep = true;
                } else {
                    if sep && !out.is_empty() {
                        out.push('-');
                    }
                    sep = false;
                    out.extend(c.to_lowercase());
                }
            }
            out
        }
        Family::Dotnet | Family::Native => name.to_ascii_lowercase(),
        Family::Rust => name.replace('_', "-"),
        _ => name.to_string(),
    }
}

/// A glob set over directories, or `None` when no pattern is valid.
pub fn globset(globs: &[String]) -> Option<globset::GlobSet> {
    let mut b = globset::GlobSetBuilder::new();
    let mut any = false;
    for g in globs {
        let g = g.trim().trim_end_matches('/');
        let g = g.strip_prefix("./").unwrap_or(g);
        if let Ok(glob) = globset::GlobBuilder::new(g).literal_separator(true).build() {
            b.add(glob);
            any = true;
        }
    }
    if any { b.build().ok() } else { None }
}

fn parts(v: &str) -> Vec<u64> {
    v.trim_start_matches(['v', '=', ' '])
        .split(['.', '-', '+'])
        .map_while(|p| p.parse::<u64>().ok())
        .collect()
}

/// Compares dotted numeric versions (`1.10.0` after `1.9.3`); non-numeric tails are ignored.
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    parts(a).cmp(&parts(b))
}

/// Whether `version` satisfies a simple requirement: exact, `^`, `~`, `>=`, `<`, `*`, ranges joined
/// by `,` or spaces, Cargo's default caret. Anything not understood is treated as satisfied.
pub fn satisfies(version: &str, requirement: &str) -> bool {
    let v = parts(version);
    if v.is_empty() {
        return true;
    }
    let req = requirement.trim();
    if req.is_empty() || req == "*" || req == "latest" {
        return true;
    }
    for alt in req.split("||") {
        let ok = alt
            .split([',', ' '])
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .all(|c| one(&v, c));
        if ok {
            return true;
        }
    }
    false
}

fn one(v: &[u64], c: &str) -> bool {
    let (op, rest) = if let Some(r) = c.strip_prefix(">=") {
        (">=", r)
    } else if let Some(r) = c.strip_prefix("<=") {
        ("<=", r)
    } else if let Some(r) = c.strip_prefix("==") {
        ("=", r)
    } else if let Some(r) = c.strip_prefix("~=") {
        ("~", r)
    } else if let Some(r) = c.strip_prefix('>') {
        (">", r)
    } else if let Some(r) = c.strip_prefix('<') {
        ("<", r)
    } else if let Some(r) = c.strip_prefix('^') {
        ("^", r)
    } else if let Some(r) = c.strip_prefix('~') {
        ("~", r)
    } else if let Some(r) = c.strip_prefix('=') {
        ("=", r)
    } else {
        ("^", c)
    };
    let r = parts(rest.trim_end_matches(".*").trim_end_matches(".x"));
    if r.is_empty() {
        return true;
    }
    let cmp = |a: &[u64], b: &[u64]| {
        let n = a.len().max(b.len());
        let pad = |x: &[u64]| {
            let mut x = x.to_vec();
            x.resize(n, 0);
            x
        };
        pad(a).cmp(&pad(b))
    };
    use std::cmp::Ordering::*;
    match op {
        ">=" => cmp(v, &r) != Less,
        "<=" => cmp(v, &r) != Greater,
        ">" => cmp(v, &r) == Greater,
        "<" => cmp(v, &r) == Less,
        "=" => v.starts_with(&r) || cmp(v, &r) == Equal,
        "~" => cmp(v, &r) != Less && v.first() == r.first() && (r.len() < 2 || v.get(1) == r.get(1)),
        _ => {
            // Caret: the leftmost non-zero component is fixed.
            if cmp(v, &r) == Less {
                return false;
            }
            let fixed = r.iter().position(|&x| x != 0).map(|i| i + 1).unwrap_or(r.len());
            v.iter().take(fixed).eq(r.iter().take(fixed))
        }
    }
}

/// Picks the best of several candidate versions for a requirement: the highest that satisfies it,
/// else the highest.
pub fn pick<'a>(candidates: &[&'a str], requirement: &str) -> Option<&'a str> {
    let mut ok: Vec<&str> = candidates
        .iter()
        .copied()
        .filter(|v| satisfies(v, requirement))
        .collect();
    if ok.is_empty() {
        ok = candidates.to_vec();
    }
    ok.into_iter().max_by(|a, b| version_cmp(a, b))
}

/// Strips `#` comments outside quotes from one line.
pub fn strip_hash_comment(line: &str) -> &str {
    let mut quote = None;
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), x) if x == q => quote = None,
            (None, '#') => return &line[..i],
            _ => {}
        }
    }
    line
}

/// The string literals in `text` (double or single quoted, no escapes beyond `\"`).
pub fn quoted(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let q = b[i];
        if q == b'"' || q == b'\'' {
            let start = i + 1;
            let mut j = start;
            while j < b.len() && b[j] != q && b[j] != b'\n' {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            if j < b.len() && b[j] == q {
                out.push((start, text[start..j].to_string()));
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements_and_versions() {
        assert!(satisfies("1.4.2", "^1.2"));
        assert!(!satisfies("2.0.0", "^1.2"));
        assert!(satisfies("0.3.9", "^0.3"));
        assert!(!satisfies("0.4.0", "^0.3"));
        assert!(satisfies("1.2.9", "~1.2.3"));
        assert!(!satisfies("1.3.0", "~1.2.3"));
        assert!(satisfies("2.31.0", ">=2.0,<3"));
        assert!(!satisfies("3.1.0", ">=2.0,<3"));
        assert!(satisfies("1.0.0", "1.0.0"));
        assert!(satisfies("4.17.21", "^4.17.0 || ^5"));
        assert_eq!(pick(&["1.0.0", "2.1.0", "1.5.0"], "^1"), Some("1.5.0"));
        assert_eq!(pick(&["1.0.0", "2.1.0"], "^9"), Some("2.1.0"));
        assert_eq!(norm_name(Family::Python, "Foo_Bar.baz"), "foo-bar-baz");
        assert_eq!(join("a/b", "../c/./d"), Some("a/c/d".into()));
        assert_eq!(join("a", "../../x"), None);
        assert_eq!(
            key_line("[deps]\nserde = \"1\"\n[dev]\nserde = 2\n", Some("dev"), "serde"),
            4
        );
    }
}
