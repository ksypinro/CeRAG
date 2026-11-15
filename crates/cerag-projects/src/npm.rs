//! npm, pnpm and Yarn: `package.json`, `pnpm-workspace.yaml`, `package-lock.json`, `pnpm-lock.yaml`,
//! `yarn.lock` (v1 and Berry).

use crate::util::{base_name, dir_of, join, line_of};
use crate::{Builder, DepScope, Family, Lock, LockPkg, TargetKind};
use serde_json::Value;

const SECTIONS: [(&str, DepScope); 4] = [
    ("dependencies", DepScope::Prod),
    ("devDependencies", DepScope::Dev),
    ("peerDependencies", DepScope::Peer),
    ("optionalDependencies", DepScope::Optional),
];

fn licence(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Object(o) => o.get("type").and_then(Value::as_str).map(String::from),
        Value::Array(a) => {
            let ids: Vec<String> = a.iter().filter_map(licence).collect();
            (!ids.is_empty()).then(|| ids.join(" OR "))
        }
        _ => None,
    }
}

/// `package.json`.
pub fn manifest(b: &mut Builder<'_>, path: &str, text: &str) {
    // Packages inside node_modules are installed dependencies, not projects.
    if path.contains("node_modules/") {
        return;
    }
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid JSON ({e})")),
    };
    let root = dir_of(path);
    let name = v.get("name").and_then(Value::as_str).unwrap_or_default();
    let p = b.project(root, Family::Js, "npm", path, name);
    {
        let pr = &mut b.g.projects[p as usize];
        pr.manifest = path.to_string();
        pr.version = v.get("version").and_then(Value::as_str).map(String::from);
        if let Some(l) = v.get("license").or_else(|| v.get("licenses")).and_then(licence) {
            pr.licence = Some(l);
            pr.licence_source = Some(format!("{path} (license)"));
        }
        pr.private = v.get("private").and_then(Value::as_bool).unwrap_or(false);
    }
    for (section, scope) in SECTIONS {
        let Some(deps) = v.get(section).and_then(Value::as_object) else {
            continue;
        };
        for (dep, req) in deps {
            let req = req.as_str().unwrap_or_default();
            let local = req
                .strip_prefix("file:")
                .or_else(|| req.strip_prefix("link:"))
                .or_else(|| req.strip_prefix("portal:"))
                .and_then(|r| join(root, r));
            let line = line_of(text, &format!("\"{dep}\""), Some(&format!("\"{section}\"")));
            b.dep(p, dep, req, scope, path, line, local);
        }
    }
    let workspaces: Vec<String> = match v.get("workspaces") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
        Some(Value::Object(o)) => o
            .get("packages")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    if !workspaces.is_empty() {
        let globs = workspaces.iter().filter_map(|w| join(root, w)).collect();
        b.members.push((p, Family::Js, globs));
        if b.g.projects[p as usize].private {
            b.g.projects[p as usize].kind = "workspace".into();
        }
    }
    // Targets: binaries, the library entry, the test script.
    let pname = b.g.projects[p as usize].name.clone();
    match v.get("bin") {
        Some(Value::String(s)) => {
            let t = join(root, s).unwrap_or_default();
            b.target(p, base_name(&pname), TargetKind::Binary, &t, path, "bin");
        }
        Some(Value::Object(o)) => {
            for (n, s) in o {
                let t = s.as_str().and_then(|s| join(root, s)).unwrap_or_default();
                b.target(p, n, TargetKind::Binary, &t, path, "bin");
            }
        }
        _ => {}
    }
    let entry = ["exports", "module", "main", "types"]
        .iter()
        .find_map(|k| match v.get(*k) {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Object(o)) => o.get(".").and_then(|x| match x {
                Value::String(s) => Some(s.clone()),
                Value::Object(m) => ["import", "default", "require"]
                    .iter()
                    .find_map(|k| m.get(*k).and_then(Value::as_str).map(String::from)),
                _ => None,
            }),
            _ => None,
        });
    if let Some(e) = entry {
        let t = join(root, &e).unwrap_or_default();
        b.target(p, &pname, TargetKind::Library, &t, path, "main");
    }
    if let Some(t) = v.pointer("/scripts/test").and_then(Value::as_str)
        && !t.contains("no test specified")
    {
        b.target(p, "test", TargetKind::Test, root, path, "scripts.test");
    }
}

/// `pnpm-workspace.yaml`: workspace members.
pub fn pnpm_workspace(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: serde_norway::Value = match serde_norway::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid YAML ({e})")),
    };
    let root = dir_of(path);
    let p = b.project(root, Family::Js, "pnpm", path, "");
    b.g.projects[p as usize].kind = "workspace".into();
    let globs: Vec<String> = v
        .get("packages")
        .and_then(|x| x.as_sequence())
        .map(|s| {
            s.iter()
                .filter_map(|x| x.as_str())
                .filter(|g| !g.starts_with('!'))
                .filter_map(|g| join(root, g))
                .collect()
        })
        .unwrap_or_default();
    b.members.push((p, Family::Js, globs));
}

