//! Bazel, statically: `MODULE.bazel`, `WORKSPACE`, and `BUILD` files. Macros are not expanded, so
//! targets they create are not seen; rule calls written in the BUILD file are.

use crate::util::{dir_of, quoted};
use crate::{Builder, DepScope, Family, TargetKind, VisibilityRule};

/// Keyword arguments with their string values.
pub(crate) type Kwargs = Vec<(String, Vec<String>)>;

/// Top-level calls of a Starlark file: (function, keyword arguments, line).
pub(crate) fn calls(text: &str) -> Vec<(String, Kwargs, u32)> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut line_start = 0usize;
    let mut line = 1u32;
    let mut i = 0usize;
    while i < b.len() {
        if i == line_start && (b[i].is_ascii_alphabetic() || b[i] == b'_') {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            let name = text[s..i].to_string();
            if i < b.len() && b[i] == b'(' {
                // Find the matching parenthesis, skipping strings and comments.
                let open = i;
                let mut depth = 0i32;
                let mut q: Option<u8> = None;
                let at = line;
                while i < b.len() {
                    let c = b[i];
                    if c == b'\n' {
                        line += 1;
                        line_start = i + 1;
                    }
                    match q {
                        Some(qc) => {
                            if c == b'\\' {
                                i += 1;
                            } else if c == qc {
                                q = None;
                            }
                        }
                        None => match c {
                            b'"' | b'\'' => q = Some(c),
                            b'#' => {
                                while i < b.len() && b[i] != b'\n' {
                                    i += 1;
                                }
                                continue;
                            }
                            b'(' | b'[' | b'{' => depth += 1,
                            b')' | b']' | b'}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        },
                    }
                    i += 1;
                }
                let inner = &text[open + 1..i.min(text.len())];
                out.push((name, kwargs(inner), at));
            }
            continue;
        }
        if b[i] == b'\n' {
            line += 1;
            line_start = i + 1;
        }
        i += 1;
    }
    out
}

/// Splits call arguments at top-level commas into `key = value` pairs; values are their string
/// literals.
fn kwargs(inner: &str) -> Kwargs {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut q: Option<char> = None;
    let mut cur = String::new();
    for c in inner.chars() {
        match q {
            Some(qc) => {
                cur.push(c);
                if c == qc {
                    q = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    q = Some(c);
                    cur.push(c);
                }
                '(' | '[' | '{' => {
                    depth += 1;
                    cur.push(c);
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    cur.push(c);
                }
                ',' if depth == 0 => parts.push(std::mem::take(&mut cur)),
                _ => cur.push(c),
            },
        }
    }
    parts.push(cur);
    parts
        .into_iter()
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            let k = k.trim();
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            let vals: Vec<String> = quoted(v).into_iter().map(|(_, s)| s).collect();
            let vals = if vals.is_empty() {
                vec![v.trim().to_string()]
            } else {
                vals
            };
            Some((k.to_string(), vals))
        })
        .collect()
}

fn get<'a>(kw: &'a [(String, Vec<String>)], k: &str) -> Option<&'a [String]> {
    kw.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_slice())
}

fn bazel_project(b: &mut Builder<'_>, dir: &str, path: &str) -> u32 {
    let mut d = dir;
    loop {
        if let Some(p) = b.at(d, Family::Bazel) {
            return p;
        }
        if d.is_empty() {
            break;
        }
        d = dir_of(d);
    }
    let p = b.project("", Family::Bazel, "bazel", path, "");
    b.g.projects[p as usize].kind = "workspace".into();
    p
}

/// A label relative to package `pkg`, in full form (`//pkg:name`); `None` for external labels.
pub(crate) fn label(pkg: &str, l: &str) -> Option<String> {
    if l.starts_with('@') {
        return None;
    }
    if let Some(n) = l.strip_prefix(':') {
        return Some(format!("//{pkg}:{n}"));
    }
    if let Some(rest) = l.strip_prefix("//") {
        return Some(match rest.split_once(':') {
            Some(_) => l.to_string(),
            None => format!("//{rest}:{}", rest.rsplit('/').next().unwrap_or(rest)),
        });
    }
    (!l.contains('/') && !l.contains('.')).then(|| format!("//{pkg}:{l}"))
}

