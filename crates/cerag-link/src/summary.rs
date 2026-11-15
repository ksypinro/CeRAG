//! Per-file summaries: what other files can see of a file, and its interface hash (INC-011).
//!
//! A summary is derived from a file's facts alone (plus its package identity), so it is cached in the
//! segment store under the facts key and reused across generations.

use crate::model::{Evidence, file_key, is_type, suffix};
use cerag_facts::{FactSegment, Range, Role, SymbolKind, Visibility};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The package a file belongs to, when a manifest names it (GRA-004).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PackageId {
    /// `npm`, `cargo`, `gomod`, `pypi`, or empty.
    pub manager: String,
    /// Package name.
    pub name: String,
    /// Version, or `.`.
    pub version: String,
    /// The package root directory, with a trailing `/` (empty for the repository root).
    pub root: String,
}

/// One symbol as other files see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymSummary {
    /// Stable key (GRA-004).
    pub key: String,
    /// Kind.
    pub kind: SymbolKind,
    /// Name.
    pub name: String,
    /// Qualified name.
    pub qualified: String,
    /// Index of the parent symbol in this summary.
    pub parent: Option<u32>,
    /// Visible at module level: no parent, or a namespace, package or module parent.
    pub top: bool,
    /// Where the name is.
    pub at: Evidence,
    /// Hash of kind, qualified name, normalised signature, visibility and declared supertypes.
    pub interface: u64,
    /// Hash of what the body uses (names and roles of occurrences inside it).
    pub body: u64,
    /// Declared supertypes: (name, qualifier), from `impl` occurrences in the definition's header.
    pub supers: Vec<(String, String)>,
}

/// One import statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    /// Statement kind from the grammar.
    pub kind: String,
    /// Module specifier.
    pub specifier: String,
    /// Imported names (facts names plus every import-role identifier in the statement that is not part
    /// of the specifier).
    pub names: Vec<String>,
    /// Alias of the module or of the last name.
    pub alias: Option<String>,
    /// `*` import.
    pub wildcard: bool,
    /// Re-export.
    pub reexport: bool,
    /// Where it is.
    pub at: Evidence,
}

/// What other files can see of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSummary {
    /// Path.
    pub path: String,
    /// Language.
    pub language: String,
    /// The package or namespace declared in the file (Java, Kotlin, Go, C# namespaces), if any.
    pub package: Option<String>,
    /// The manifest package the file belongs to, `<manager> <name>`, or empty (GRA-004).
    pub project: String,
    /// Symbols.
    pub syms: Vec<SymSummary>,
    /// Imports.
    pub imports: Vec<ImportSummary>,
    /// Hash over every symbol's interface and the imports: equal for a body-only edit.
    pub interface: u64,
    /// Test discovery (BP-16).
    pub tests: crate::tests::TestInfo,
}

