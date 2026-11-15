//! Go modules: `go.mod`, `go.work`, `go.sum`; packages as build targets.

use crate::util::{dir_of, join};
use crate::{Builder, DepScope, Family, Lock, LockPkg, TargetKind};
use std::collections::BTreeMap;

fn strip_comment(l: &str) -> (&str, bool) {
    match l.find("//") {
        Some(i) => (l[..i].trim(), l[i..].contains("indirect")),
        None => (l.trim(), false),
    }
}

/// `go.mod`.
pub fn go_mod(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let mut module = String::new();
    let mut requires: Vec<(String, String, bool, u32)> = Vec::new();
    let mut replaces: Vec<(String, String)> = Vec::new();
    let mut block: Option<&str> = None;
    for (i, raw) in text.lines().enumerate() {
        let (l, indirect) = strip_comment(raw);
        if l.is_empty() {
            continue;
        }
        if let Some(kind) = block {
            if l == ")" {
                block = None;
                continue;
            }
            match kind {
                "require" => {
                    let mut it = l.split_whitespace();
                    if let (Some(m), Some(v)) = (it.next(), it.next()) {
                        requires.push((m.to_string(), v.to_string(), indirect, i as u32 + 1));
                    }
                }
                "replace" => {
                    if let Some((from, to)) = l.split_once("=>") {
                        let from = from.split_whitespace().next().unwrap_or("").to_string();
                        replaces.push((from, to.trim().to_string()));
                    }
                }
                _ => {}
            }
            continue;
        }
        let (kw, rest) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
        let rest = rest.trim();
        match kw {
            "module" => module = rest.trim_matches('"').to_string(),
            "require" | "replace" | "exclude" | "retract" | "tool" | "godebug" if rest == "(" => {
                block = Some(kw)
            }
            "require" => {
                let mut it = rest.split_whitespace();
                if let (Some(m), Some(v)) = (it.next(), it.next()) {
                    requires.push((m.to_string(), v.to_string(), indirect, i as u32 + 1));
                }
            }
            "replace" => {
                if let Some((from, to)) = rest.split_once("=>") {
                    replaces.push((
                        from.split_whitespace().next().unwrap_or("").to_string(),
                        to.trim().to_string(),
                    ));
                }
            }
            _ => {}
        }
    }
    let p = b.project(&root, Family::Go, "go", path, &module);
    b.g.projects[p as usize].kind = "module".into();
    let replaced: BTreeMap<String, String> = replaces.into_iter().collect();
    for (m, v, indirect, line) in requires {
        let local = replaced
            .get(&m)
            .filter(|t| t.starts_with('.') || t.starts_with('/'))
            .and_then(|t| join(&root, t.split_whitespace().next().unwrap_or(t)));
        b.dep(p, &m, &v, DepScope::Prod, path, line, local);
        if let Some(d) = b.g.dependencies.last_mut()
            && d.name == m
        {
            // go.mod lists the selected version of every module in the build list.
            d.version = Some(v.clone());
            d.direct = !indirect;
        }
    }
    // Targets: each directory with Go files is a package; `main` packages are binaries by
    // convention (`cmd/…`, `main.go`), `_test.go` files make a test target.
    let prefix = if root.is_empty() {
        String::new()
    } else {
        format!("{root}/")
    };
    let mut pkgs: BTreeMap<String, (bool, bool, bool)> = BTreeMap::new();
    for f in b.files_under(&root) {
        if !f.ends_with(".go") || f.split('/').any(|s| s == "vendor" || s == "testdata") {
            continue;
        }
        let d = dir_of(f).to_string();
        let e = pkgs.entry(d.clone()).or_default();
        if f.ends_with("_test.go") {
            e.1 = true;
        } else {
            e.0 = true;
            if f.ends_with("/main.go") || f == "main.go" || d.split('/').any(|s| s == "cmd") {
                e.2 = true;
            }
        }
    }
    // A nested go.mod makes its own module; its packages are not this module's.
    let nested: Vec<String> = b
        .files_under(&root)
        .filter(|f| f.ends_with("/go.mod") && dir_of(f) != root)
        .map(|f| dir_of(f).to_string())
        .collect();
    for (d, (code, tests, main)) in pkgs {
        if nested.iter().any(|n| d == *n || d.starts_with(&format!("{n}/"))) {
            continue;
        }
        let rel = d.strip_prefix(&prefix).unwrap_or(if d == root { "" } else { &d });
        let import = if rel.is_empty() || d == root {
            module.clone()
        } else {
            format!("{module}/{rel}")
        };
        if code {
            let kind = if main {
                TargetKind::Binary
            } else {
                TargetKind::Library
            };
            b.target(p, &import, kind, &d, "convention", "go package");
        }
        if tests {
            b.target(
                p,
                &format!("{import} (tests)"),
                TargetKind::Test,
                &d,
                "convention",
                "_test.go",
            );
        }
    }
}

/// `go.work`: workspace modules.
pub fn go_work(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let mut uses = Vec::new();
    let mut in_use = false;
    for l in text.lines() {
        let (l, _) = strip_comment(l);
        if in_use {
            if l == ")" {
                in_use = false;
            } else if !l.is_empty() {
                uses.push(l.trim_matches('"').to_string());
            }
        } else if let Some(r) = l.strip_prefix("use") {
            let r = r.trim();
            if r == "(" {
                in_use = true;
            } else if !r.is_empty() {
                uses.push(r.trim_matches('"').to_string());
            }
        }
    }
    let p = b.project(&root, Family::Go, "go", path, "");
    if b.g.projects[p as usize].manifest == path {
        b.g.projects[p as usize].kind = "workspace".into();
    }
    let globs = uses.iter().filter_map(|u| join(&root, u)).collect();
    b.members.push((p, Family::Go, globs));
}

/// `go.sum`: integrity hashes.
pub fn go_sum(b: &mut Builder<'_>, path: &str, text: &str) {
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Go,
        ecosystem: "gosum",
        ..Lock::default()
    };
    for (i, l) in text.lines().enumerate() {
        let mut it = l.split_whitespace();
        let (Some(m), Some(v), Some(h)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        if v.ends_with("/go.mod") {
            continue;
        }
        lock.packages.push(LockPkg {
            name: m.to_string(),
            version: v.to_string(),
            integrity: Some(h.to_string()),
            line: i as u32 + 1,
            ..LockPkg::default()
        });
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Go));
}
