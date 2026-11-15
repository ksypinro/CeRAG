//! Maven and Gradle, statically: `pom.xml`, `build.gradle(.kts)`, `settings.gradle(.kts)`,
//! `gradle/libs.versions.toml`, `gradle.lockfile`. Nothing is evaluated: Gradle builds that compute
//! dependencies in code are only partly understood.

use crate::util::{base_name, dir_of, join, line_at, quoted};
use crate::{Builder, DepScope, Family, Lock, LockPkg, TargetKind};
use std::collections::BTreeMap;

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

fn text_of(n: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    child(n, name)
        .and_then(|c| c.text())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

fn subst(s: &str, props: &BTreeMap<String, String>) -> String {
    let mut out = s.to_string();
    for _ in 0..4 {
        let Some(i) = out.find("${") else { break };
        let Some(j) = out[i..].find('}') else { break };
        let key = out[i + 2..i + j].to_string();
        match props.get(&key) {
            Some(v) => out = format!("{}{}{}", &out[..i], v, &out[i + j + 1..]),
            None => break,
        }
    }
    out
}

fn layout_targets(b: &mut Builder<'_>, p: u32, root: &str, manifest: &str, name: &str, binary: bool) {
    let at = |rel: &str| {
        if root.is_empty() {
            rel.to_string()
        } else {
            format!("{root}/{rel}")
        }
    };
    for lang in ["java", "kotlin", "scala", "groovy"] {
        let main = at(&format!("src/main/{lang}"));
        if b.dirs.contains(&main) {
            let kind = if binary {
                TargetKind::Binary
            } else {
                TargetKind::Library
            };
            b.target(p, name, kind, &main, manifest, &format!("src/main/{lang}"));
        }
        let test = at(&format!("src/test/{lang}"));
        if b.dirs.contains(&test) {
            b.target(
                p,
                &format!("{name} (tests)"),
                TargetKind::Test,
                &test,
                "convention",
                &format!("src/test/{lang}"),
            );
        }
    }
}

/// `pom.xml`.
pub fn pom(b: &mut Builder<'_>, path: &str, text: &str) {
    let doc = match roxmltree::Document::parse(text) {
        Ok(d) => d,
        Err(e) => return b.warn(path, format!("not valid XML (line {})", e.pos().row)),
    };
    let root_el = doc.root_element();
    if root_el.tag_name().name() != "project" {
        return;
    }
    let root = dir_of(path).to_string();
    let parent = child(root_el, "parent");
    let group = text_of(root_el, "groupId")
        .or_else(|| parent.and_then(|p| text_of(p, "groupId")))
        .unwrap_or_default();
    let artifact = text_of(root_el, "artifactId").unwrap_or_default();
    let version = text_of(root_el, "version").or_else(|| parent.and_then(|p| text_of(p, "version")));
    let mut props: BTreeMap<String, String> = BTreeMap::new();
    if let Some(ps) = child(root_el, "properties") {
        for c in ps.children().filter(|c| c.is_element()) {
            props.insert(
                c.tag_name().name().to_string(),
                c.text().unwrap_or("").trim().to_string(),
            );
        }
    }
    if let Some(v) = &version {
        props.insert("project.version".into(), v.clone());
        props.insert("version".into(), v.clone());
    }
    props.insert("project.groupId".into(), group.clone());
    let name = if group.is_empty() {
        artifact.clone()
    } else {
        format!("{group}:{artifact}")
    };
    let p = b.project(&root, Family::Jvm, "maven", path, &name);
    {
        let pr = &mut b.g.projects[p as usize];
        pr.manifest = path.to_string();
        pr.version = version.map(|v| subst(&v, &props));
        if let Some(l) = child(root_el, "licenses")
            .and_then(|l| child(l, "license"))
            .and_then(|l| text_of(l, "name"))
        {
            pr.licence = Some(l);
            pr.licence_source = Some(format!("{path} (licenses)"));
        }
    }
    let mut managed: BTreeMap<String, String> = BTreeMap::new();
    if let Some(dm) = child(root_el, "dependencyManagement").and_then(|d| child(d, "dependencies")) {
        for d in dm
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "dependency")
        {
            if let (Some(g), Some(a), Some(v)) = (
                text_of(d, "groupId"),
                text_of(d, "artifactId"),
                text_of(d, "version"),
            ) {
                managed.insert(format!("{}:{}", subst(&g, &props), a), subst(&v, &props));
            }
        }
    }
    if let Some(ds) = child(root_el, "dependencies") {
        for d in ds
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "dependency")
        {
            let (Some(g), Some(a)) = (text_of(d, "groupId"), text_of(d, "artifactId")) else {
                continue;
            };
            let key = format!("{}:{}", subst(&g, &props), a);
            let v = text_of(d, "version")
                .map(|v| subst(&v, &props))
                .or_else(|| managed.get(&key).cloned());
            let scope = match text_of(d, "scope").as_deref() {
                Some("test") => DepScope::Test,
                Some("provided") => DepScope::Peer,
                _ if text_of(d, "optional").as_deref() == Some("true") => DepScope::Optional,
                _ => DepScope::Prod,
            };
            let line = doc.text_pos_at(d.range().start).row;
            b.dep(p, &key, v.as_deref().unwrap_or(""), scope, path, line, None);
            if let Some(v) = v.filter(|v| !v.starts_with('[') && !v.starts_with('(') && !v.contains("${"))
                && let Some(dd) = b.g.dependencies.last_mut()
                && dd.name == key
            {
                dd.version = Some(v);
            }
        }
    }
    if let Some(ms) = child(root_el, "modules") {
        let globs: Vec<String> = ms
            .children()
            .filter(|c| c.is_element())
            .filter_map(|c| c.text())
            .filter_map(|m| join(&root, m.trim()))
            .collect();
        if !globs.is_empty() {
            b.members.push((p, Family::Jvm, globs));
            if text_of(root_el, "packaging").as_deref() == Some("pom") {
                b.g.projects[p as usize].kind = "workspace".into();
            }
        }
    }
    let binary = text_of(root_el, "packaging").as_deref() == Some("war")
        || text.contains("<mainClass>")
        || text.contains("spring-boot-maven-plugin");
    layout_targets(b, p, &root, path, &artifact, binary);
}

