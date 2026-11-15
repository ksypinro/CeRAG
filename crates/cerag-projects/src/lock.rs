//! Lockfile resolution: declared dependencies get their resolved version, registry and integrity hash,
//! and each project gets the transitive dependencies its lockfile records (GRA-070).
//!
//! A lockfile covers the projects of its family at or below its directory, unless a deeper lockfile of
//! the same family covers them. Where the lockfile records each package's dependencies (npm, pnpm,
//! Yarn, Cargo, Poetry, uv, NuGet), a project's transitive dependencies are the closure of its direct
//! ones. Otherwise (Pipenv, Gradle, Conan) every locked package that is not a direct dependency is
//! transitive for the project at the lockfile's directory. `go.sum` only adds integrity hashes: `go.mod`
//! already lists indirect requirements.

use crate::util::{dir_of, norm_name, pick};
use crate::{Builder, DepScope, Dependency, Family, Lock, Package};
use std::collections::{BTreeSet, HashMap, VecDeque};

fn under(root: &str, dir: &str) -> bool {
    dir.is_empty() || root == dir || root.starts_with(&format!("{dir}/"))
}

fn rel(root: &str, dir: &str) -> String {
    if dir.is_empty() {
        root.to_string()
    } else {
        root.strip_prefix(dir)
            .unwrap_or(root)
            .trim_start_matches('/')
            .to_string()
    }
}

struct Index<'l> {
    lock: &'l Lock,
    by_name: HashMap<String, Vec<usize>>,
    by_install: HashMap<&'l str, usize>,
}

impl<'l> Index<'l> {
    fn new(lock: &'l Lock) -> Self {
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_install = HashMap::new();
        for (i, p) in lock.packages.iter().enumerate() {
            by_name
                .entry(norm_name(lock.family, &p.name))
                .or_default()
                .push(i);
            if !p.install_path.is_empty() {
                by_install.insert(p.install_path.as_str(), i);
            }
        }
        Self {
            lock,
            by_name,
            by_install,
        }
    }

    /// The package a reference (`name` with a version or requirement) resolves to, seen from `from`
    /// (an npm install path, for nested `node_modules`).
    fn resolve(&self, name: &str, verspec: Option<&str>, from: &str) -> Option<usize> {
        let cands = self.by_name.get(&norm_name(self.lock.family, name))?;
        if cands.len() == 1 {
            return Some(cands[0]);
        }
        let pk = &self.lock.packages;
        if let Some(v) = verspec {
            let v = v.split('(').next().unwrap_or(v);
            if let Some(&i) = cands.iter().find(|&&i| pk[i].version == v) {
                return Some(i);
            }
            let spec = format!("{name}@{v}");
            if let Some(&i) = cands.iter().find(|&&i| pk[i].specs.contains(&spec)) {
                return Some(i);
            }
        }
        // npm: the nearest node_modules up from `from`.
        if !self.by_install.is_empty() {
            let mut base = from.to_string();
            loop {
                let key = if base.is_empty() {
                    format!("node_modules/{name}")
                } else {
                    format!("{base}/node_modules/{name}")
                };
                if let Some(&i) = self.by_install.get(key.as_str()) {
                    return Some(i);
                }
                if base.is_empty() {
                    break;
                }
                base = match base.rfind("/node_modules/") {
                    Some(i) => base[..i].to_string(),
                    None => String::new(),
                };
            }
        }
        let versions: Vec<&str> = cands.iter().map(|&i| pk[i].version.as_str()).collect();
        let best = pick(&versions, verspec.unwrap_or(""))?;
        cands.iter().copied().find(|&i| pk[i].version == best)
    }
}

