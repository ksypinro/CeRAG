//! pip, Poetry, uv and Pipenv: `pyproject.toml`, `setup.cfg`, `setup.py`, `requirements*.txt`,
//! `Pipfile`, `Pipfile.lock`, `poetry.lock`, `uv.lock`.

use crate::util::{base_name, dir_of, join, key_line, line_of, quoted};
use crate::{Builder, DepScope, Family, Lock, LockPkg, TargetKind};
use toml::Value;

/// A PEP 508 requirement: name, the rest (version specifier, URL or marker), and a local path.
pub(crate) fn pep508(s: &str) -> Option<(String, String, Option<String>)> {
    let s = s.trim();
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    let name = s[..end].to_string();
    let mut rest = s[end..].trim();
    if rest.starts_with('[') {
        rest = rest.find(']').map(|i| rest[i + 1..].trim()).unwrap_or("");
    }
    let spec = rest.split(';').next().unwrap_or("").trim();
    let spec = spec.strip_prefix('@').map(str::trim).unwrap_or(spec);
    let spec = spec.trim_start_matches('(').trim_end_matches(')').trim();
    Some((name, spec.to_string(), None))
}

fn exact(spec: &str) -> Option<String> {
    let v = spec.strip_prefix("==")?;
    (!v.contains([',', '*', ' '])).then(|| v.trim().to_string())
}

fn add_reqs(
    b: &mut Builder<'_>,
    p: u32,
    reqs: &[Value],
    scope: DepScope,
    path: &str,
    text: &str,
    section: &str,
) {
    for r in reqs {
        let Some(s) = r.as_str() else { continue };
        if let Some((name, spec, _)) = pep508(s) {
            let line = line_of(text, &name, Some(section));
            b.dep(p, &name, &spec, scope, path, line, None);
            if let Some(v) = exact(&spec)
                && let Some(d) = b.g.dependencies.last_mut()
                && d.name == name
            {
                d.version = Some(v);
            }
        }
    }
}

/// Poetry's dependency tables: `name = "^1.0"` or `name = { version, path, optional }`.
fn add_poetry(
    b: &mut Builder<'_>,
    p: u32,
    deps: &toml::Table,
    scope: DepScope,
    path: &str,
    text: &str,
    section: &str,
) {
    let root = dir_of(path).to_string();
    for (name, v) in deps {
        if name == "python" {
            continue;
        }
        let (req, local, optional) = match v {
            Value::String(s) => (s.clone(), None, false),
            Value::Table(t) => (
                t.get("version")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                t.get("path").and_then(Value::as_str).and_then(|x| join(&root, x)),
                t.get("optional").and_then(Value::as_bool).unwrap_or(false),
            ),
            _ => (String::new(), None, false),
        };
        let line = key_line(text, Some(section), name);
        b.dep(
            p,
            name,
            &req,
            if optional { DepScope::Optional } else { scope },
            path,
            line,
            local,
        );
    }
}