const CONFS: [(&str, DepScope); 16] = [
    ("implementation", DepScope::Prod),
    ("api", DepScope::Prod),
    ("compile", DepScope::Prod),
    ("runtimeOnly", DepScope::Prod),
    ("compileOnly", DepScope::Peer),
    ("compileOnlyApi", DepScope::Peer),
    ("testImplementation", DepScope::Test),
    ("testRuntimeOnly", DepScope::Test),
    ("testCompileOnly", DepScope::Test),
    ("androidTestImplementation", DepScope::Test),
    ("testFixturesImplementation", DepScope::Test),
    ("kapt", DepScope::Build),
    ("ksp", DepScope::Build),
    ("annotationProcessor", DepScope::Build),
    ("classpath", DepScope::Build),
    ("debugImplementation", DepScope::Dev),
];

fn gradle_project_dir(b: &Builder<'_>, settings_dir: &str, gpath: &str) -> Option<String> {
    if let Some(d) = b.gradle_includes.get(gpath) {
        return Some(d.clone());
    }
    let rel = gpath.trim_start_matches(':').replace(':', "/");
    join(settings_dir, &rel)
}

/// `build.gradle` and `build.gradle.kts`.
pub fn gradle(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    // The project's Gradle path from settings, else its directory name.
    let gname = b
        .gradle_includes
        .iter()
        .find(|(_, d)| **d == root)
        .map(|(g, _)| g.trim_start_matches(':').replace(':', "-"))
        .unwrap_or_default();
    let group = text
        .lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("group")
                .map(str::trim)
                .filter(|r| r.starts_with('=') || r.starts_with('"') || r.starts_with('\''))
        })
        .and_then(|r| quoted(r).into_iter().next().map(|(_, s)| s));
    let version = text
        .lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("version")
                .map(str::trim)
                .filter(|r| r.starts_with('=') || r.starts_with('"') || r.starts_with('\''))
        })
        .and_then(|r| quoted(r).into_iter().next().map(|(_, s)| s));
    let short = if gname.is_empty() {
        if root.is_empty() {
            String::new()
        } else {
            base_name(&root).to_string()
        }
    } else {
        gname
    };
    let name = match (&group, short.is_empty()) {
        (Some(g), false) => format!("{g}:{short}"),
        _ => short.clone(),
    };
    let p = b.project(&root, Family::Jvm, "gradle", path, &name);
    if let Some(v) = version {
        b.g.projects[p as usize].version.get_or_insert(v);
    }
    let settings_dir = {
        // The nearest directory with a settings file read earlier, else the repository root.
        let mut d = root.as_str();
        loop {
            if b.has(&format!(
                "{}settings.gradle.kts",
                if d.is_empty() {
                    String::new()
                } else {
                    format!("{d}/")
                }
            )) || b.has(&format!(
                "{}settings.gradle",
                if d.is_empty() {
                    String::new()
                } else {
                    format!("{d}/")
                }
            )) || d.is_empty()
            {
                break d.to_string();
            }
            d = dir_of(d);
        }
    };
    let mut in_deps = 0i32;
    let mut depth = 0i32;
    for (off, l) in text.split_inclusive('\n').scan(0usize, |acc, l| {
        let o = *acc;
        *acc += l.len();
        Some((o, l))
    }) {
        let t = l.trim();
        if t.starts_with("dependencies") && t.contains('{') {
            in_deps = depth + 1;
        }
        depth += t.matches('{').count() as i32 - t.matches('}').count() as i32;
        if in_deps > 0 && depth < in_deps {
            in_deps = 0;
        }
        if in_deps == 0 {
            continue;
        }
        let word: String = t
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let Some(&(_, scope)) = CONFS.iter().find(|(c, _)| *c == word) else {
            continue;
        };
        let rest = &t[word.len()..];
        let line = line_at(text, off);
        if let Some(i) = rest.find("project(") {
            if let Some((_, gp)) = quoted(&rest[i..]).into_iter().next() {
                let dir = gradle_project_dir(b, &settings_dir, &gp);
                let n = gp.trim_start_matches(':').replace(':', "-");
                b.dep(p, &n, &gp, scope, path, line, dir);
            }
            continue;
        }
        if let Some(i) = rest.find("libs.") {
            let alias: String = rest[i + 5..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .collect();
            let key = alias.replace(['-', '_'], ".");
            if let Some((m, v)) = b.gradle_catalog.get(&key).cloned() {
                b.dep(p, &m, v.as_deref().unwrap_or(""), scope, path, line, None);
                if let Some(v) = v
                    && let Some(d) = b.g.dependencies.last_mut()
                    && d.name == m
                {
                    d.version = Some(v);
                }
            }
            continue;
        }
        let q = quoted(rest);
        let coord = if rest.contains("group:") || rest.contains("group =") {
            let get = |k: &str| {
                let i = rest.find(k)?;
                quoted(&rest[i..]).into_iter().next().map(|(_, s)| s)
            };
            match (get("group"), get("name")) {
                (Some(g), Some(n)) => Some(match get("version") {
                    Some(v) => format!("{g}:{n}:{v}"),
                    None => format!("{g}:{n}"),
                }),
                _ => None,
            }
        } else {
            q.into_iter().next().map(|(_, s)| s)
        };
        if let Some(c) = coord {
            let parts: Vec<&str> = c.split(':').collect();
            if parts.len() >= 2 {
                let m = format!("{}:{}", parts[0], parts[1]);
                let v = parts.get(2).map(|v| v.to_string());
                b.dep(p, &m, v.as_deref().unwrap_or(""), scope, path, line, None);
                if let Some(v) = v.filter(|v| !v.contains('+') && !v.contains('[') && !v.contains('$'))
                    && let Some(d) = b.g.dependencies.last_mut()
                    && d.name == m
                {
                    d.version = Some(v);
                }
            }
        }
    }
    let binary = text.contains("application")
        && (text.contains("mainClass")
            || text.contains("id(\"application\")")
            || text.contains("id 'application'"))
        || text.contains("com.android.application");
    let tname = if short.is_empty() {
        "root".to_string()
    } else {
        short
    };
    layout_targets(b, p, &root, path, &tname, binary);
}

