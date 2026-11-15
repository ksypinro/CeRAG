//! Visibility and layering rules (GRA-073): TypeScript project references (`tsconfig.json`), Java module
//! exports and requires (`module-info.java`), and import-linter contracts (`.importlinter`,
//! `setup.cfg`, `pyproject.toml`). Bazel visibility is read with the BUILD files.

use crate::util::{dir_of, join, line_at};
use crate::{Builder, VisibilityRule};

/// JSON with comments and trailing commas, as tsconfig allows.
pub(crate) fn strip_jsonc(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
        } else if c == b'"' {
            in_str = true;
            out.push(c);
            i += 1;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                if b[i] == b'\n' {
                    out.push(b'\n');
                }
                i += 1;
            }
            i += 2;
        } else if c == b',' {
            // A trailing comma before `}` or `]` is dropped.
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if !(j < b.len() && (b[j] == b'}' || b[j] == b']')) {
                out.push(c);
            }
            i += 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `tsconfig.json`: `references` limit what a composite project may import.
pub fn tsconfig(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: serde_json::Value = match serde_json::from_str(&strip_jsonc(text)) {
        Ok(v) => v,
        Err(_) => return,
    };
    let dir = dir_of(path).to_string();
    let refs: Vec<String> = v
        .get("references")
        .and_then(|r| r.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|r| r.get("path")?.as_str())
                .filter_map(|p| join(&dir, p))
                .map(|p| {
                    if p.ends_with(".json") {
                        dir_of(&p).to_string()
                    } else {
                        p
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if !refs.is_empty() {
        let line = crate::util::line_of(text, "\"references\"", None);
        b.g.visibility.push(VisibilityRule {
            source: path.to_string(),
            line,
            kind: "ts_references".into(),
            subject: dir,
            targets: refs,
        });
    }
}

/// `module-info.java`.
pub fn java_module(b: &mut Builder<'_>, path: &str, text: &str) {
    // Comments out, then statements split at `;` and `{`.
    let mut clean = String::new();
    let mut in_block = false;
    for l in text.lines() {
        let mut t = l.to_string();
        if in_block {
            match t.find("*/") {
                Some(i) => {
                    t = t[i + 2..].to_string();
                    in_block = false;
                }
                None => {
                    clean.push('\n');
                    continue;
                }
            }
        }
        if let Some(i) = t.find("/*") {
            in_block = !t[i..].contains("*/");
            t.truncate(i);
        }
        if let Some(i) = t.find("//") {
            t.truncate(i);
        }
        clean.push_str(&t);
        clean.push('\n');
    }
    let Some(mi) = clean.find("module ") else { return };
    let header = &clean[mi + 7..];
    let name: String = header
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '.' || *c == '_')
        .collect();
    let line = line_at(text, mi);
    let (mut exports, mut requires) = (Vec::new(), Vec::new());
    for stmt in clean.split([';', '{', '}']) {
        let s = stmt.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(r) = s.strip_prefix("exports ") {
            exports.push(r.to_string());
        } else if let Some(r) = s.strip_prefix("requires ") {
            let r = r.trim_start_matches("transitive ").trim_start_matches("static ");
            requires.push(r.to_string());
        }
    }
    for (kind, targets) in [("java_exports", exports), ("java_requires", requires)] {
        if !targets.is_empty() {
            b.g.visibility.push(VisibilityRule {
                source: path.to_string(),
                line,
                kind: kind.into(),
                subject: name.clone(),
                targets,
            });
        }
    }
}

/// import-linter contracts, as key-value lists (from TOML tables or INI sections).
pub fn import_contracts(
    b: &mut Builder<'_>,
    path: &str,
    line: u32,
    contracts: &[Vec<(String, Vec<String>)>],
) {
    for c in contracts {
        let get = |k: &str| {
            c.iter()
                .find(|(x, _)| x == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let ty = get("type").first().cloned().unwrap_or_default();
        let (kind, subject, targets) = match ty.as_str() {
            "layers" => ("import_layers", get("containers").join(","), get("layers")),
            "forbidden" => (
                "import_forbidden",
                get("source_modules").join(","),
                get("forbidden_modules"),
            ),
            "independence" => ("import_independence", String::new(), get("modules")),
            _ => continue,
        };
        if targets.is_empty() {
            continue;
        }
        b.g.visibility.push(VisibilityRule {
            source: path.to_string(),
            line,
            kind: kind.into(),
            subject,
            targets,
        });
    }
}

/// import-linter contracts from INI entries (`[importlinter:contract:…]` sections).
pub fn importlinter_entries(b: &mut Builder<'_>, path: &str, entries: &[(String, String, String, u32)]) {
    let mut sections: Vec<(String, u32)> = Vec::new();
    for e in entries {
        if e.0.starts_with("importlinter:contract") && !sections.iter().any(|(s, _)| *s == e.0) {
            sections.push((e.0.clone(), e.3));
        }
    }
    for (s, line) in sections {
        let c: Vec<(String, Vec<String>)> = entries
            .iter()
            .filter(|e| e.0 == s)
            .map(|e| {
                let vals =
                    e.2.split(['\n', ','])
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect();
                (e.1.clone(), vals)
            })
            .collect();
        import_contracts(b, path, line.saturating_sub(1), &[c]);
    }
}

/// `.importlinter`.
pub fn importlinter_ini(b: &mut Builder<'_>, path: &str, text: &str) {
    let entries = crate::python::ini(text);
    importlinter_entries(b, path, &entries);
}