/// `pyproject.toml`.
pub fn pyproject(b: &mut Builder<'_>, path: &str, text: &str) {
    let t: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => return b.warn(path, format!("not valid TOML ({})", e.message())),
    };
    let root = dir_of(path).to_string();
    let project = t.get("project").and_then(Value::as_table);
    let poetry = t
        .get("tool")
        .and_then(|x| x.get("poetry"))
        .and_then(Value::as_table);
    let uv = t.get("tool").and_then(|x| x.get("uv")).and_then(Value::as_table);
    if project.is_none() && poetry.is_none() && uv.is_none() {
        // Tool configuration only (black, ruff, pytest).
        visibility_from(b, path, text, &t);
        return;
    }
    let name = project
        .and_then(|p| p.get("name"))
        .or_else(|| poetry.and_then(|p| p.get("name")))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let eco = if poetry.is_some() {
        "poetry"
    } else if uv.is_some() {
        "uv"
    } else {
        "pip"
    };
    let p = b.project(&root, Family::Python, eco, path, name);
    {
        let pr = &mut b.g.projects[p as usize];
        pr.manifest = path.to_string();
        pr.version = project
            .and_then(|x| x.get("version"))
            .or_else(|| poetry.and_then(|x| x.get("version")))
            .and_then(Value::as_str)
            .map(String::from);
        let lic = project
            .and_then(|x| x.get("license"))
            .or_else(|| poetry.and_then(|x| x.get("license")));
        let lic = match lic {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Table(t)) => t
                .get("text")
                .and_then(Value::as_str)
                .map(|s| s.lines().next().unwrap_or("").to_string()),
            _ => None,
        };
        if let Some(l) = lic.filter(|l| !l.is_empty()) {
            pr.licence = Some(l);
            pr.licence_source = Some(format!("{path} (license)"));
        }
    }
    if let Some(pj) = project {
        if let Some(reqs) = pj.get("dependencies").and_then(Value::as_array) {
            add_reqs(b, p, reqs, DepScope::Prod, path, text, "dependencies");
        }
        if let Some(opt) = pj.get("optional-dependencies").and_then(Value::as_table) {
            for (_, reqs) in opt {
                if let Some(reqs) = reqs.as_array() {
                    add_reqs(
                        b,
                        p,
                        reqs,
                        DepScope::Optional,
                        path,
                        text,
                        "optional-dependencies",
                    );
                }
            }
        }
        if let Some(s) = pj.get("scripts").and_then(Value::as_table) {
            for (n, _) in s {
                b.target(p, n, TargetKind::Binary, &root, path, "project.scripts");
            }
        }
    }
    if let Some(groups) = t.get("dependency-groups").and_then(Value::as_table) {
        for (g, reqs) in groups {
            let scope = if g.contains("test") {
                DepScope::Test
            } else {
                DepScope::Dev
            };
            if let Some(reqs) = reqs.as_array() {
                add_reqs(b, p, reqs, scope, path, text, "dependency-groups");
            }
        }
    }
    if let Some(po) = poetry {
        if let Some(d) = po.get("dependencies").and_then(Value::as_table) {
            add_poetry(b, p, d, DepScope::Prod, path, text, "tool.poetry.dependencies");
        }
        if let Some(d) = po.get("dev-dependencies").and_then(Value::as_table) {
            add_poetry(b, p, d, DepScope::Dev, path, text, "tool.poetry.dev-dependencies");
        }
        if let Some(groups) = po.get("group").and_then(Value::as_table) {
            for (g, gt) in groups {
                if let Some(d) = gt.get("dependencies").and_then(Value::as_table) {
                    let scope = if g == "test" {
                        DepScope::Test
                    } else {
                        DepScope::Dev
                    };
                    add_poetry(
                        b,
                        p,
                        d,
                        scope,
                        path,
                        text,
                        &format!("tool.poetry.group.{g}.dependencies"),
                    );
                }
            }
        }
        if let Some(s) = po.get("scripts").and_then(Value::as_table) {
            for (n, _) in s {
                b.target(p, n, TargetKind::Binary, &root, path, "tool.poetry.scripts");
            }
        }
    }
    if let Some(uv) = uv {
        if let Some(reqs) = uv.get("dev-dependencies").and_then(Value::as_array) {
            add_reqs(b, p, reqs, DepScope::Dev, path, text, "dev-dependencies");
        }
        if let Some(m) = uv
            .get("workspace")
            .and_then(|w| w.get("members"))
            .and_then(Value::as_array)
        {
            let globs = m
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|g| join(&root, g))
                .collect();
            b.members.push((p, Family::Python, globs));
        }
        // `{ workspace = true }` and `{ path = ".." }` sources make dependencies local.
        if let Some(src) = uv.get("sources").and_then(Value::as_table) {
            for (n, s) in src {
                let local = s.get("path").and_then(Value::as_str).and_then(|x| join(&root, x));
                for d in
                    b.g.dependencies
                        .iter_mut()
                        .filter(|d| d.project == p && d.name == *n)
                {
                    d.path = local.clone();
                }
            }
        }
    }
    library_and_tests(b, p, &root, path);
    visibility_from(b, path, text, &t);
}