/// `settings.gradle(.kts)`: the root project's name and included projects.
pub fn gradle_settings(b: &mut Builder<'_>, path: &str, text: &str) {
    let root = dir_of(path).to_string();
    let mut name = String::new();
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with("rootProject.name") {
            if let Some((_, s)) = quoted(t).into_iter().next() {
                name = s;
            }
        } else if t.starts_with("include") {
            for (_, s) in quoted(t) {
                let dir = join(&root, &s.trim_start_matches(':').replace(':', "/")).unwrap_or_default();
                let key = if s.starts_with(':') {
                    s.clone()
                } else {
                    format!(":{s}")
                };
                b.gradle_includes.insert(key, dir);
            }
        }
    }
    let p = b.project(&root, Family::Jvm, "gradle", path, &name);
    if !name.is_empty() {
        b.g.projects[p as usize].name = name;
    }
    let globs: Vec<String> = b.gradle_includes.values().cloned().collect();
    if !globs.is_empty() {
        b.members.push((p, Family::Jvm, globs));
    }
}

/// `libs.versions.toml`: the version catalogue.
pub fn version_catalog(b: &mut Builder<'_>, path: &str, text: &str) {
    let t: toml::Table = match text.parse() {
        Ok(t) => t,
        Err(e) => return b.warn(path, format!("not valid TOML ({})", e.message())),
    };
    let versions: BTreeMap<String, String> = t
        .get("versions")
        .and_then(|v| v.as_table())
        .map(|v| {
            v.iter()
                .filter_map(|(k, x)| Some((k.clone(), x.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    for (alias, lib) in t
        .get("libraries")
        .and_then(|v| v.as_table())
        .into_iter()
        .flatten()
    {
        let (module, version) = match lib {
            toml::Value::String(s) => {
                let p: Vec<&str> = s.split(':').collect();
                (
                    p.iter().take(2).copied().collect::<Vec<_>>().join(":"),
                    p.get(2).map(|v| v.to_string()),
                )
            }
            toml::Value::Table(m) => {
                let module = m
                    .get("module")
                    .and_then(|x| x.as_str())
                    .map(String::from)
                    .or_else(|| {
                        Some(format!(
                            "{}:{}",
                            m.get("group")?.as_str()?,
                            m.get("name")?.as_str()?
                        ))
                    })
                    .unwrap_or_default();
                let version = match m.get("version") {
                    Some(toml::Value::String(s)) => Some(s.clone()),
                    Some(toml::Value::Table(v)) => v
                        .get("ref")
                        .and_then(|r| r.as_str())
                        .and_then(|r| versions.get(r).cloned()),
                    _ => None,
                };
                (module, version)
            }
            _ => continue,
        };
        b.gradle_catalog
            .insert(alias.replace(['-', '_'], "."), (module, version));
    }
}

/// `gradle.lockfile`.
pub fn gradle_lock(b: &mut Builder<'_>, path: &str, text: &str) {
    let mut lock = Lock {
        file: path.to_string(),
        family: Family::Jvm,
        ecosystem: "gradle",
        graph: false,
        ..Lock::default()
    };
    for (i, l) in text.lines().enumerate() {
        let l = l.trim();
        if l.starts_with('#') || l.starts_with("empty=") || l.is_empty() {
            continue;
        }
        let (coord, confs) = l.split_once('=').unwrap_or((l, ""));
        let parts: Vec<&str> = coord.split(':').collect();
        if parts.len() < 3 {
            continue;
        }
        lock.packages.push(LockPkg {
            name: format!("{}:{}", parts[0], parts[1]),
            version: parts[2].to_string(),
            dev: !confs.is_empty() && confs.split(',').all(|c| c.to_ascii_lowercase().contains("test")),
            line: i as u32 + 1,
            ..LockPkg::default()
        });
    }
    b.locks.push(lock);
    b.g.lockfiles.push((path.to_string(), Family::Jvm));
}
