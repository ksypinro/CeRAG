//! Module resolution per language family (BP-14 design: resolution inputs per language).
//!
//! | Family | Inputs |
//! |---|---|
//! | Python | package roots: the repository root, `src/`, and every directory with `pyproject.toml`, `setup.cfg` or `setup.py` (and its `src/`); relative imports; `__init__.py` |
//! | TypeScript, JavaScript | relative specifiers with extensions and `index` files; `tsconfig.json`/`jsconfig.json` `baseUrl` and `paths`; `package.json` names of workspace packages with `exports`, `types`, `module` or `main` |
//! | Go | module path from `go.mod` plus the package directory |
//! | Rust | crate roots from `Cargo.toml` (`[lib] path`, `src/lib.rs`, `src/main.rs`) and the module tree (`a.rs` or `a/mod.rs`), `crate`, `self`, `super` and workspace crate names |
//! | Java, Kotlin | package and fully qualified names (in the symbol table) |
//! | C# | namespaces (in the symbol table) |
//! | C, C++ | the including file's directory, `-I` and `-isystem` directories from `compile_commands.json` when present, otherwise a search for a unique file with that path suffix |

use crate::summary::PackageId;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A language family: languages that resolve against each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    /// Python.
    Python,
    /// TypeScript, TSX, JavaScript.
    Js,
    /// Go.
    Go,
    /// Rust.
    Rust,
    /// Java and Kotlin.
    Jvm,
    /// C#.
    CSharp,
    /// C and C++.
    C,
    /// Anything else: name-based only.
    Other,
}

impl Family {
    /// The family of a facts language name.
    pub fn of(language: &str) -> Family {
        match language {
            "python" => Family::Python,
            "typescript" | "tsx" | "javascript" | "jsx" => Family::Js,
            "go" => Family::Go,
            "rust" => Family::Rust,
            "java" | "kotlin" => Family::Jvm,
            "csharp" => Family::CSharp,
            "c" | "cpp" => Family::C,
            _ => Family::Other,
        }
    }

    /// Path separator of qualified names in this family.
    pub fn separators(self) -> &'static [&'static str] {
        match self {
            Family::Rust => &["::"],
            Family::C => &["::", "->", "."],
            _ => &["."],
        }
    }
}

/// Manifest files the linker reads, by base name.
pub const MANIFESTS: [&str; 12] = [
    "CODEOWNERS",
    "OWNERS",
    "go.mod",
    "Cargo.toml",
    "package.json",
    "tsconfig.json",
    "jsconfig.json",
    "pyproject.toml",
    "setup.cfg",
    "setup.py",
    "compile_commands.json",
    "tsconfig.base.json",
];

/// Whether `path` is a manifest the linker reads.
pub fn is_manifest(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    MANIFESTS.contains(&base)
}

fn dir_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

fn join(dir: &str, rel: &str) -> String {
    if dir.is_empty() {
        rel.to_string()
    } else {
        format!("{dir}/{rel}")
    }
}

/// Normalises `a/./b/../c` to `a/c`. Paths that climb above the root give `None`.
pub fn normalise(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            p => out.push(p),
        }
    }
    Some(out.join("/"))
}

/// Strips `//` and `/* */` comments and trailing commas, for JSON-with-comments files (`tsconfig`).
fn strip_jsonc(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        let c = b[i] as char;
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
            i += 1;
        } else if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
        } else if c == '/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
        } else {
            out.push(c);
            i += 1;
        }
    }
    // Trailing commas before } or ].
    let mut cleaned = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    for (k, &c) in chars.iter().enumerate() {
        if c == ',' {
            let next = chars[k + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}') | Some(']')) {
                continue;
            }
        }
        cleaned.push(c);
    }
    cleaned
}

