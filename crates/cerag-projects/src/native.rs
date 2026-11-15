//! C and C++: CMake (`CMakeLists.txt`), Conan (`conanfile.txt`, `conanfile.py`, `conan.lock`) and
//! vcpkg (`vcpkg.json`). A Conan or vcpkg manifest next to a CMake project adds to that project.

use crate::util::{dir_of, quoted};
use crate::{Builder, DepScope, Family, Lock, LockPkg, TargetKind};

/// CMake commands: (lower-case name, arguments, line).
pub(crate) fn commands(text: &str) -> Vec<(String, Vec<String>, u32)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1u32;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let name = text[start..i].to_ascii_lowercase();
            let mut j = i;
            while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                j += 1;
            }
            if j < b.len() && b[j] == b'(' {
                let at = line;
                let mut depth = 0;
                let mut k = j;
                let mut args = Vec::new();
                let mut cur = String::new();
                let mut quote = false;
                while k < b.len() {
                    let ch = b[k];
                    if ch == b'\n' {
                        line += 1;
                    }
                    if quote {
                        if ch == b'"' {
                            quote = false;
                        } else {
                            cur.push(ch as char);
                        }
                    } else if ch == b'"' {
                        quote = true;
                    } else if ch == b'#' {
                        while k < b.len() && b[k] != b'\n' {
                            k += 1;
                        }
                        continue;
                    } else if ch == b'(' {
                        depth += 1;
                        if depth > 1 {
                            cur.push('(');
                        }
                    } else if ch == b')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        cur.push(')');
                    } else if ch.is_ascii_whitespace() {
                        if !cur.is_empty() {
                            args.push(std::mem::take(&mut cur));
                        }
                    } else {
                        cur.push(ch as char);
                    }
                    k += 1;
                }
                if !cur.is_empty() {
                    args.push(cur);
                }
                out.push((name, args, at));
                i = k + 1;
                continue;
            }
            continue;
        }
        i += 1;
    }
    out
}

/// The native project at `root`, or the nearest one above it, or a new one.
fn native_project(b: &mut Builder<'_>, root: &str, eco: &str, path: &str, name: &str) -> u32 {
    let mut d = root;
    loop {
        if let Some(p) = b.at(d, Family::Native) {
            let pr = &mut b.g.projects[p as usize];
            if !pr.ecosystems.iter().any(|e| e == eco) {
                pr.ecosystems.push(eco.to_string());
            }
            return p;
        }
        if d.is_empty() {
            break;
        }
        d = dir_of(d);
    }
    b.project(root, Family::Native, eco, path, name)
}

fn looks_like_version(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
}

