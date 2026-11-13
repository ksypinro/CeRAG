//! The language registry and language detection (ING-009).
//!
//! Languages come from `languages/<lang>/language.yaml`, embedded at build time. Detection order:
//! repository overrides (`.gitattributes` `linguist-language`), file name, extension, shebang, modeline.
//! `.h` files are C unless their content looks like C++.

use crate::grammars;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use regex::Regex;
use serde::Deserialize;
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/packs.rs"));

/// The embedded files of one language directory.
pub(crate) struct PackFiles {
    pub(crate) dir: &'static str,
    pub(crate) language: &'static str,
    pub(crate) tags: Option<&'static str>,
    pub(crate) imports: Option<&'static str>,
    pub(crate) locals: Option<&'static str>,
}

/// How visibility is read from a definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VisibilityRule {
    /// Not expressed.
    #[default]
    None,
    /// Modifier keywords before the name (`public`, `private`, `protected`, `internal`).
    Modifiers,
    /// Go: exported when the name starts with an upper-case letter.
    GoExported,
    /// Python: private when the name starts with `_` (dunder names are public).
    PythonUnderscore,
    /// Rust: `pub` before the name; `pub(crate)` and similar are internal.
    RustPub,
}

/// A line pattern for languages without a grammar (ING-024).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternDef {
    /// Symbol kind.
    pub kind: String,
    /// Regex with a `name` group, applied per line.
    pub regex: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct LanguageDef {
    name: String,
    tier: u8,
    #[serde(default)]
    grammar: Option<String>,
    #[serde(default)]
    queries_from: Option<String>,
    extensions: Vec<String>,
    #[serde(default)]
    filenames: Vec<String>,
    #[serde(default)]
    shebangs: Vec<String>,
    #[serde(default)]
    modelines: Vec<String>,
    #[serde(default)]
    identifier_kinds: Vec<String>,
    #[serde(default)]
    string_kinds: Vec<String>,
    #[serde(default)]
    body_kinds: Vec<String>,
    separator: String,
    #[serde(default)]
    visibility: VisibilityRule,
    #[serde(default)]
    docstrings: bool,
    #[serde(default)]
    patterns: Vec<PatternDef>,
    #[serde(default)]
    imports: Vec<String>,
}

/// One language.
#[derive(Debug, Clone)]
pub struct Language {
    /// Name, for example `python`.
    pub name: String,
    /// Tier: 1 or 2 here; everything else is tier 3 (ING-009).
    pub tier: u8,
    /// Grammar name, if parsed with tree-sitter.
    pub grammar: Option<String>,
    /// Grammar crate and version, if any.
    pub grammar_version: Option<&'static str>,
    /// Extensions without the dot, lower-case.
    pub extensions: Vec<String>,
    /// Exact file names.
    pub filenames: Vec<String>,
    /// Interpreter names accepted in a shebang.
    pub shebangs: Vec<String>,
    /// Names accepted in vim and emacs modelines.
    pub modelines: Vec<String>,
    /// Node kinds that are identifiers.
    pub identifier_kinds: Vec<String>,
    /// Node kinds that are string literals.
    pub string_kinds: Vec<String>,
    /// Node kinds that are bodies, for cutting signatures when there is no `body` field.
    pub body_kinds: Vec<String>,
    /// Qualified-name separator.
    pub separator: String,
    /// Visibility rule.
    pub visibility: VisibilityRule,
    /// Python-style docstrings.
    pub docstrings: bool,
    /// Line patterns (pattern languages).
    pub patterns: Vec<PatternDef>,
    /// Import patterns (pattern languages).
    pub import_patterns: Vec<String>,
    /// `tags.scm`.
    pub tags: Option<&'static str>,
    /// `imports.scm`.
    pub imports: Option<&'static str>,
    /// `locals.scm`.
    pub locals: Option<&'static str>,
    /// `facts/<name>/<hash>`: changes when the grammar version, the pack or the fact schema changes.
    pub extractor: String,
}

/// Registry errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryError(pub String);

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "language registry: {}", self.0)
    }
}