/// A value of `key = "value"` in a TOML section, read line by line (enough for `Cargo.toml` and
/// `pyproject.toml` names, versions and paths).
fn toml_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_section = l == format!("[{section}]");
            continue;
        }
        if in_section
            && let Some((k, v)) = l.split_once('=')
            && k.trim() == key
        {
            let v = v.trim();
            if let Some(s) = v.strip_prefix('"').and_then(|v| v.split('"').next()) {
                return Some(s.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
struct TsConfig {
    dir: String,
    base: Option<String>,
    paths: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone)]
struct NpmPackage {
    dir: String,
    entries: Vec<String>,
    version: String,
}

#[derive(Debug, Clone)]
struct Crate {
    dir: String,
    name: String,
    version: String,
    roots: Vec<String>,
}

/// Every module-resolution input of a generation.
#[derive(Debug, Clone, Default)]
pub struct ModuleIndex {
    files: BTreeSet<String>,
    dirs: HashMap<String, Vec<String>>,
    python_roots: Vec<String>,
    python_projects: Vec<(String, String, String)>,
    ts: Vec<TsConfig>,
    npm: BTreeMap<String, NpmPackage>,
    go: Vec<(String, String)>,
    crates: Vec<Crate>,
    includes: HashMap<String, Vec<String>>,
    all_includes: Vec<String>,
    /// Hash of every manifest's content: part of every memo key.
    pub manifest_hash: u64,
}

impl ModuleIndex {
    /// Builds the index from the generation's file paths and its manifest files' contents.
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a str>, manifests: &BTreeMap<String, Vec<u8>>) -> Self {
        let mut m = ModuleIndex::default();
        for p in paths {
            m.files.insert(p.to_string());
            m.dirs
                .entry(dir_of(p).to_string())
                .or_default()
                .push(p.to_string());
        }
        for v in m.dirs.values_mut() {
            v.sort();
        }
        let mut parts: Vec<Vec<u8>> = Vec::new();
        m.python_roots = vec![String::new(), "src/".into()];
        for (path, bytes) in manifests {
            // Ownership files do not affect resolution: an edit to them must not invalidate every memo.
            if matches!(path.rsplit('/').next(), Some("CODEOWNERS" | "OWNERS")) {
                continue;
            }
            parts.push(path.as_bytes().to_vec());
            parts.push(bytes.clone());
            let text = String::from_utf8_lossy(bytes);
            let dir = dir_of(path).to_string();
            let base = path.rsplit('/').next().unwrap_or(path);
            let slash = |d: &str| {
                if d.is_empty() {
                    String::new()
                } else {
                    format!("{d}/")
                }
            };
            match base {
                "go.mod" => {
                    if let Some(module) = text.lines().find_map(|l| {
                        l.trim()
                            .strip_prefix("module ")
                            .map(|s| s.trim().trim_matches('"').to_string())
                    }) {
                        m.go.push((dir, module));
                    }
                }
                "Cargo.toml" => {
                    if let Some(name) = toml_value(&text, "package", "name") {
                        let mut roots = Vec::new();
                        if let Some(p) = toml_value(&text, "lib", "path") {
                            roots.push(join(&dir, &p));
                        }
                        roots.push(join(&dir, "src/lib.rs"));
                        roots.push(join(&dir, "src/main.rs"));
                        m.crates.push(Crate {
                            name: toml_value(&text, "lib", "name").unwrap_or(name).replace('-', "_"),
                            version: toml_value(&text, "package", "version").unwrap_or_else(|| ".".into()),
                            dir,
                            roots,
                        });
                    }
                }
                "package.json" => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
                        && let Some(name) = v["name"].as_str()
                    {
                        let mut entries = Vec::new();
                        let exp = &v["exports"];
                        for e in [
                            exp.as_str(),
                            exp["."].as_str(),
                            exp["."]["import"].as_str(),
                            exp["."]["types"].as_str(),
                            exp["."]["default"].as_str(),
                            v["types"].as_str(),
                            v["typings"].as_str(),
                            v["module"].as_str(),
                            v["main"].as_str(),
                        ]
                        .into_iter()
                        .flatten()
                        {
                            entries.push(e.to_string());
                        }
                        entries.extend(["src/index".to_string(), "index".to_string()]);
                        m.npm.insert(
                            name.to_string(),
                            NpmPackage {
                                dir,
                                entries,
                                version: v["version"].as_str().unwrap_or(".").to_string(),
                            },
                        );
                    }
                }
                "tsconfig.json" | "jsconfig.json" | "tsconfig.base.json" => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&text)) {
                        let co = &v["compilerOptions"];
                        let base = co["baseUrl"].as_str().and_then(|b| normalise(&join(&dir, b)));
                        let root = base.clone().unwrap_or_else(|| dir.clone());
                        let paths = co["paths"]
                            .as_object()
                            .map(|o| {
                                o.iter()
                                    .map(|(k, v)| {
                                        let targets = v
                                            .as_array()
                                            .map(|a| {
                                                a.iter()
                                                    .filter_map(|t| t.as_str())
                                                    .filter_map(|t| normalise(&join(&root, t)))
                                                    .collect()
                                            })
                                            .unwrap_or_default();
                                        (k.clone(), targets)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        m.ts.push(TsConfig { dir, base, paths });
                    }
                }
                "pyproject.toml" | "setup.cfg" | "setup.py" => {
                    let d = slash(&dir);
                    if !m.python_roots.contains(&d) {
                        m.python_roots.push(d.clone());
                        m.python_roots.push(format!("{d}src/"));
                    }
                    if base == "pyproject.toml"
                        && let Some(name) = toml_value(&text, "project", "name")
                            .or_else(|| toml_value(&text, "tool.poetry", "name"))
                    {
                        let version = toml_value(&text, "project", "version")
                            .or_else(|| toml_value(&text, "tool.poetry", "version"))
                            .unwrap_or_else(|| ".".into());
                        m.python_projects.push((d, name, version));
                    }
                }
                "compile_commands.json" => {
                    if let Ok(serde_json::Value::Array(entries)) = serde_json::from_str(&text) {
                        for e in entries {
                            let file = e["file"].as_str().unwrap_or("").to_string();
                            let args: Vec<String> = match (&e["arguments"], e["command"].as_str()) {
                                (serde_json::Value::Array(a), _) => {
                                    a.iter().filter_map(|x| x.as_str().map(String::from)).collect()
                                }
                                (_, Some(c)) => c.split_whitespace().map(String::from).collect(),
                                _ => Vec::new(),
                            };
                            let edir = e["directory"].as_str().unwrap_or("").to_string();
                            let mut dirs = Vec::new();
                            let mut it = args.iter();
                            while let Some(a) = it.next() {
                                let d = if a == "-I" || a == "-isystem" {
                                    it.next().cloned()
                                } else {
                                    a.strip_prefix("-I")
                                        .or_else(|| a.strip_prefix("-isystem"))
                                        .map(String::from)
                                };
                                if let Some(d) = d.filter(|d| !d.is_empty()) {
                                    dirs.push(d);
                                }
                            }
                            // Build-machine paths are absolute: map each to the shortest suffix that is a
                            // file or directory of the repository.
                            let files = &m.files;
                            let rel = |p: &str| -> String {
                                let p = if p.starts_with('/') {
                                    p.to_string()
                                } else {
                                    join(&edir, p)
                                };
                                let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
                                for k in 0..parts.len() {
                                    let s = parts[k..].join("/");
                                    let prefix = format!("{s}/");
                                    if files.contains(&s)
                                        || files
                                            .range(prefix.clone()..)
                                            .next()
                                            .is_some_and(|f| f.starts_with(&prefix))
                                    {
                                        return s;
                                    }
                                }
                                p.trim_start_matches('/').to_string()
                            };
                            let dirs: Vec<String> = dirs.iter().map(|d| rel(d)).collect();
                            for d in &dirs {
                                if !m.all_includes.contains(d) {
                                    m.all_includes.push(d.clone());
                                }
                            }
                            m.includes.insert(rel(&file), dirs);
                        }
                    }
                }
                _ => {}
            }
        }
        m.python_roots.sort_by_key(|r| std::cmp::Reverse(r.len()));
        m.crates.sort_by_key(|c| std::cmp::Reverse(c.dir.len()));
        m.go.sort_by_key(|(d, _)| std::cmp::Reverse(d.len()));
        let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        m.manifest_hash = crate::summary::hash64(&refs);
        m
    }

    /// Whether `path` is a file of the generation.
    pub fn has(&self, path: &str) -> bool {
        self.files.contains(path)
    }

    /// Files directly in `dir`.
    pub fn dir_files(&self, dir: &str) -> &[String] {
        self.dirs.get(dir).map(Vec::as_slice).unwrap_or(&[])
    }

    fn first(&self, candidates: impl IntoIterator<Item = String>) -> Vec<String> {
        candidates.into_iter().find(|c| self.has(c)).into_iter().collect()
    }

    /// The package of a file, when a manifest above it names one (GRA-004).
    pub fn package_of(&self, path: &str, family: Family) -> PackageId {
        let under = |dir: &str| dir.is_empty() || path.starts_with(&format!("{dir}/"));
        let slash = |d: &str| {
            if d.is_empty() {
                String::new()
            } else {
                format!("{d}/")
            }
        };
        match family {
            Family::Go => self.go.iter().find(|(d, _)| under(d)).map(|(d, m)| PackageId {
                manager: "gomod".into(),
                name: m.clone(),
                version: ".".into(),
                root: slash(d),
            }),
            Family::Rust => self.crates.iter().find(|c| under(&c.dir)).map(|c| PackageId {
                manager: "cargo".into(),
                name: c.name.clone(),
                version: c.version.clone(),
                root: slash(&c.dir),
            }),
            Family::Js => self
                .npm
                .iter()
                .filter(|(_, p)| under(&p.dir))
                .max_by_key(|(_, p)| p.dir.len())
                .map(|(n, p)| PackageId {
                    manager: "npm".into(),
                    name: n.clone(),
                    version: p.version.clone(),
                    root: slash(&p.dir),
                }),
            Family::Python => self
                .python_projects
                .iter()
                .filter(|(d, _, _)| path.starts_with(d.as_str()))
                .max_by_key(|(d, _, _)| d.len())
                .map(|(d, n, v)| PackageId {
                    manager: "pypi".into(),
                    name: n.clone(),
                    version: v.clone(),
                    root: d.clone(),
                }),
            _ => None,
        }
        .unwrap_or_default()
    }

    // ---------------------------------------------------------------- Python

    /// The module file of a Python import specifier (`a.b`, `.sib`, `..core.models`) from `from`.
    pub fn python(&self, from: &str, spec: &str) -> Vec<String> {
        let dots = spec.chars().take_while(|c| *c == '.').count();
        let rest = &spec[dots..];
        let rel = rest.replace('.', "/");
        let try_base = |base: &str| -> Vec<String> {
            let p = if rel.is_empty() {
                base.to_string()
            } else {
                join(base, &rel)
            };
            let p = p.trim_end_matches('/');
            self.first([format!("{p}.py"), format!("{p}/__init__.py"), format!("{p}.pyi")])
        };
        if dots > 0 {
            let mut dir = dir_of(from).to_string();
            for _ in 1..dots {
                dir = dir_of(&dir).to_string();
            }
            if rel.is_empty() {
                return self.first([join(&dir, "__init__.py")]);
            }
            return try_base(&dir);
        }
        for root in &self.python_roots {
            let r = try_base(root.trim_end_matches('/'));
            if !r.is_empty() {
                return r;
            }
        }
        Vec::new()
    }

    // ---------------------------------------------------------------- TypeScript and JavaScript

    fn js_file(&self, p: &str) -> Vec<String> {
        let p = p.trim_end_matches('/');
        let stem = p
            .strip_suffix(".js")
            .or_else(|| p.strip_suffix(".jsx"))
            .or_else(|| p.strip_suffix(".mjs"))
            .unwrap_or(p);
        let mut c = vec![p.to_string()];
        for ext in [".ts", ".tsx", ".d.ts", ".js", ".jsx", ".mjs", ".cjs"] {
            c.push(format!("{stem}{ext}"));
        }
        for ext in ["ts", "tsx", "js", "jsx"] {
            c.push(format!("{p}/index.{ext}"));
        }
        self.first(c)
    }

    /// The module file of a JavaScript or TypeScript specifier from `from`. Empty for packages outside
    /// the repository.
    pub fn js(&self, from: &str, spec: &str) -> Vec<String> {
        if spec.starts_with('.') {
            return normalise(&join(dir_of(from), spec))
                .map(|p| self.js_file(&p))
                .unwrap_or_default();
        }
        // The nearest tsconfig above `from`.
        let cfg = self
            .ts
            .iter()
            .filter(|c| c.dir.is_empty() || from.starts_with(&format!("{}/", c.dir)))
            .max_by_key(|c| c.dir.len());
        if let Some(c) = cfg {
            for (pat, targets) in &c.paths {
                let hit = match pat.strip_suffix('*') {
                    Some(prefix) => spec.strip_prefix(prefix),
                    None => (spec == pat).then_some(""),
                };
                if let Some(rest) = hit {
                    for t in targets {
                        let r = self.js_file(&t.replace('*', rest));
                        if !r.is_empty() {
                            return r;
                        }
                    }
                }
            }
            if let Some(b) = &c.base {
                let r = self.js_file(&join(b, spec));
                if !r.is_empty() {
                    return r;
                }
            }
        }
        // Workspace packages: `name` or `name/sub/path`; scoped names have one more segment.
        let parts: Vec<&str> = spec.split('/').collect();
        let n = if spec.starts_with('@') { 2 } else { 1 };
        if parts.len() >= n {
            let name = parts[..n].join("/");
            if let Some(p) = self.npm.get(&name) {
                if parts.len() > n {
                    let sub = parts[n..].join("/");
                    for c in [join(&p.dir, &sub), join(&p.dir, &format!("src/{sub}"))] {
                        let r = self.js_file(&c);
                        if !r.is_empty() {
                            return r;
                        }
                    }
                } else {
                    for e in &p.entries {
                        if let Some(c) = normalise(&join(&p.dir, e)) {
                            let r = self.js_file(&c);
                            if !r.is_empty() {
                                return r;
                            }
                        }
                    }
                }
            }
        }
        Vec::new()
    }

    // ---------------------------------------------------------------- Go

    /// The files of the Go package an import path names.
    pub fn go(&self, spec: &str) -> Vec<String> {
        for (dir, module) in &self.go {
            let rest = if spec == module {
                Some("")
            } else {
                spec.strip_prefix(&format!("{module}/"))
            };
            if let Some(rest) = rest {
                let d = if rest.is_empty() {
                    dir.clone()
                } else {
                    join(dir, rest)
                };
                return self
                    .dir_files(&d)
                    .iter()
                    .filter(|f| f.ends_with(".go"))
                    .cloned()
                    .collect();
            }
        }
        Vec::new()
    }

    /// The other files of a Go file's package (same directory).
    pub fn go_package(&self, from: &str) -> Vec<String> {
        self.dir_files(dir_of(from))
            .iter()
            .filter(|f| f.ends_with(".go") && f.as_str() != from)
            .cloned()
            .collect()
    }

    // ---------------------------------------------------------------- Rust

    fn crate_of(&self, path: &str) -> Option<&Crate> {
        self.crates
            .iter()
            .find(|c| c.dir.is_empty() || path.starts_with(&format!("{}/", c.dir)))
    }

    /// The module path of a Rust file inside its crate: `src/a/b.rs` is `[a, b]`.
    pub fn rust_module_of(&self, path: &str) -> Vec<String> {
        let Some(c) = self.crate_of(path) else {
            return Vec::new();
        };
        if c.roots.iter().any(|r| r == path) {
            return Vec::new();
        }
        let src = join(&c.dir, "src");
        let rel = path.strip_prefix(&format!("{src}/")).unwrap_or(path);
        let rel = rel.strip_suffix(".rs").unwrap_or(rel);
        let rel = rel.strip_suffix("/mod").unwrap_or(rel);
        rel.split('/')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    }

    fn rust_module_file(&self, c: &Crate, module: &[String]) -> Option<String> {
        if module.is_empty() {
            return c.roots.iter().find(|r| self.has(r)).cloned();
        }
        let p = join(&join(&c.dir, "src"), &module.join("/"));
        self.first([format!("{p}.rs"), format!("{p}/mod.rs")]).pop()
    }

    /// Resolves a Rust path (`crate::a::B`, `super::x`, `other_crate::y`, `self::z`) from `from` to the
    /// deepest module file it names and the item segments left after it.
    pub fn rust(&self, from: &str, segments: &[&str]) -> Option<(String, Vec<String>)> {
        let here = self.crate_of(from)?;
        let mut module = self.rust_module_of(from);
        let mut krate = here;
        let mut segs = segments;
        match segs.first().copied() {
            Some("crate") => {
                module.clear();
                segs = &segs[1..];
            }
            Some("self") => segs = &segs[1..],
            Some("super") => {
                while segs.first() == Some(&"super") {
                    module.pop();
                    segs = &segs[1..];
                }
            }
            Some(name) => {
                if let Some(c) = self.crates.iter().find(|c| c.name == name) {
                    krate = c;
                    module.clear();
                    segs = &segs[1..];
                } else {
                    // A child of the current module, else of the crate root.
                    let mut child = module.clone();
                    child.push(name.to_string());
                    if self.rust_module_file(krate, &child).is_none() {
                        module.clear();
                    }
                }
            }
            None => return None,
        }
        let mut file = self.rust_module_file(krate, &module)?;
        let mut i = 0;
        while i < segs.len() {
            let mut next = module.clone();
            next.push(segs[i].to_string());
            match self.rust_module_file(krate, &next) {
                Some(f) => {
                    file = f;
                    module = next;
                    i += 1;
                }
                None => break,
            }
        }
        Some((file, segs[i..].iter().map(|s| s.to_string()).collect()))
    }

    /// Whether a name is a workspace crate.
    pub fn is_crate(&self, name: &str) -> bool {
        self.crates.iter().any(|c| c.name == name)
    }

    // ---------------------------------------------------------------- C and C++

    /// The files an `#include` names, from `from`: the including directory, include directories, else a
    /// unique path-suffix match (several matches: all of them, the caller marks them `candidate`).
    pub fn include(&self, from: &str, spec: &str) -> (Vec<String>, bool) {
        if let Some(p) = normalise(&join(dir_of(from), spec))
            && self.has(&p)
        {
            return (vec![p], true);
        }
        let dirs = self.includes.get(from).unwrap_or(&self.all_includes);
        for d in dirs {
            if let Some(p) = normalise(&join(d, spec))
                && self.has(&p)
            {
                return (vec![p], true);
            }
        }
        let suffix = format!("/{spec}");
        let hits: Vec<String> = self
            .files
            .iter()
            .filter(|f| f.as_str() == spec || f.ends_with(&suffix))
            .cloned()
            .collect();
        let unique = hits.len() == 1;
        (hits, unique)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &[&str], manifests: &[(&str, &str)]) -> ModuleIndex {
        let m: BTreeMap<String, Vec<u8>> = manifests
            .iter()
            .map(|(p, c)| (p.to_string(), c.as_bytes().to_vec()))
            .collect();
        ModuleIndex::new(files.iter().copied(), &m)
    }

    #[test]
    fn python_roots_and_relative_imports() {
        let m = index(
            &[
                "src/app/__init__.py",
                "src/app/core/models.py",
                "src/app/web/views.py",
                "tools/x.py",
            ],
            &[("pyproject.toml", "[project]\nname = \"app\"\nversion = \"1.2\"\n")],
        );
        assert_eq!(
            m.python("src/app/web/views.py", "app.core.models"),
            ["src/app/core/models.py"]
        );
        assert_eq!(
            m.python("src/app/web/views.py", "..core.models"),
            ["src/app/core/models.py"]
        );
        assert_eq!(m.python("src/app/web/views.py", ".."), ["src/app/__init__.py"]);
        assert!(m.python("src/app/web/views.py", "os.path").is_empty());
        assert_eq!(m.package_of("src/app/x.py", Family::Python).name, "app");
    }

    #[test]
    fn js_relative_paths_tsconfig_and_workspaces() {
        let m = index(
            &[
                "apps/web/src/a.ts",
                "apps/web/src/models/index.ts",
                "apps/web/src/lib/util.ts",
                "packages/ui/src/index.tsx",
                "packages/ui/src/button.tsx",
            ],
            &[
                (
                    "apps/web/tsconfig.json",
                    "{ // comment\n \"compilerOptions\": { \"baseUrl\": \"src\", \"paths\": { \"@lib/*\": [\"lib/*\"], } } }",
                ),
                (
                    "packages/ui/package.json",
                    "{\"name\": \"@acme/ui\", \"version\": \"0.3.0\", \"main\": \"dist/index.js\"}",
                ),
            ],
        );
        assert_eq!(
            m.js("apps/web/src/a.ts", "./models"),
            ["apps/web/src/models/index.ts"]
        );
        assert_eq!(
            m.js("apps/web/src/a.ts", "@lib/util"),
            ["apps/web/src/lib/util.ts"]
        );
        assert_eq!(
            m.js("apps/web/src/a.ts", "models"),
            ["apps/web/src/models/index.ts"],
            "baseUrl"
        );
        assert_eq!(
            m.js("apps/web/src/a.ts", "@acme/ui"),
            ["packages/ui/src/index.tsx"]
        );
        assert_eq!(
            m.js("apps/web/src/a.ts", "@acme/ui/button"),
            ["packages/ui/src/button.tsx"]
        );
        assert!(m.js("apps/web/src/a.ts", "react").is_empty());
        assert_eq!(
            m.package_of("packages/ui/src/button.tsx", Family::Js).version,
            "0.3.0"
        );
    }

    #[test]
    fn go_modules_and_packages() {
        let m = index(
            &[
                "go/cmd/main.go",
                "go/models/user.go",
                "go/models/user_test.go",
                "go/models/README.md",
            ],
            &[("go/go.mod", "module example.com/shop\n\ngo 1.22\n")],
        );
        assert_eq!(
            m.go("example.com/shop/models"),
            ["go/models/user.go", "go/models/user_test.go"]
        );
        assert!(m.go("fmt").is_empty());
        assert_eq!(m.go_package("go/models/user.go"), ["go/models/user_test.go"]);
    }

    #[test]
    fn rust_module_tree() {
        let m = index(
            &[
                "core/src/lib.rs",
                "core/src/store.rs",
                "core/src/store/disk.rs",
                "core/src/util/mod.rs",
                "app/src/main.rs",
            ],
            &[
                (
                    "core/Cargo.toml",
                    "[package]\nname = \"shop-core\"\nversion = \"0.1.0\"\n",
                ),
                ("app/Cargo.toml", "[package]\nname = \"app\"\n"),
            ],
        );
        assert_eq!(m.rust_module_of("core/src/store/disk.rs"), ["store", "disk"]);
        assert_eq!(
            m.rust("core/src/store/disk.rs", &["crate", "util", "helper"]),
            Some(("core/src/util/mod.rs".into(), vec!["helper".into()]))
        );
        assert_eq!(
            m.rust("core/src/store/disk.rs", &["super", "Store"]),
            Some(("core/src/store.rs".into(), vec!["Store".into()]))
        );
        assert_eq!(
            m.rust("app/src/main.rs", &["shop_core", "store", "disk", "Disk"]),
            Some(("core/src/store/disk.rs".into(), vec!["Disk".into()]))
        );
        assert_eq!(
            m.rust("core/src/lib.rs", &["store", "Store"]),
            Some(("core/src/store.rs".into(), vec!["Store".into()]))
        );
    }

    #[test]
    fn c_includes() {
        let m = index(
            &[
                "src/a.c",
                "src/a.h",
                "include/lib/x.h",
                "third/lib/x.h",
                "only/y.h",
            ],
            &[(
                "compile_commands.json",
                r#"[{"directory": "/b", "file": "/b/src/a.c", "arguments": ["cc", "-Iinclude", "-c", "src/a.c"]}]"#,
            )],
        );
        assert_eq!(m.include("src/a.c", "a.h"), (vec!["src/a.h".into()], true));
        // `-Iinclude` relative to `/b`, mapped onto the repository.
        assert_eq!(
            m.include("src/a.c", "lib/x.h"),
            (vec!["include/lib/x.h".into()], true)
        );
        // Without include directories: every suffix match, not unique.
        assert_eq!(
            m.include("only/y.h", "lib/x.h"),
            (vec!["include/lib/x.h".into()], true),
            "other files use the union of include directories"
        );
        let bare = index(&["a/lib/x.h", "b/lib/x.h", "c.c"], &[]);
        assert_eq!(
            bare.include("c.c", "lib/x.h"),
            (vec!["a/lib/x.h".into(), "b/lib/x.h".into()], false)
        );
        assert_eq!(m.include("src/a.c", "y.h"), (vec!["only/y.h".into()], true));
    }
}