/// 64-bit hash of `parts`.
pub fn hash64(parts: &[&[u8]]) -> u64 {
    let mut h = blake3::Hasher::new_derive_key("cerag-link hash v1");
    for p in parts {
        h.update(&(p.len() as u64).to_le_bytes());
        h.update(p);
    }
    let b = h.finalize();
    u64::from_le_bytes(b.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// The signature without whitespace differences or a trailing body opener.
fn normalise(sig: &str) -> String {
    sig.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn vis(v: Option<Visibility>) -> &'static str {
    match v {
        Some(Visibility::Public) => "public",
        Some(Visibility::Protected) => "protected",
        Some(Visibility::Internal) => "internal",
        Some(Visibility::Private) => "private",
        None => "",
    }
}

/// The key of a symbol (GRA-004).
pub fn symbol_key(path: &str, pkg: &PackageId, kind: SymbolKind, qualified: &str) -> String {
    if pkg.manager.is_empty() {
        format!("local {path} {qualified}")
    } else {
        let inner = path.strip_prefix(&pkg.root).unwrap_or(path);
        format!(
            "cerag {} {} {} {inner}/{qualified}{}",
            pkg.manager,
            pkg.name,
            pkg.version,
            suffix(kind)
        )
    }
}

/// Builds the summary of one file.
pub fn summarise(path: &str, facts: &FactSegment, pkg: &PackageId) -> FileSummary {
    let ev = |r: Range| Evidence {
        range: r,
        line: facts.line_of(r.start),
    };
    // Declared supertypes: `impl` occurrences whose innermost enclosing symbol is a type, before its body
    // children start (the header).
    let mut supers: HashMap<u32, Vec<(String, String)>> = HashMap::new();
    let mut body_uses: HashMap<u32, Vec<&str>> = HashMap::new();
    for o in &facts.occurrences {
        if let Some(e) = o.enclosing {
            if o.role == Some(Role::Impl) && facts.outline.get(e as usize).is_some_and(|s| is_type(s.kind)) {
                supers
                    .entry(e)
                    .or_default()
                    .push((o.name.clone(), o.qualifier.clone().unwrap_or_default()));
            }
            if o.role != Some(Role::Def) {
                body_uses.entry(e).or_default().push(&o.name);
            }
        }
    }
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut syms = Vec::with_capacity(facts.outline.len());
    for s in &facts.outline {
        let base = symbol_key(path, pkg, s.kind, &s.qualified_name);
        let n = seen.entry(base.clone()).or_insert(0);
        *n += 1;
        let key = if *n == 1 { base } else { format!("{base}~{n}") };
        let sup = supers.remove(&s.id).unwrap_or_default();
        let sup_text: Vec<String> = sup.iter().map(|(n, q)| format!("{q}.{n}")).collect();
        let interface = hash64(&[
            s.kind.name().as_bytes(),
            s.qualified_name.as_bytes(),
            normalise(&s.signature).as_bytes(),
            vis(s.visibility).as_bytes(),
            sup_text.join(",").as_bytes(),
        ]);
        let uses = body_uses.get(&s.id).map(|v| v.join(" ")).unwrap_or_default();
        let body = hash64(&[uses.as_bytes(), &s.body_range.len().to_le_bytes()]);
        let top = match s.parent {
            None => true,
            Some(p) => facts.outline.get(p as usize).is_some_and(|p| {
                matches!(
                    p.kind,
                    SymbolKind::Namespace | SymbolKind::Package | SymbolKind::Module
                )
            }),
        };
        syms.push(SymSummary {
            key,
            kind: s.kind,
            name: s.name.clone(),
            qualified: s.qualified_name.clone(),
            parent: s.parent,
            top,
            at: ev(s.name_range),
            interface,
            body,
            supers: sup,
        });
    }
    let mut imports = Vec::with_capacity(facts.imports.len());
    for i in &facts.imports {
        let spec_parts: Vec<&str> = i
            .specifier
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .filter(|p| !p.is_empty())
            .collect();
        let mut names = i.names.clone();
        for o in &facts.occurrences {
            if i.range.contains(&o.range)
                && o.role == Some(Role::Import)
                && !spec_parts.contains(&o.name.as_str())
                && Some(&o.name) != i.alias.as_ref()
                && !names.contains(&o.name)
            {
                names.push(o.name.clone());
            }
        }
        imports.push(ImportSummary {
            kind: i.kind.clone(),
            specifier: i.specifier.clone(),
            names,
            alias: i.alias.clone(),
            wildcard: i.wildcard,
            reexport: i.reexport,
            at: ev(i.range),
        });
    }
    let package = facts
        .outline
        .iter()
        .find(|s| matches!(s.kind, SymbolKind::Package) && s.parent.is_none())
        .map(|s| s.qualified_name.clone());
    let mut parts: Vec<Vec<u8>> = syms
        .iter()
        .map(|s| [s.key.as_bytes(), &s.interface.to_le_bytes()].concat())
        .collect();
    parts.extend(imports.iter().map(|i| {
        format!(
            "{}|{}|{}|{:?}|{}|{}",
            i.kind,
            i.specifier,
            i.names.join(","),
            i.alias,
            i.wildcard,
            i.reexport
        )
        .into_bytes()
    }));
    parts.push(package.clone().unwrap_or_default().into_bytes());
    let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    FileSummary {
        path: path.to_string(),
        language: facts.language.clone(),
        package,
        project: if pkg.manager.is_empty() {
            String::new()
        } else {
            format!("{} {}", pkg.manager, pkg.name)
        },
        interface: hash64(&refs),
        syms,
        imports,
        tests: crate::tests::detect(path, facts, false),
    }
}

impl FileSummary {
    /// The file's node key.
    pub fn key(&self) -> String {
        file_key(&self.path)
    }
}