/// `CMakeLists.txt`.
pub fn cmake(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let cmds = commands(text);
    let p = match cmds.iter().find(|(n, _, _)| n == "project") {
        Some((_, args, _)) => {
            let name = args.first().cloned().unwrap_or_default();
            let p = b.project(&root, Family::Native, "cmake", path, &name);
            if let Some(i) = args.iter().position(|a| a == "VERSION") {
                b.g.projects[p as usize].version = args.get(i + 1).cloned();
            }
            b.g.projects[p as usize].manifest = path.to_string();
            p
        }
        None => native_project(b, &root, "cmake", path, ""),
    };
    let mut defined: Vec<(String, u32)> = Vec::new();
    for (name, args, line) in &cmds {
        let first = args.first().cloned().unwrap_or_default();
        match name.as_str() {
            "add_library" | "add_executable" => {
                if args.iter().any(|a| a == "ALIAS" || a == "IMPORTED") || first.is_empty() {
                    continue;
                }
                let kind = if name == "add_library" {
                    TargetKind::Library
                } else {
                    TargetKind::Binary
                };
                let src = args
                    .iter()
                    .skip(1)
                    .find(|a| !a.starts_with('$') && a.contains('.'))
                    .map(|s| crate::util::join(&root, s).unwrap_or_default())
                    .unwrap_or_else(|| root.clone());
                let t = b.target(p, &first, kind, &src, path, name);
                defined.push((first.clone(), t));
            }
            "add_test" => {
                let n = if first == "NAME" {
                    args.get(1).cloned().unwrap_or_default()
                } else {
                    first.clone()
                };
                if !n.is_empty() {
                    b.target(p, &n, TargetKind::Test, &root, path, "add_test");
                }
            }
            "find_package" if !first.is_empty() => {
                let req = args
                    .get(1)
                    .filter(|a| looks_like_version(a))
                    .cloned()
                    .unwrap_or_default();
                b.dep(p, &first, &req, DepScope::Prod, path, *line, None);
            }
            "fetchcontent_declare" if !first.is_empty() => {
                let tag = args
                    .iter()
                    .position(|a| a == "GIT_TAG" || a == "URL")
                    .and_then(|i| args.get(i + 1))
                    .cloned()
                    .unwrap_or_default();
                b.dep(p, &first, &tag, DepScope::Prod, path, *line, None);
                if !tag.is_empty()
                    && let Some(d) = b.g.dependencies.last_mut()
                {
                    d.version = Some(tag);
                }
            }
            "cpmaddpackage" => {
                // CPMAddPackage("gh:owner/name#tag") or CPMAddPackage(NAME x VERSION v ...).
                let (n, v) =
                    if let Some(spec) = first.strip_prefix("gh:").or_else(|| first.strip_prefix("gl:")) {
                        let (repo, tag) = spec
                            .split_once('#')
                            .or_else(|| spec.split_once('@'))
                            .unwrap_or((spec, ""));
                        (
                            repo.rsplit('/').next().unwrap_or(repo).to_string(),
                            tag.to_string(),
                        )
                    } else {
                        let get = |k: &str| {
                            args.iter()
                                .position(|a| a == k)
                                .and_then(|i| args.get(i + 1))
                                .cloned()
                                .unwrap_or_default()
                        };
                        (get("NAME"), get("VERSION"))
                    };
                if !n.is_empty() {
                    b.dep(p, &n, &v, DepScope::Prod, path, *line, None);
                }
            }
            "target_link_libraries" if !first.is_empty() => {
                if let Some(&(_, t)) = defined.iter().find(|(n, _)| *n == first) {
                    for a in args.iter().skip(1) {
                        if matches!(
                            a.as_str(),
                            "PUBLIC" | "PRIVATE" | "INTERFACE" | "LINK_PUBLIC" | "LINK_PRIVATE"
                        ) {
                            continue;
                        }
                        b.link_names.push((Family::Native, t, a.clone()));
                    }
                }
            }
            _ => {}
        }
    }
}

fn conan_ref(s: &str) -> Option<(String, String)> {
    let s = s.trim().trim_matches(['"', '\'']);
    let s = s.split('@').next().unwrap_or(s);
    let s = s.split('#').next().unwrap_or(s);
    let (n, v) = s.split_once('/')?;
    Some((n.trim().to_string(), v.trim().to_string()))
}

fn conan_dep(b: &mut Builder<'_>, p: u32, r: &str, scope: DepScope, path: &str, line: u32) {
    if let Some((n, v)) = conan_ref(r) {
        b.dep(p, &n, &v, scope, path, line, None);
        if !v.starts_with('[')
            && let Some(d) = b.g.dependencies.last_mut()
            && d.name == n
        {
            d.version = Some(v);
        }
    }
}

/// `conanfile.txt`.
pub fn conan_txt(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let p = native_project(b, &root, "conan", path, "");
    let mut section = String::new();
    for (i, l) in text.lines().enumerate() {
        let t = l.split('#').next().unwrap_or("").trim();
        if t.starts_with('[') {
            section = t.trim_matches(['[', ']']).to_string();
            continue;
        }
        if t.is_empty() {
            continue;
        }
        let scope = match section.as_str() {
            "requires" => DepScope::Prod,
            "tool_requires" | "build_requires" => DepScope::Build,
            "test_requires" => DepScope::Test,
            _ => continue,
        };
        conan_dep(b, p, t, scope, path, i as u32 + 1);
    }
}