impl std::error::Error for RegistryError {}

/// All languages.
#[derive(Debug)]
pub struct Registry {
    languages: Vec<Language>,
    hash: String,
}

fn hash_parts(domain: &str, parts: &[&str]) -> String {
    let mut h = blake3::Hasher::new_derive_key(domain);
    for p in parts {
        h.update(&(p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    h.finalize().to_hex()[..16].to_string()
}

impl Registry {
    /// The built-in registry, from the embedded `languages/` directory.
    pub fn builtin() -> &'static Registry {
        static R: OnceLock<Registry> = OnceLock::new();
        R.get_or_init(|| Registry::load().expect("built-in language packs load"))
    }

    fn load() -> Result<Registry, RegistryError> {
        let mut defs = Vec::new();
        for p in PACKS {
            let d: LanguageDef = serde_norway::from_str(p.language)
                .map_err(|e| RegistryError(format!("{}/language.yaml: {e}", p.dir)))?;
            if d.name != p.dir {
                return Err(RegistryError(format!(
                    "{}: name `{}` differs from its directory",
                    p.dir, d.name
                )));
            }
            defs.push((d, p));
        }
        let mut languages = Vec::new();
        for (d, p) in &defs {
            let source = match &d.queries_from {
                Some(other) => defs
                    .iter()
                    .find(|(o, _)| &o.name == other)
                    .map(|(_, op)| *op)
                    .ok_or_else(|| RegistryError(format!("{}: queries_from `{other}` is unknown", d.name)))?,
                None => *p,
            };
            let grammar_version = match &d.grammar {
                Some(g) => Some(
                    grammars::grammar(g)
                        .ok_or_else(|| RegistryError(format!("{}: grammar `{g}` is not linked", d.name)))?
                        .version,
                ),
                None => None,
            };
            if d.grammar.is_some() && source.tags.is_none() {
                return Err(RegistryError(format!(
                    "{}: a grammar language needs tags.scm",
                    d.name
                )));
            }
            if d.grammar.is_none() && d.patterns.is_empty() {
                return Err(RegistryError(format!(
                    "{}: a language needs a grammar or patterns",
                    d.name
                )));
            }
            if !(1..=2).contains(&d.tier) {
                return Err(RegistryError(format!("{}: tier must be 1 or 2", d.name)));
            }
            let extractor = format!(
                "facts/{}/{}",
                d.name,
                hash_parts(
                    "cerag facts extractor v1",
                    &[
                        &cerag_facts::FACTS_VERSION.to_string(),
                        grammar_version.unwrap_or("patterns"),
                        p.language,
                        source.tags.unwrap_or(""),
                        source.imports.unwrap_or(""),
                        source.locals.unwrap_or(""),
                    ]
                )
            );
            let d = d.clone();
            languages.push(Language {
                name: d.name,
                tier: d.tier,
                grammar: d.grammar,
                grammar_version,
                extensions: d.extensions.iter().map(|e| e.to_ascii_lowercase()).collect(),
                filenames: d.filenames,
                shebangs: d.shebangs,
                modelines: d.modelines,
                identifier_kinds: d.identifier_kinds,
                string_kinds: d.string_kinds,
                body_kinds: d.body_kinds,
                separator: d.separator,
                visibility: d.visibility,
                docstrings: d.docstrings,
                patterns: d.patterns,
                import_patterns: d.imports,
                tags: source.tags,
                imports: source.imports,
                locals: source.locals,
                extractor,
            });
        }
        let ids: Vec<&str> = languages.iter().map(|l| l.extractor.as_str()).collect();
        let hash = hash_parts("cerag facts registry v1", &ids);
        Ok(Registry { languages, hash })
    }

    /// Every language.
    pub fn languages(&self) -> &[Language] {
        &self.languages
    }

    /// A language by name.
    pub fn get(&self, name: &str) -> Option<&Language> {
        self.languages.iter().find(|l| l.name == name)
    }

    /// Hash of every language's extractor ID; part of each generation's extractor set.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// Detects the language of a file. `head` is the start of its content, when known; it is needed
    /// only for files without a known name or extension, and for `.h` files.
    pub fn detect(&self, path: &str, head: Option<&[u8]>, overrides: &Overrides) -> Option<&Language> {
        if let Some(name) = overrides.language_for(path) {
            return self.get(name);
        }
        let file = path.rsplit('/').next().unwrap_or(path);
        if let Some(l) = self
            .languages
            .iter()
            .find(|l| l.filenames.iter().any(|f| f == file))
        {
            return Some(l);
        }
        if let Some((_, ext)) = file.rsplit_once('.') {
            let ext = ext.to_ascii_lowercase();
            if ext == "h" {
                let cpp = head.is_some_and(looks_like_cpp);
                return self.get(if cpp { "cpp" } else { "c" });
            }
            if let Some(l) = self.languages.iter().find(|l| l.extensions.contains(&ext)) {
                return Some(l);
            }
        }
        let head = head?;
        let text = String::from_utf8_lossy(&head[..head.len().min(4096)]);
        if let Some(interp) = shebang(&text)
            && let Some(l) = self
                .languages
                .iter()
                .find(|l| l.shebangs.iter().any(|s| interpreter_matches(&interp, s)))
        {
            return Some(l);
        }
        let ml = modeline(&text)?;
        self.languages
            .iter()
            .find(|l| l.modelines.iter().any(|m| m.eq_ignore_ascii_case(&ml)))
    }

    /// Whether detecting `path` needs its content (no known name or extension, or `.h`).
    pub fn needs_content(&self, path: &str, overrides: &Overrides) -> bool {
        if overrides.language_for(path).is_some() {
            return false;
        }
        let file = path.rsplit('/').next().unwrap_or(path);
        if self
            .languages
            .iter()
            .any(|l| l.filenames.iter().any(|f| f == file))
        {
            return false;
        }
        match file.rsplit_once('.') {
            Some((_, ext)) if ext.eq_ignore_ascii_case("h") => true,
            Some((_, ext)) => !self
                .languages
                .iter()
                .any(|l| l.extensions.contains(&ext.to_ascii_lowercase())),
            None => true,
        }
    }
}

fn looks_like_cpp(head: &[u8]) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?m)^\s*(?:class\s+\w+\s*[:{]|namespace\b|template\s*<|public:|private:|protected:|using\s+namespace\b)|\bstd::|#include\s*<(?:iostream|string|vector|memory|map|cstdint|cstdio)>")
            .expect("valid")
    });
    re.is_match(&String::from_utf8_lossy(&head[..head.len().min(16384)]))
}