/// `BUILD` and `BUILD.bazel`.
pub fn build(b: &mut Builder<'_>, path: &str, text: &str) {
    let dir = dir_of(path).to_string();
    let p = bazel_project(b, &dir, path);
    // Labels are relative to the Bazel workspace root.
    let ws = b.g.projects[p as usize].root.clone();
    let pkg = if ws.is_empty() {
        dir.clone()
    } else {
        dir.strip_prefix(&ws)
            .unwrap_or(&dir)
            .trim_start_matches('/')
            .to_string()
    };
    let mut defaults: Vec<String> = Vec::new();
    for (rule, kw, line) in calls(text) {
        if rule == "package" {
            if let Some(v) = get(&kw, "default_visibility") {
                defaults = v.to_vec();
            }
            continue;
        }
        let Some(name) = get(&kw, "name").and_then(|v| v.first()).cloned() else {
            continue;
        };
        if rule == "load" || rule.contains('.') {
            continue;
        }
        let kind = if rule.ends_with("_test") || rule == "test_suite" {
            TargetKind::Test
        } else if rule.ends_with("_binary") {
            TargetKind::Binary
        } else if rule.ends_with("_library") || rule == "cc_import" {
            TargetKind::Library
        } else {
            TargetKind::Other
        };
        let full = format!("//{pkg}:{name}");
        let src = get(&kw, "srcs")
            .and_then(|s| s.first())
            .and_then(|s| crate::util::join(&dir, s))
            .unwrap_or_else(|| dir.clone());
        let t = b.target(p, &full, kind, &src, path, &rule);
        for d in get(&kw, "deps").into_iter().flatten() {
            if let Some(l) = label(&pkg, d) {
                b.link_names.push((Family::Bazel, t, l));
            }
        }
        let vis = get(&kw, "visibility")
            .map(|v| v.to_vec())
            .unwrap_or_else(|| defaults.clone());
        if !vis.is_empty() {
            b.g.visibility.push(VisibilityRule {
                source: path.to_string(),
                line,
                kind: "bazel_visibility".into(),
                subject: full,
                targets: vis,
            });
        }
    }
}

/// `MODULE.bazel`: the module and its `bazel_dep`s.
pub fn module(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let p = b.project(&root, Family::Bazel, "bazel", path, "");
    b.g.projects[p as usize].manifest = path.to_string();
    for (f, kw, line) in calls(text) {
        match f.as_str() {
            "module" => {
                if let Some(n) = get(&kw, "name").and_then(|v| v.first()) {
                    b.g.projects[p as usize].name = n.clone();
                }
                if let Some(v) = get(&kw, "version").and_then(|v| v.first()) {
                    b.g.projects[p as usize].version = Some(v.clone());
                }
            }
            "bazel_dep" => {
                let Some(n) = get(&kw, "name").and_then(|v| v.first()).cloned() else {
                    continue;
                };
                let v = get(&kw, "version")
                    .and_then(|v| v.first())
                    .cloned()
                    .unwrap_or_default();
                let dev = get(&kw, "dev_dependency").is_some_and(|d| d.iter().any(|x| x == "True"));
                b.dep(
                    p,
                    &n,
                    &v,
                    if dev { DepScope::Dev } else { DepScope::Prod },
                    path,
                    line,
                    None,
                );
                if !v.is_empty()
                    && let Some(d) = b.g.dependencies.last_mut()
                    && d.name == n
                {
                    d.version = Some(v);
                }
            }
            _ => {}
        }
    }
}

/// `WORKSPACE`: the workspace name and archive repositories.
pub fn workspace(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let p = b.project(&root, Family::Bazel, "bazel", path, "");
    b.g.projects[p as usize].kind = "workspace".into();
    for (f, kw, line) in calls(text) {
        match f.as_str() {
            "workspace" => {
                if let Some(n) = get(&kw, "name").and_then(|v| v.first()) {
                    b.g.projects[p as usize].name = n.clone();
                }
            }
            "http_archive" | "git_repository" | "new_git_repository" | "maven_install" => {
                let Some(n) = get(&kw, "name").and_then(|v| v.first()).cloned() else {
                    continue;
                };
                let req = get(&kw, "tag")
                    .or_else(|| get(&kw, "strip_prefix"))
                    .and_then(|v| v.first())
                    .cloned()
                    .unwrap_or_default();
                b.dep(p, &n, &req, DepScope::Prod, path, line, None);
            }
            _ => {}
        }
    }
}
