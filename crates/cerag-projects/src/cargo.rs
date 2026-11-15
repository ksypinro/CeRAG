//! Cargo: `Cargo.toml` (packages, workspaces, targets) and `Cargo.lock`.

use crate::util::{base_name, dir_of, join, key_line};
use crate::{Builder, DepScope, Family, Lock, LockPkg, TargetKind};
use toml::Value;

#[allow(clippy::too_many_arguments)]
fn deps(
    b: &mut Builder<'_>,
    p: u32,
    table: &toml::Table,
    scope: DepScope,
    path: &str,
    text: &str,
    section: &str,
    ws: Option<&toml::Table>,
) {
    let root = dir_of(path).to_string();
    for (key, v) in table {
        let (mut req, mut local, mut real, mut optional) = (String::new(), None, key.clone(), false);
        match v {
            Value::String(s) => req = s.clone(),
            Value::Table(t) => {
                if t.get("workspace").and_then(Value::as_bool) == Some(true)
                    && let Some(w) = ws.and_then(|w| w.get(key))
                {
                    match w {
                        Value::String(s) => req = s.clone(),
                        Value::Table(wt) => {
                            req = wt
                                .get("version")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            // Workspace paths are relative to the workspace root, which is not known here;
                            // the name still matches the member.
                            if let Some(pk) = wt.get("package").and_then(Value::as_str) {
                                real = pk.to_string();
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(s) = t.get("version").and_then(Value::as_str) {
                    req = s.to_string();
                }
                if let Some(s) = t.get("path").and_then(Value::as_str) {
                    local = join(&root, s);
                    if req.is_empty() {
                        req = format!("path {s}");
                    }
                }
                if let Some(g) = t.get("git").and_then(Value::as_str)
                    && req.is_empty()
                {
                    req = format!("git {g}");
                }
                if let Some(pk) = t.get("package").and_then(Value::as_str) {
                    real = pk.to_string();
                }
                optional = t.get("optional").and_then(Value::as_bool).unwrap_or(false);
            }
            _ => {}
        }
        let line = key_line(text, Some(section), key);
        let scope = if optional { DepScope::Optional } else { scope };
        b.dep(p, &real, &req, scope, path, line, local);
    }
}

/// `Cargo.toml`.
pub fn manifest(b: &mut Builder<'_>, path: &str, text: &str) {
    let t: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => return b.warn(path, format!("not valid TOML ({})", e.message())),
    };
    let root = dir_of(path).to_string();
    let package = t.get("package").and_then(Value::as_table);
    let workspace = t.get("workspace").and_then(Value::as_table);
    if package.is_none() && workspace.is_none() {
        return;
    }
    let name = package
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let p = b.project(&root, Family::Rust, "cargo", path, name);
    let str_field = |k: &str| -> Option<String> {
        match package.and_then(|p| p.get(k)) {
            Some(Value::String(s)) => Some(s.clone()),
            // `version.workspace = true`: inherited, not known here.
            _ => None,
        }
    };
    {
        let pr = &mut b.g.projects[p as usize];
        pr.manifest = path.to_string();
        pr.version = str_field("version");
        if let Some(l) = str_field("license") {
            pr.licence = Some(l);
            pr.licence_source = Some(format!("{path} (license)"));
        }
        pr.private = package
            .and_then(|p| p.get("publish"))
            .is_some_and(|v| v.as_bool() == Some(false));
        if package.is_none() {
            pr.kind = "workspace".into();
        }
    }
    let ws_deps = workspace
        .and_then(|w| w.get("dependencies"))
        .and_then(Value::as_table);
    if let Some(wd) = ws_deps {
        b.cargo_workspaces.insert(root.clone(), wd.clone());
    }
    if let Some(w) = workspace {
        let globs: Vec<String> = w
            .get("members")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter_map(|g| join(&root, g))
                    .collect()
            })
            .unwrap_or_default();
        b.members.push((p, Family::Rust, globs));
        if package.is_none()
            && let Some(wd) = ws_deps
        {
            // A virtual workspace's shared dependency table is recorded on the workspace project.
            let wd = wd.clone();
            deps(
                b,
                p,
                &wd,
                DepScope::Prod,
                path,
                text,
                "workspace.dependencies",
                None,
            );
        }
    }
    if package.is_none() {
        return;
    }
    // Inherited entries come from the nearest workspace manifest above (read first: shallower paths
    // are read before deeper ones).
    let inherited: Option<toml::Table> = {
        let mut d = dir_of(&root);
        loop {
            if let Some(t) = b.cargo_workspaces.get(d) {
                break Some(t.clone());
            }
            if d.is_empty() {
                break None;
            }
            d = dir_of(d);
        }
    };
    let ws = ws_deps.cloned().or(inherited);
    for (sec, scope) in [
        ("dependencies", DepScope::Prod),
        ("dev-dependencies", DepScope::Dev),
        ("build-dependencies", DepScope::Build),
    ] {
        if let Some(d) = t.get(sec).and_then(Value::as_table) {
            let d = d.clone();
            deps(b, p, &d, scope, path, text, sec, ws.as_ref());
        }
    }
    if let Some(targets) = t.get("target").and_then(Value::as_table) {
        for (cfg, tt) in targets {
            for (sec, scope) in [
                ("dependencies", DepScope::Prod),
                ("dev-dependencies", DepScope::Dev),
                ("build-dependencies", DepScope::Build),
            ] {
                if let Some(d) = tt.get(sec).and_then(Value::as_table) {
                    let d = d.clone();
                    deps(
                        b,
                        p,
                        &d,
                        scope,
                        path,
                        text,
                        &format!("target.{cfg}.{sec}"),
                        ws.as_ref(),
                    );
                }
            }
        }
    }
    // Targets: explicit tables, then Cargo's layout conventions.
    let pname = name.to_string();
    let at = |rel: &str| {
        if root.is_empty() {
            rel.to_string()
        } else {
            format!("{root}/{rel}")
        }
    };
    let lib_path = t
        .get("lib")
        .and_then(|l| l.get("path"))
        .and_then(Value::as_str)
        .map(at)
        .unwrap_or_else(|| at("src/lib.rs"));
    if t.contains_key("lib") || b.has(&lib_path) {
        let lname = t
            .get("lib")
            .and_then(|l| l.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(&pname)
            .replace('-', "_");
        b.target(
            p,
            &lname,
            TargetKind::Library,
            &lib_path,
            path,
            if t.contains_key("lib") {
                "[lib]"
            } else {
                "src/lib.rs"
            },
        );
    }
    for (sec, kind, dir) in [
        ("bin", TargetKind::Binary, "src/bin"),
        ("test", TargetKind::Test, "tests"),
        ("bench", TargetKind::Bench, "benches"),
        ("example", TargetKind::Example, "examples"),
    ] {
        let mut named = Vec::new();
        for e in t.get(sec).and_then(Value::as_array).into_iter().flatten() {
            let n = e
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let tp = e
                .get("path")
                .and_then(Value::as_str)
                .map(at)
                .unwrap_or_else(|| at(&format!("{dir}/{n}.rs")));
            b.target(p, &n, kind, &tp, path, &format!("[[{sec}]]"));
            named.push(n);
        }
        // Auto-discovered: `dir/*.rs` and `dir/*/main.rs`.
        let prefix = format!("{}/", at(dir));
        let found: Vec<(String, String)> = b
            .files_under(&at(dir))
            .filter_map(|f| {
                let rest = f.strip_prefix(&prefix)?;
                let n = match rest.split_once('/') {
                    None => rest.strip_suffix(".rs")?,
                    Some((d, "main.rs")) => d,
                    _ => return None,
                };
                Some((n.to_string(), f.clone()))
            })
            .collect();
        for (n, f) in found {
            if !named.contains(&n) {
                b.target(p, &n, kind, &f, "convention", dir);
            }
        }
    }
    let main = at("src/main.rs");
    if b.has(&main) {
        b.target(p, &pname, TargetKind::Binary, &main, "convention", "src/main.rs");
    }
}

/// `Cargo.lock`.
pub fn lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let t: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => return b.warn(path, format!("not valid TOML ({})", e.message())),
    };
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Rust,
        ecosystem: "cargo",
        graph: true,
        ..Lock::default()
    };
    for (n, pk) in t
        .get("package")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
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
        let source = pk.get("source").and_then(Value::as_str).map(String::from);
        let deps: Vec<(String, Option<String>)> = pk
            .get("dependencies")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|d| {
                        let mut it = d.split(' ');
                        let n = it.next().unwrap_or_default().to_string();
                        (n, it.next().map(String::from))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let internal = source.is_none();
        if internal {
            lock.importers.push((name.clone(), deps.clone()));
        }
        let line = text
            .match_indices("[[package]]")
            .nth(n)
            .map(|(i, _)| crate::util::line_at(text, i))
            .unwrap_or(0);
        lock.packages.push(LockPkg {
            name,
            version,
            registry: source.map(|s| s.split('#').next().unwrap_or(&s).to_string()),
            integrity: pk.get("checksum").and_then(Value::as_str).map(String::from),
            deps,
            internal,
            line,
            ..LockPkg::default()
        });
    }
    let _ = base_name(path);
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Rust));
}