/// `conanfile.py`: literal attributes and `self.requires(...)` calls.
pub fn conan_py(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let attr = |k: &str| -> Option<String> {
        text.lines()
            .find(|l| {
                let t = l.trim();
                t.starts_with(k) && t[k.len()..].trim_start().starts_with('=')
            })
            .and_then(|l| quoted(l).into_iter().next().map(|(_, s)| s))
    };
    let name = attr("name").unwrap_or_default();
    let p = native_project(b, &root, "conan", path, &name);
    if let Some(v) = attr("version") {
        b.g.projects[p as usize].version.get_or_insert(v);
    }
    if let Some(l) = attr("license") {
        let pr = &mut b.g.projects[p as usize];
        if pr.licence.is_none() {
            pr.licence = Some(l);
            pr.licence_source = Some(format!("{path} (license)"));
        }
    }
    for (i, l) in text.lines().enumerate() {
        let t = l.trim();
        let scope = if t.starts_with("requires") || t.contains("self.requires(") {
            DepScope::Prod
        } else if t.starts_with("tool_requires")
            || t.starts_with("build_requires")
            || t.contains("self.tool_requires(")
            || t.contains("self.build_requires(")
        {
            DepScope::Build
        } else if t.starts_with("test_requires") || t.contains("self.test_requires(") {
            DepScope::Test
        } else {
            continue;
        };
        for (_, s) in quoted(t) {
            if s.contains('/') {
                conan_dep(b, p, &s, scope, path, i as u32 + 1);
            }
        }
    }
}

/// `conan.lock` (Conan 2).
pub fn conan_lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid JSON ({e})")),
    };
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Native,
        ecosystem: "conan",
        graph: false,
        ..Lock::default()
    };
    for (key, dev) in [
        ("requires", false),
        ("build_requires", true),
        ("python_requires", true),
    ] {
        for r in v.get(key).and_then(|x| x.as_array()).into_iter().flatten() {
            let Some(s) = r.as_str() else { continue };
            if let Some((n, ver)) = conan_ref(s) {
                lock.packages.push(LockPkg {
                    name: n,
                    version: ver,
                    integrity: s
                        .split_once('#')
                        .map(|(_, rev)| rev.split('%').next().unwrap_or(rev).to_string()),
                    dev,
                    line: crate::util::line_of(text, s, None),
                    ..LockPkg::default()
                });
            }
        }
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Native));
}

/// `vcpkg.json`.
pub fn vcpkg(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid JSON ({e})")),
    };
    let root = dir_of(path).to_string();
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or_default();
    let p = native_project(b, &root, "vcpkg", path, name);
    {
        let pr = &mut b.g.projects[p as usize];
        if pr.version.is_none() {
            pr.version = ["version", "version-semver", "version-string", "version-date"]
                .iter()
                .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(String::from));
        }
        if pr.licence.is_none()
            && let Some(l) = v.get("license").and_then(|x| x.as_str())
        {
            pr.licence = Some(l.to_string());
            pr.licence_source = Some(format!("{path} (license)"));
        }
    }
    let overrides: std::collections::BTreeMap<String, String> = v
        .get("overrides")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|o| {
                    Some((
                        o.get("name")?.as_str()?.to_string(),
                        o.get("version")
                            .or_else(|| o.get("version-string"))?
                            .as_str()?
                            .to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    for d in v
        .get("dependencies")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
    {
        let (n, req, host) = match d {
            serde_json::Value::String(s) => (s.clone(), String::new(), false),
            serde_json::Value::Object(o) => (
                o.get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_string(),
                o.get("version>=")
                    .and_then(|x| x.as_str())
                    .map(|s| format!(">={s}"))
                    .unwrap_or_default(),
                o.get("host").and_then(|x| x.as_bool()).unwrap_or(false),
            ),
            _ => continue,
        };
        let line = crate::util::line_of(text, &format!("\"{n}\""), Some("dependencies"));
        b.dep(
            p,
            &n,
            &req,
            if host { DepScope::Build } else { DepScope::Prod },
            path,
            line,
            None,
        );
        if let Some(ov) = overrides.get(&n)
            && let Some(dd) = b.g.dependencies.last_mut()
            && dd.name == n
        {
            dd.version = Some(ov.clone());
        }
    }
}