/// The interpreter named by a shebang line: `#!/usr/bin/env -S python3 -u` gives `python3`.
fn shebang(text: &str) -> Option<String> {
    let line = text.lines().next()?.strip_prefix("#!")?.trim();
    let mut parts = line.split_whitespace();
    let first = parts.next()?;
    let prog = first.rsplit('/').next()?;
    let prog = if prog == "env" {
        parts.find(|p| !p.starts_with('-'))?
    } else {
        prog
    };
    Some(prog.to_string())
}

/// `python3.11` matches `python3` and `python`.
fn interpreter_matches(interp: &str, name: &str) -> bool {
    interp == name
        || interp
            .strip_prefix(name)
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// A language named by a vim or emacs modeline in the first or last five lines.
fn modeline(text: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)(?:vim?:.*?\b(?:ft|filetype|syntax)=([\w+#-]+)|-\*-.*?\bmode:\s*([\w+#-]+).*?-\*-|-\*-\s*([\w+#-]+)\s*-\*-)").expect("valid")
    });
    let lines: Vec<&str> = text.lines().collect();
    let n = lines.len();
    for l in lines.iter().take(5).chain(lines.iter().skip(n.saturating_sub(5))) {
        if let Some(c) = re.captures(l) {
            return [1, 2, 3]
                .into_iter()
                .find_map(|i| c.get(i))
                .map(|m| m.as_str().to_string());
        }
    }
    None
}

/// Language overrides from `.gitattributes` `linguist-language=<Name>`.
#[derive(Debug, Default)]
pub struct Overrides {
    set: Option<GlobSet>,
    langs: Vec<String>,
}

fn linguist_name(name: &str) -> String {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "c++" => "cpp".into(),
        "c#" => "csharp".into(),
        "shell" | "sh" => "bash".into(),
        "protocol buffer" | "protocol-buffer" | "proto" => "protobuf".into(),
        "js" => "javascript".into(),
        "ts" => "typescript".into(),
        _ => n,
    }
}

