//! NuGet and .NET projects: `*.csproj`, `*.fsproj`, `*.vbproj`, `Directory.Packages.props`,
//! `packages.config`, `packages.lock.json`.

use crate::util::{base_name, dir_of, join};
use crate::{Builder, DepScope, Family, Lock, LockPkg, TargetKind};
use std::collections::BTreeMap;

fn attr_or_child(n: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    n.attribute(name).map(String::from).or_else(|| {
        n.children()
            .find(|c| c.is_element() && c.tag_name().name() == name)
            .and_then(|c| c.text())
            .map(|t| t.trim().to_string())
    })
}

fn property(doc: &roxmltree::Document<'_>, name: &str) -> Option<String> {
    doc.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == name)
        .and_then(|n| n.text())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// `Directory.Packages.props`: central package versions for the directory and below.
pub fn central(b: &mut Builder<'_>, path: &str, text: &str) {
    let doc = match roxmltree::Document::parse(text) {
        Ok(d) => d,
        Err(e) => return b.warn(path, format!("not valid XML (line {})", e.pos().row)),
    };
    let mut m = BTreeMap::new();
    for n in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "PackageVersion")
    {
        if let (Some(i), Some(v)) = (n.attribute("Include"), attr_or_child(n, "Version")) {
            m.insert(i.to_ascii_lowercase(), v);
        }
    }
    b.central_versions.insert(dir_of(path).to_string(), m);
}

fn central_version(b: &Builder<'_>, dir: &str, name: &str) -> Option<String> {
    let mut d = dir;
    loop {
        if let Some(v) = b
            .central_versions
            .get(d)
            .and_then(|m| m.get(&name.to_ascii_lowercase()))
        {
            return Some(v.clone());
        }
        if d.is_empty() {
            return None;
        }
        d = dir_of(d);
    }
}

/// A .NET project file.
pub fn project(b: &mut Builder<'_>, path: &str, text: &str) {
    let doc = match roxmltree::Document::parse(text) {
        Ok(d) => d,
        Err(e) => return b.warn(path, format!("not valid XML (line {})", e.pos().row)),
    };
    let root = dir_of(path).to_string();
    let stem = base_name(path)
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(path)
        .to_string();
    let name = property(&doc, "AssemblyName")
        .or_else(|| property(&doc, "PackageId"))
        .unwrap_or_else(|| stem.clone());
    let p = b.project(&root, Family::Dotnet, "nuget", path, &name);
    {
        let pr = &mut b.g.projects[p as usize];
        pr.manifest = path.to_string();
        pr.version = property(&doc, "Version").or_else(|| property(&doc, "PackageVersion"));
        if let Some(l) = property(&doc, "PackageLicenseExpression") {
            pr.licence = Some(l);
            pr.licence_source = Some(format!("{path} (PackageLicenseExpression)"));
        }
        pr.private = property(&doc, "IsPackable").as_deref() == Some("false");
    }
    let mut test = property(&doc, "IsTestProject").as_deref() == Some("true");
    for n in doc.descendants().filter(|n| n.is_element()) {
        let line = doc.text_pos_at(n.range().start).row;
        match n.tag_name().name() {
            "PackageReference" => {
                let Some(inc) = n.attribute("Include").or_else(|| n.attribute("Update")) else {
                    continue;
                };
                if matches!(
                    inc,
                    "Microsoft.NET.Test.Sdk" | "xunit" | "NUnit" | "MSTest.TestFramework"
                ) {
                    test = true;
                }
                let v = attr_or_child(n, "Version")
                    .or_else(|| attr_or_child(n, "VersionOverride"))
                    .or_else(|| central_version(b, &root, inc));
                let private =
                    attr_or_child(n, "PrivateAssets").is_some_and(|a| a.eq_ignore_ascii_case("all"));
                let scope = if private { DepScope::Build } else { DepScope::Prod };
                b.dep(p, inc, v.as_deref().unwrap_or(""), scope, path, line, None);
                if let Some(v) = v.filter(|v| !v.contains(['[', '(', '*']))
                    && let Some(d) = b.g.dependencies.last_mut()
                    && d.name == inc
                {
                    d.version = Some(v);
                }
            }
            "ProjectReference" => {
                let Some(inc) = n.attribute("Include") else {
                    continue;
                };
                let target = join(&root, inc);
                let n2 = base_name(&inc.replace('\\', "/"))
                    .rsplit_once('.')
                    .map(|(s, _)| s.to_string())
                    .unwrap_or_default();
                b.dep(p, &n2, inc, DepScope::Prod, path, line, target);
            }
            _ => {}
        }
    }
    let exe = property(&doc, "OutputType")
        .is_some_and(|o| o.eq_ignore_ascii_case("exe") || o.eq_ignore_ascii_case("winexe"))
        || doc
            .root_element()
            .attribute("Sdk")
            .is_some_and(|s| s.contains(".Web"));
    let kind = if test {
        TargetKind::Test
    } else if exe {
        TargetKind::Binary
    } else {
        TargetKind::Library
    };
    b.target(p, &name, kind, &root, path, base_name(path));
}

/// `packages.config` (the pre-SDK format).
pub fn packages_config(b: &mut Builder<'_>, path: &str, text: &str) {
    let doc = match roxmltree::Document::parse(text) {
        Ok(d) => d,
        Err(e) => return b.warn(path, format!("not valid XML (line {})", e.pos().row)),
    };
    let root = dir_of(path).to_string();
    let p = b.project(&root, Family::Dotnet, "nuget", path, "");
    for n in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "package")
    {
        let (Some(id), Some(v)) = (n.attribute("id"), n.attribute("version")) else {
            continue;
        };
        let scope = if n.attribute("developmentDependency") == Some("true") {
            DepScope::Dev
        } else {
            DepScope::Prod
        };
        b.dep(p, id, v, scope, path, doc.text_pos_at(n.range().start).row, None);
        if let Some(d) = b.g.dependencies.last_mut()
            && d.name == id
        {
            d.version = Some(v.to_string());
        }
    }
}

/// `packages.lock.json`.
pub fn lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return b.warn(path, format!("not valid JSON ({e})")),
    };
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Dotnet,
        ecosystem: "nuget",
        graph: true,
        ..Lock::default()
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut direct = Vec::new();
    for (_, fw) in v
        .get("dependencies")
        .and_then(|d| d.as_object())
        .into_iter()
        .flatten()
    {
        for (name, e) in fw.as_object().into_iter().flatten() {
            let kind = e.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let version = e
                .get("resolved")
                .and_then(|t| t.as_str())
                .unwrap_or_default()
                .to_string();
            if kind == "Direct" {
                direct.push((name.clone(), Some(version.clone())));
            }
            if !seen.insert((name.to_ascii_lowercase(), version.clone())) {
                continue;
            }
            lock.packages.push(LockPkg {
                name: name.clone(),
                version,
                integrity: e.get("contentHash").and_then(|t| t.as_str()).map(String::from),
                internal: kind == "Project",
                deps: e
                    .get("dependencies")
                    .and_then(|d| d.as_object())
                    .map(|d| {
                        d.iter()
                            .map(|(n, r)| {
                                (
                                    n.clone(),
                                    r.as_str().map(|s| {
                                        s.trim_matches(['[', ']', '(', ')', ' '])
                                            .split(',')
                                            .next()
                                            .unwrap_or("")
                                            .to_string()
                                    }),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                line: crate::util::line_of(text, &format!("\"{name}\""), None),
                ..LockPkg::default()
            });
        }
    }
    lock.importers.push((dir_of(path).to_string(), direct));
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Dotnet));
}