fn name_of_install_path(key: &str) -> String {
    match key.rfind("node_modules/") {
        Some(i) => key[i + "node_modules/".len()..].to_string(),
        None => key.to_string(),
    }
}

fn deps_map(v: &Value, keys: &[&str]) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for k in keys {
        if let Some(o) = v.get(*k).and_then(Value::as_object) {
            for (n, r) in o {
                out.push((n.clone(), r.as_str().map(String::from)));
            }
        }
    }
    out
}

/// `package-lock.json` and `npm-shrinkwrap.json`, formats 1 to 3.
pub fn package_lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid JSON ({e})")),
    };
    let root = dir_of(path);
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Js,
        ecosystem: "npm",
        graph: true,
        ..Lock::default()
    };
    if let Some(pk) = v.get("packages").and_then(Value::as_object) {
        for (key, e) in pk {
            let dep_keys = ["dependencies", "optionalDependencies", "peerDependencies"];
            if !key.contains("node_modules/") {
                // The root or a workspace member: its direct dependencies.
                let member = join(root, key).unwrap_or_default();
                let mut deps = deps_map(e, &dep_keys);
                deps.extend(deps_map(e, &["devDependencies"]));
                lock.importers.push((member, deps));
                continue;
            }
            if e.get("link").and_then(Value::as_bool) == Some(true) {
                lock.packages.push(LockPkg {
                    name: name_of_install_path(key),
                    version: e
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    internal: true,
                    install_path: key.clone(),
                    ..LockPkg::default()
                });
                continue;
            }
            lock.packages.push(LockPkg {
                name: e
                    .get("name")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| name_of_install_path(key)),
                version: e
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                registry: e.get("resolved").and_then(Value::as_str).map(String::from),
                integrity: e.get("integrity").and_then(Value::as_str).map(String::from),
                licence: e.get("license").and_then(licence),
                dev: e.get("dev").and_then(Value::as_bool).unwrap_or(false)
                    || e.get("devOptional").and_then(Value::as_bool).unwrap_or(false),
                deps: deps_map(e, &dep_keys),
                install_path: key.clone(),
                line: line_of(text, &format!("\"{key}\""), None),
                ..LockPkg::default()
            });
        }
    } else if let Some(deps) = v.get("dependencies").and_then(Value::as_object) {
        // Format 1: nested `dependencies` with `requires`.
        fn walk(prefix: &str, deps: &serde_json::Map<String, Value>, out: &mut Vec<LockPkg>) {
            for (n, e) in deps {
                let ip = format!("{prefix}node_modules/{n}");
                out.push(LockPkg {
                    name: n.clone(),
                    version: e
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    registry: e.get("resolved").and_then(Value::as_str).map(String::from),
                    integrity: e.get("integrity").and_then(Value::as_str).map(String::from),
                    dev: e.get("dev").and_then(Value::as_bool).unwrap_or(false),
                    deps: deps_map(e, &["requires"]),
                    install_path: ip.clone(),
                    ..LockPkg::default()
                });
                if let Some(nested) = e.get("dependencies").and_then(Value::as_object) {
                    walk(&format!("{ip}/"), nested, out);
                }
            }
        }
        walk("", deps, &mut lock.packages);
        lock.importers.push((root.to_string(), Vec::new()));
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Js));
}

fn yaml_str(v: &serde_norway::Value) -> Option<String> {
    match v {
        serde_norway::Value::String(s) => Some(s.clone()),
        serde_norway::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Splits `name@version` (and pnpm 6's `/name@version`, `/name/version`), dropping peer suffixes.
fn split_pnpm_key(key: &str) -> (String, String) {
    let k = key.trim_start_matches('/');
    let k = k.split('(').next().unwrap_or(k);
    match k[1..].rfind('@') {
        Some(i) => (k[..i + 1].to_string(), k[i + 2..].to_string()),
        None => match k.rfind('/') {
            Some(i) => (k[..i].to_string(), k[i + 1..].to_string()),
            None => (k.to_string(), String::new()),
        },
    }
}

fn strip_peer(v: &str) -> String {
    v.split('(').next().unwrap_or(v).to_string()
}

/// `pnpm-lock.yaml`, formats 5 to 9.
pub fn pnpm_lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: serde_norway::Value = match serde_norway::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid YAML ({e})")),
    };
    let root = dir_of(path);
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Js,
        ecosystem: "pnpm",
        graph: true,
        ..Lock::default()
    };
    let dep_list = |m: &serde_norway::Value| -> Vec<(String, Option<String>)> {
        let mut out = Vec::new();
        for sec in ["dependencies", "devDependencies", "optionalDependencies"] {
            if let Some(d) = m.get(sec).and_then(|x| x.as_mapping()) {
                for (k, x) in d {
                    let Some(n) = k.as_str() else { continue };
                    // Importers: {specifier, version}; packages and snapshots: a version string.
                    let ver = x.get("version").and_then(yaml_str).or_else(|| yaml_str(x));
                    out.push((n.to_string(), ver.map(|v| strip_peer(&v))));
                }
            }
        }
        out
    };
    if let Some(imp) = v.get("importers").and_then(|x| x.as_mapping()) {
        for (k, m) in imp {
            let member = k.as_str().and_then(|k| join(root, k)).unwrap_or_default();
            lock.importers.push((member, dep_list(m)));
        }
    } else {
        lock.importers.push((root.to_string(), dep_list(&v)));
    }
    let snapshots = v.get("snapshots").and_then(|x| x.as_mapping());
    if let Some(pk) = v.get("packages").and_then(|x| x.as_mapping()) {
        for (k, e) in pk {
            let Some(key) = k.as_str() else { continue };
            let (name, version) = split_pnpm_key(key);
            let deps = snapshots
                .and_then(|s| s.get(key))
                .map(dep_list)
                .unwrap_or_else(|| dep_list(e));
            lock.packages.push(LockPkg {
                name: e.get("name").and_then(yaml_str).unwrap_or(name),
                version: e.get("version").and_then(yaml_str).unwrap_or(version),
                registry: e
                    .get("resolution")
                    .and_then(|r| r.get("tarball"))
                    .and_then(yaml_str),
                integrity: e
                    .get("resolution")
                    .and_then(|r| r.get("integrity"))
                    .and_then(yaml_str),
                dev: e.get("dev").and_then(|d| d.as_bool()).unwrap_or(false),
                deps,
                line: line_of(text, key, Some("packages:")),
                ..LockPkg::default()
            });
        }
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Js));
}