impl Overrides {
    /// Reads `(directory prefix, text)` pairs of `.gitattributes` files. Deeper files and later lines win.
    pub fn from_gitattributes(files: &[(String, String)]) -> Overrides {
        let mut files = files.to_vec();
        files.sort_by_key(|(dir, _)| (dir.matches('/').count(), dir.clone()));
        let mut b = GlobSetBuilder::new();
        let mut langs = Vec::new();
        for (dir, text) in &files {
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                let Some(pattern) = parts.next() else { continue };
                if pattern.starts_with('#') {
                    continue;
                }
                let Some(lang) = parts.find_map(|a| a.strip_prefix("linguist-language=")) else {
                    continue;
                };
                let anchored = pattern.trim_end_matches('/').contains('/');
                let p = pattern.trim_start_matches('/');
                let glob = if anchored {
                    format!("{dir}{p}")
                } else {
                    format!("{dir}**/{p}")
                };
                if let Ok(g) = GlobBuilder::new(&glob).literal_separator(true).build() {
                    b.add(g);
                    langs.push(linguist_name(lang));
                }
            }
        }
        Overrides {
            set: b.build().ok(),
            langs,
        }
    }

    /// The overriding language for a path: the last matching line wins.
    pub fn language_for(&self, path: &str) -> Option<&str> {
        let set = self.set.as_ref()?;
        set.matches(path)
            .into_iter()
            .max()
            .map(|i| self.langs[i].as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_loads_and_detects() {
        let r = Registry::builtin();
        assert!(r.languages().len() >= 20);
        let none = Overrides::default();
        let d = |p: &str, head: Option<&str>| {
            r.detect(p, head.map(str::as_bytes), &none)
                .map(|l| l.name.as_str())
        };
        assert_eq!(d("src/a.py", None), Some("python"));
        assert_eq!(d("web/App.TSX", None), Some("tsx"));
        assert_eq!(d("Rakefile", None), Some("ruby"));
        assert_eq!(
            d("bin/tool", Some("#!/usr/bin/env -S python3.11 -u\nprint(1)\n")),
            Some("python")
        );
        assert_eq!(d("bin/run", Some("#!/bin/bash\necho\n")), Some("bash"));
        assert_eq!(
            d("x/script", Some("// vim: set ft=javascript :\n")),
            Some("javascript")
        );
        assert_eq!(d("x/conf", Some("# -*- mode: ruby -*-\n")), Some("ruby"));
        assert_eq!(d("inc/a.h", Some("int f(void);\n")), Some("c"));
        assert_eq!(d("inc/a.h", Some("namespace x { class A {}; }\n")), Some("cpp"));
        assert_eq!(d("README", Some("hello\n")), None);
        assert!(
            r.needs_content("inc/a.h", &none)
                && r.needs_content("bin/tool", &none)
                && !r.needs_content("a.rs", &none)
        );
        let o = Overrides::from_gitattributes(&[(
            String::new(),
            "*.inc linguist-language=C++\nlegacy/*.js linguist-language=TypeScript\n".into(),
        )]);
        assert_eq!(
            r.detect("x/a.inc", None, &o).map(|l| l.name.as_str()),
            Some("cpp")
        );
        assert_eq!(
            r.detect("legacy/a.js", None, &o).map(|l| l.name.as_str()),
            Some("typescript")
        );
        let ids: std::collections::BTreeSet<&str> =
            r.languages().iter().map(|l| l.extractor.as_str()).collect();
        assert_eq!(ids.len(), r.languages().len(), "extractor IDs are per language");
    }
}