fn visibility_from(b: &mut Builder<'_>, path: &str, text: &str, t: &toml::Table) {
    if let Some(il) = t
        .get("tool")
        .and_then(|x| x.get("importlinter"))
        .and_then(Value::as_table)
    {
        let contracts: Vec<Vec<(String, Vec<String>)>> = il
            .get("contracts")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_table)
                    .map(|c| {
                        c.iter()
                            .map(|(k, v)| {
                                let vals = match v {
                                    Value::String(s) => vec![s.clone()],
                                    Value::Array(a) => {
                                        a.iter().filter_map(Value::as_str).map(String::from).collect()
                                    }
                                    _ => Vec::new(),
                                };
                                (k.clone(), vals)
                            })
                            .collect()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let line = line_of(text, "importlinter", None);
        crate::visibility::import_contracts(b, path, line, &contracts);
    }
}

/// The importable package and the tests directory of a Python project.
fn library_and_tests(b: &mut Builder<'_>, p: u32, root: &str, manifest: &str) {
    let name = b.g.projects[p as usize].name.replace('-', "_").to_lowercase();
    let join_root = |x: &str| {
        if root.is_empty() {
            x.to_string()
        } else {
            format!("{root}/{x}")
        }
    };
    for cand in [format!("src/{name}"), name.clone()] {
        let dir = join_root(&cand);
        if b.dirs.contains(&dir) {
            b.target(
                p,
                &b.g.projects[p as usize].name.clone(),
                TargetKind::Library,
                &dir,
                manifest,
                "package",
            );
            break;
        }
    }
    for t in ["tests", "test"] {
        let dir = join_root(t);
        if b.dirs.contains(&dir) {
            b.target(p, "tests", TargetKind::Test, &dir, "convention", "tests/");
            break;
        }
    }
}

/// INI entries: (section, key, value, line). Indented lines continue the previous value.
pub(crate) fn ini(text: &str) -> Vec<(String, String, String, u32)> {
    let mut out: Vec<(String, String, String, u32)> = Vec::new();
    let mut section = String::new();
    for (i, raw) in text.lines().enumerate() {
        let l = raw.trim_end();
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_string();
            continue;
        }
        if l.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut()
                && last.0 == section
            {
                last.2.push('\n');
                last.2.push_str(t);
            }
            continue;
        }
        if let Some((k, v)) = t.split_once(['=', ':']) {
            out.push((
                section.clone(),
                k.trim().to_string(),
                v.trim().to_string(),
                i as u32 + 1,
            ));
        }
    }
    out
}