/// `yarn.lock`: the v1 format, or Berry's YAML.
pub fn yarn_lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path);
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Js,
        ecosystem: "yarn",
        graph: true,
        ..Lock::default()
    };
    lock.importers.push((root.to_string(), Vec::new()));
    if text.contains("__metadata:") {
        let v: serde_norway::Value = match serde_norway::from_str(text) {
            Ok(v) => v,
            Err(e) => return b.warn(path, format!("not valid YAML ({e})")),
        };
        if let Some(m) = v.as_mapping() {
            for (k, e) in m {
                let Some(key) = k.as_str() else { continue };
                if key == "__metadata" {
                    continue;
                }
                let specs: Vec<String> = key.split(',').map(|s| s.trim().replace("@npm:", "@")).collect();
                let first = specs.first().cloned().unwrap_or_default();
                let name = match first[1..].find('@') {
                    Some(i) => first[..i + 1].to_string(),
                    None => first.clone(),
                };
                let deps = e
                    .get("dependencies")
                    .and_then(|d| d.as_mapping())
                    .map(|d| {
                        d.iter()
                            .filter_map(|(n, r)| {
                                Some((
                                    n.as_str()?.to_string(),
                                    yaml_str(r).map(|r| r.trim_start_matches("npm:").to_string()),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                lock.packages.push(LockPkg {
                    name,
                    version: e.get("version").and_then(yaml_str).unwrap_or_default(),
                    registry: e.get("resolution").and_then(yaml_str),
                    integrity: e.get("checksum").and_then(yaml_str),
                    internal: key.contains("@workspace:")
                        || e.get("linkType").and_then(yaml_str).as_deref() == Some("soft"),
                    deps,
                    specs,
                    line: line_of(text, key, None),
                    ..LockPkg::default()
                });
            }
        }
    } else {
        let mut cur: Option<LockPkg> = None;
        let mut in_deps = false;
        for (i, line) in text.lines().enumerate() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            if !line.starts_with(' ') {
                if let Some(c) = cur.take() {
                    lock.packages.push(c);
                }
                let specs: Vec<String> = line
                    .trim_end_matches(':')
                    .split(',')
                    .map(|s| s.trim().trim_matches('"').to_string())
                    .collect();
                let first = specs.first().cloned().unwrap_or_default();
                let name = match first.get(1..).and_then(|r| r.find('@')) {
                    Some(i) => first[..i + 1].to_string(),
                    None => first.clone(),
                };
                cur = Some(LockPkg {
                    name,
                    specs,
                    line: i as u32 + 1,
                    ..LockPkg::default()
                });
                in_deps = false;
                continue;
            }
            let Some(c) = cur.as_mut() else { continue };
            let t = line.trim();
            let indent = line.len() - line.trim_start().len();
            if indent <= 2 {
                in_deps = t == "dependencies:" || t == "optionalDependencies:";
                let (k, val) = t.split_once(' ').unwrap_or((t, ""));
                let val = val.trim().trim_matches('"').to_string();
                match k {
                    "version" => c.version = val,
                    "resolved" => c.registry = Some(val),
                    "integrity" => c.integrity = Some(val),
                    _ => {}
                }
            } else if in_deps {
                let (k, val) = t.split_once(' ').unwrap_or((t, ""));
                c.deps.push((
                    k.trim_matches('"').to_string(),
                    Some(val.trim().trim_matches('"').to_string()),
                ));
            }
        }
        if let Some(c) = cur.take() {
            lock.packages.push(c);
        }
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Js));
    // Yarn's own ecosystem name on the project at the root.
    if let Some(p) = b.at(root, Family::Js) {
        let pr = &mut b.g.projects[p as usize];
        if !pr.ecosystems.iter().any(|e| e == "yarn") {
            pr.ecosystems.push("yarn".into());
        }
    }
}