pub fn resolve(b: &mut Builder<'_>) {
    let locks = std::mem::take(&mut b.locks);
    // The deepest lockfile of a family containing a project covers it.
    let mut cover: HashMap<u32, usize> = HashMap::new();
    for (li, l) in locks.iter().enumerate() {
        if l.ecosystem == "gosum" {
            continue;
        }
        let dir = dir_of(&l.file);
        for (pi, p) in b.g.projects.iter().enumerate() {
            if p.family != l.family || !under(&p.root, dir) {
                continue;
            }
            let better = match cover.get(&(pi as u32)) {
                None => true,
                Some(&o) => dir_of(&locks[o].file).len() < dir.len(),
            };
            if better {
                cover.insert(pi as u32, li);
            }
        }
    }
    let mut registered: HashMap<(usize, usize), u32> = HashMap::new();
    let mut register = |b: &mut Builder<'_>, li: usize, pi: usize| -> u32 {
        *registered.entry((li, pi)).or_insert_with(|| {
            let l = &locks[li];
            let p = &l.packages[pi];
            b.g.packages.push(Package {
                family: l.family,
                name: p.name.clone(),
                version: p.version.clone(),
                registry: p.registry.clone(),
                integrity: p.integrity.clone(),
                licence: p.licence.clone(),
                lockfile: l.file.clone(),
            });
            b.g.packages.len() as u32 - 1
        })
    };
    let mut new_deps: Vec<Dependency> = Vec::new();
    let n_projects = b.g.projects.len() as u32;
    for project in 0..n_projects {
        let Some(&li) = cover.get(&project) else { continue };
        let l = &locks[li];
        let idx = Index::new(l);
        let dir = dir_of(&l.file);
        let (root, pname) = {
            let p = &b.g.projects[project as usize];
            (p.root.clone(), p.name.clone())
        };
        {
            let p = &mut b.g.projects[project as usize];
            if !p.ecosystems.iter().any(|e| e == l.ecosystem) {
                p.ecosystems.push(l.ecosystem.to_string());
            }
        }
        let from = rel(&root, dir);
        // Exact versions the lockfile records for this project's direct dependencies.
        let importer: HashMap<String, Option<String>> = l
            .importers
            .iter()
            .filter(|(k, _)| *k == root || *k == pname)
            .flat_map(|(_, deps)| deps.iter().map(|(n, v)| (norm_name(l.family, n), v.clone())))
            .collect();
        let mut direct: BTreeSet<usize> = BTreeSet::new();
        for d in
            b.g.dependencies
                .iter_mut()
                .filter(|d| d.project == project && d.direct)
        {
            if d.internal.is_some() || d.path.is_some() && l.family != Family::Python {
                continue;
            }
            let pinned = importer.get(&norm_name(l.family, &d.name)).cloned().flatten();
            if pinned
                .as_deref()
                .is_some_and(|v| v.starts_with("link:") || v.starts_with("workspace:"))
            {
                continue;
            }
            let spec = pinned.as_deref().unwrap_or(&d.requirement);
            if let Some(i) = idx.resolve(&d.name, Some(spec), &from) {
                let pk = &l.packages[i];
                if pk.internal {
                    continue;
                }
                d.version = Some(pk.version.clone());
                direct.insert(i);
            }
        }
        // Register after the mutable borrow of dependencies ends.
        let assign: Vec<(usize, usize)> =
            b.g.dependencies
                .iter()
                .enumerate()
                .filter(|(_, d)| {
                    d.project == project
                        && d.direct
                        && d.version.is_some()
                        && d.package.is_none()
                        && d.internal.is_none()
                })
                .filter_map(|(di, d)| {
                    let i = idx.resolve(&d.name, d.version.as_deref(), &from)?;
                    Some((di, i))
                })
                .collect();
        for (di, i) in assign {
            let g = register(b, li, i);
            b.g.dependencies[di].package = Some(g);
        }
        // Transitive dependencies.
        let mut reached: Vec<usize> = Vec::new();
        if l.graph {
            let mut seen: BTreeSet<usize> = direct.clone();
            let mut q: VecDeque<usize> = direct.iter().copied().collect();
            while let Some(i) = q.pop_front() {
                let pk = &l.packages[i];
                for (n, v) in &pk.deps {
                    if let Some(j) = idx.resolve(n, v.as_deref(), &pk.install_path)
                        && seen.insert(j)
                    {
                        q.push_back(j);
                        reached.push(j);
                    }
                }
            }
        } else if root == dir || b.at(dir, l.family).is_none() {
            reached = (0..l.packages.len()).filter(|i| !direct.contains(i)).collect();
        }
        for i in reached {
            let pk = &l.packages[i];
            if pk.internal {
                continue;
            }
            let g = register(b, li, i);
            new_deps.push(Dependency {
                project,
                name: pk.name.clone(),
                requirement: String::new(),
                version: Some(pk.version.clone()),
                scope: if pk.dev { DepScope::Dev } else { DepScope::Prod },
                direct: false,
                manifest: l.file.clone(),
                line: pk.line,
                package: Some(g),
                internal: None,
                path: None,
            });
        }
    }
    // go.sum: integrity hashes for modules go.mod requires.
    for l in locks.iter().filter(|l| l.ecosystem == "gosum") {
        let dir = dir_of(&l.file);
        let hashes: HashMap<(&str, &str), &str> = l
            .packages
            .iter()
            .filter_map(|p| Some(((p.name.as_str(), p.version.as_str()), p.integrity.as_deref()?)))
            .collect();
        let projects: Vec<u32> = (0..n_projects)
            .filter(|&p| {
                b.g.projects[p as usize].root == dir && b.g.projects[p as usize].family == Family::Go
            })
            .collect();
        for d in b.g.dependencies.iter_mut().chain(new_deps.iter_mut()) {
            if !projects.contains(&d.project) {
                continue;
            }
            let Some(v) = d.version.clone() else { continue };
            if let Some(h) = hashes.get(&(d.name.as_str(), v.as_str())).map(|h| h.to_string()) {
                b.g.packages.push(Package {
                    family: Family::Go,
                    name: d.name.clone(),
                    version: v,
                    registry: None,
                    integrity: Some(h),
                    licence: None,
                    lockfile: l.file.clone(),
                });
                d.package = Some(b.g.packages.len() as u32 - 1);
            }
        }
    }
    b.g.dependencies.extend(new_deps);
}