fn ini_list(v: &str) -> Vec<String> {
    v.split(['\n', ','])
        .map(|x| x.split('#').next().unwrap_or("").trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

/// `setup.cfg`.
pub fn setup_cfg(b: &mut Builder<'_>, path: &str, text: &str) {
    let entries = ini(text);
    let get = |s: &str, k: &str| entries.iter().find(|e| e.0 == s && e.1 == k);
    let has_meta = get("metadata", "name").is_some() || get("options", "install_requires").is_some();
    if has_meta {
        let root = dir_of(path).to_string();
        let name = get("metadata", "name").map(|e| e.2.clone()).unwrap_or_default();
        let p = b.project(&root, Family::Python, "pip", path, &name);
        if let Some(v) = get("metadata", "version") {
            b.g.projects[p as usize].version.get_or_insert(v.2.clone());
        }
        if let Some(l) = get("metadata", "license") {
            let pr = &mut b.g.projects[p as usize];
            if pr.licence.is_none() {
                pr.licence = Some(l.2.clone());
                pr.licence_source = Some(format!("{path} (license)"));
            }
        }
        if let Some(e) = get("options", "install_requires") {
            for r in ini_list(&e.2) {
                if let Some((n, spec, _)) = pep508(&r) {
                    b.dep(
                        p,
                        &n,
                        &spec,
                        DepScope::Prod,
                        path,
                        line_of(text, &n, Some("install_requires")).max(e.3),
                        None,
                    );
                }
            }
        }
        for e in entries.iter().filter(|e| e.0 == "options.extras_require") {
            for r in ini_list(&e.2) {
                if let Some((n, spec, _)) = pep508(&r) {
                    b.dep(p, &n, &spec, DepScope::Optional, path, e.3, None);
                }
            }
        }
        for e in entries
            .iter()
            .filter(|e| e.0 == "options.entry_points" && e.1 == "console_scripts")
        {
            for s in ini_list(&e.2) {
                if let Some((n, _)) = s.split_once('=') {
                    b.target(p, n.trim(), TargetKind::Binary, &root, path, "console_scripts");
                }
            }
        }
        library_and_tests(b, p, &root, path);
    }
    crate::visibility::importlinter_entries(b, path, &entries);
}

/// `setup.py`: `name=`, `version=` and `install_requires=[...]` written as literals.
pub fn setup_py(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let kw = |k: &str| -> Option<String> {
        let i = text.find(&format!("{k}="))?;
        quoted(&text[i..]).into_iter().next().map(|(_, s)| s)
    };
    let p = b.project(
        &root,
        Family::Python,
        "pip",
        path,
        &kw("name").unwrap_or_default(),
    );
    if let Some(v) = kw("version") {
        b.g.projects[p as usize].version.get_or_insert(v);
    }
    if let Some(i) = text.find("install_requires") {
        let rest = &text[i..];
        if let Some(open) = rest.find('[') {
            let close = rest[open..].find(']').map(|c| open + c).unwrap_or(rest.len());
            for (off, s) in quoted(&rest[open..close]) {
                if let Some((n, spec, _)) = pep508(&s) {
                    let line = crate::util::line_at(text, i + open + off);
                    b.dep(p, &n, &spec, DepScope::Prod, path, line, None);
                }
            }
        }
    }
    library_and_tests(b, p, &root, path);
}

/// `requirements*.txt` (and files in a `requirements/` directory).
pub fn requirements(b: &mut Builder<'_>, path: &str, text: &str) {
    let dir = dir_of(path);
    // A `requirements/` directory belongs to the project above it.
    let root = if base_name(dir) == "requirements" {
        dir_of(dir)
    } else {
        dir
    }
    .to_string();
    let name = base_name(path).to_ascii_lowercase();
    let scope = if name.contains("test") {
        DepScope::Test
    } else if name.contains("dev") || name.contains("lint") || name.contains("doc") {
        DepScope::Dev
    } else {
        DepScope::Prod
    };
    let p = match b.at(&root, Family::Python) {
        Some(p) => {
            if !b.g.projects[p as usize].ecosystems.iter().any(|e| e == "pip") {
                b.g.projects[p as usize].ecosystems.push("pip".into());
            }
            p
        }
        None => {
            let p = b.project(&root, Family::Python, "pip", path, "");
            b.g.projects[p as usize].kind = "requirements".into();
            p
        }
    };
    // Continuation lines are joined first.
    let mut logical: Vec<(u32, String)> = Vec::new();
    let mut cont = false;
    for (i, l) in text.lines().enumerate() {
        let l = l.split(" #").next().unwrap_or(l);
        if cont {
            if let Some(last) = logical.last_mut() {
                last.1.push(' ');
                last.1.push_str(l.trim().trim_end_matches('\\'));
            }
        } else {
            logical.push((i as u32 + 1, l.trim().trim_end_matches('\\').to_string()));
        }
        cont = l.trim_end().ends_with('\\');
    }
    for (line, l) in logical {
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some(e) = l.strip_prefix("-e ").or_else(|| l.strip_prefix("--editable ")) {
            let e = e.trim();
            if e.starts_with('.') || e.starts_with('/') {
                let local = join(&root, e.split('#').next().unwrap_or(e));
                let n = local.as_deref().map(base_name).unwrap_or(e).to_string();
                b.dep(p, &n, e, scope, path, line, local);
            }
            continue;
        }
        if l.starts_with('-') {
            continue;
        }
        let (req, hashes) = match l.find(" --hash") {
            Some(i) => (&l[..i], &l[i..]),
            None => (l.as_str(), ""),
        };
        if let Some((n, spec, _)) = pep508(req) {
            b.dep(p, &n, &spec, scope, path, line, None);
            if let Some(d) = b.g.dependencies.last_mut()
                && d.name == n
                && let Some(v) = exact(&spec)
            {
                d.version = Some(v.clone());
                let integrity = hashes.split("--hash=").nth(1).map(|h| h.trim().to_string());
                b.g.packages.push(crate::Package {
                    family: Family::Python,
                    name: n.clone(),
                    version: v,
                    registry: None,
                    integrity,
                    licence: None,
                    lockfile: path.to_string(),
                });
                let i = b.g.packages.len() as u32 - 1;
                if let Some(d) = b.g.dependencies.last_mut() {
                    d.package = Some(i);
                }
            }
        }
    }
}

/// `Pipfile`.
pub fn pipfile(b: &mut Builder<'_>, path: &str, text: &str) {
    let t: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => return b.warn(path, format!("not valid TOML ({})", e.message())),
    };
    let root = dir_of(path).to_string();
    let p = b.project(&root, Family::Python, "pipenv", path, "");
    for (sec, scope) in [("packages", DepScope::Prod), ("dev-packages", DepScope::Dev)] {
        if let Some(d) = t.get(sec).and_then(Value::as_table) {
            add_poetry(b, p, d, scope, path, text, sec);
        }
    }
}

/// `Pipfile.lock`.
pub fn pipfile_lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid JSON ({e})")),
    };
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Python,
        ecosystem: "pipenv",
        graph: false,
        ..Lock::default()
    };
    for (sec, dev) in [("default", false), ("develop", true)] {
        if let Some(m) = v.get(sec).and_then(|x| x.as_object()) {
            for (n, e) in m {
                lock.packages.push(LockPkg {
                    name: n.clone(),
                    version: e
                        .get("version")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .trim_start_matches("==")
                        .to_string(),
                    integrity: e
                        .get("hashes")
                        .and_then(|h| h.get(0))
                        .and_then(|h| h.as_str())
                        .map(String::from),
                    dev,
                    line: line_of(text, &format!("\"{n}\""), Some(&format!("\"{sec}\""))),
                    ..LockPkg::default()
                });
            }
        }
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Python));
}

/// `poetry.lock` and `uv.lock`: `[[package]]` tables.
pub fn toml_lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let t: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => return b.warn(path, format!("not valid TOML ({})", e.message())),
    };
    let uv = base_name(path) == "uv.lock";
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Python,
        ecosystem: if uv { "uv" } else { "poetry" },
        graph: true,
        ..Lock::default()
    };
    let mut seen = 0usize;
    for pk in t.get("package").and_then(Value::as_array).into_iter().flatten() {
        let Some(pk) = pk.as_table() else { continue };
        let name = pk
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let version = pk
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let source = pk.get("source");
        let internal = source.and_then(Value::as_table).is_some_and(|s| {
            s.contains_key("editable")
                || s.contains_key("virtual")
                || s.contains_key("workspace")
                || s.contains_key("directory")
                || s.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t == "directory")
        });
        let registry = source
            .and_then(|s| s.get("registry").or_else(|| s.get("url")))
            .and_then(Value::as_str)
            .map(String::from);
        let integrity = pk
            .get("sdist")
            .and_then(|s| s.get("hash"))
            .or_else(|| pk.get("files").and_then(|f| f.get(0)).and_then(|f| f.get("hash")))
            .and_then(Value::as_str)
            .map(String::from);
        let deps: Vec<(String, Option<String>)> = match pk.get("dependencies") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|d| {
                    Some((
                        d.get("name")?.as_str()?.to_string(),
                        d.get("version").and_then(Value::as_str).map(String::from),
                    ))
                })
                .collect(),
            Some(Value::Table(m)) => m
                .iter()
                .map(|(n, v)| {
                    (
                        n.clone(),
                        v.as_str()
                            .map(String::from)
                            .or_else(|| v.get("version").and_then(Value::as_str).map(String::from)),
                    )
                })
                .collect(),
            _ => Vec::new(),
        };
        let dev = pk.get("category").and_then(Value::as_str) == Some("dev");
        // Line of this `[[package]]` entry: the n-th occurrence.
        let line = text
            .match_indices("[[package]]")
            .nth(seen)
            .map(|(i, _)| crate::util::line_at(text, i))
            .unwrap_or(0);
        seen += 1;
        if internal {
            // uv records each workspace member's direct dependencies.
            lock.importers.push((name.clone(), deps.clone()));
        }
        lock.packages.push(LockPkg {
            name,
            version,
            registry,
            integrity,
            dev,
            deps,
            internal,
            line,
            ..LockPkg::default()
        });
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Python));
}
