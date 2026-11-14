//! Resolution of one file's references (GRA-020, GRA-030 to GRA-032, GRA-034).
//!
//! Order for a bare name (BP-14 design): local scope, then imported names, then the enclosing type's
//! members (languages with an implicit receiver), then the file's own module-level names, then the same
//! package or namespace (or included headers), then wildcard imports, then every module-level symbol of
//! that name in the language family. A unique answer before the last step is `resolved`; several
//! answers, or any answer from the last step, are `candidate`.
//!
//! A member (`q.name`) is resolved through its qualifier: `self` and `this` go to the enclosing type,
//! `super` and `base` to its supertypes, a module or package to its module-level names, and a type to
//! its members (static access). Calls through `self` also get the overriding methods of subtypes as
//! `candidate` edges (dynamic dispatch). A receiver whose type is unknown gives every member of that name
//! as `candidate`, up to [`MAX_CANDIDATES`].

use crate::model::{EdgeKind, Evidence, Rule, Tier, file_key, is_callable, is_interface, is_type};
use crate::modules::Family;
use crate::symtab::{Ctx, SymRef};
use cerag_facts::{FactSegment, Range, Role, SymbolKind};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};

/// More candidates than this for one reference is recorded as unresolved instead.
pub const MAX_CANDIDATES: usize = 20;

/// The tighter cap for name-only fallbacks: a member of a receiver of unknown type, or a name matched
/// anywhere in the language family. Wider sets carry too little signal to be worth an edge each (on the
/// 1.1-million-line cargo-registry corpus, a cap of 20 made candidate edges 85% of the graph).
pub const MAX_NAME_CANDIDATES: usize = 8;

/// An edge between symbol keys, as one file's resolution produces it. Keys are indices into
/// [`FileLinks::keys`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawEdge {
    /// Source key.
    pub src: u32,
    /// Destination key.
    pub dst: u32,
    /// Type.
    pub kind: EdgeKind,
    /// Tier.
    pub tier: Tier,
    /// The rule that produced it (GRA-082).
    pub rule: Rule,
    /// Where, in the source file.
    pub at: Evidence,
}

/// A call site that could not be resolved (GRA-031).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawUnresolved {
    /// The calling symbol's key, or the file's (an index into [`FileLinks::keys`]).
    pub src: u32,
    /// The called name.
    pub name: String,
    /// Its qualifier.
    pub qualifier: String,
    /// Why: `not found`, `unknown receiver`, `too many candidates`, `no member`.
    pub reason: String,
    /// Where.
    pub at: Evidence,
}

/// Counts for one file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveStats {
    /// References and calls considered.
    pub refs: u32,
    /// Resolved to one target.
    pub resolved: u32,
    /// Resolved to a candidate set.
    pub candidate: u32,
    /// Bound to a local variable or parameter (def-use).
    pub local: u32,
    /// To code outside the repository (an external module).
    pub external: u32,
    /// Not resolved.
    pub unresolved: u32,
}

/// One file's resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLinks {
    /// The symbol keys edges refer to, each once.
    pub keys: Vec<String>,
    #[serde(skip)]
    key_index: HashMap<String, u32>,
    /// Edges.
    pub edges: Vec<RawEdge>,
    /// Unresolved call sites.
    pub unresolved: Vec<RawUnresolved>,
    /// Definition-use pairs for locals and parameters (GRA-034): (definition, use).
    pub flows: Vec<(Evidence, Evidence)>,
    /// Imports of modules outside the repository: (specifier, where).
    pub externals: Vec<(String, Evidence)>,
    /// Counts.
    pub stats: ResolveStats,
}

impl FileLinks {
    fn key(&mut self, k: &str) -> u32 {
        if let Some(&i) = self.key_index.get(k) {
            return i;
        }
        let i = self.keys.len() as u32;
        self.keys.push(k.to_string());
        self.key_index.insert(k.to_string(), i);
        i
    }

    fn edge(&mut self, src: &str, dst: &str, kind: EdgeKind, tier: Tier, rule: Rule, at: Evidence) {
        let (src, dst) = (self.key(src), self.key(dst));
        self.edges.push(RawEdge {
            src,
            dst,
            kind,
            tier,
            rule,
            at,
        });
    }
}

/// What an imported or qualifying name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Symbols, and whether they are certain (`resolved`) or a candidate set.
    Syms(Vec<SymRef>, Tier),
    /// A module: its files.
    Module(Vec<String>, Tier),
    /// A module outside the repository.
    External,
    /// A value of unknown type (a local, a parameter, a field).
    Value,
    /// A name matched in too many places to be worth candidate edges.
    TooMany,
    /// A call through `self`: the statically found methods (`resolved`) and the overriding methods of
    /// subtypes that dynamic dispatch may reach (`candidate`, GRA-031).
    Dispatch(Vec<SymRef>, Vec<SymRef>),
}

/// A file's import scope.
#[derive(Debug, Default)]
pub struct Scope {
    names: HashMap<String, Target>,
    /// Files whose module-level names are visible unqualified, with the tier of that visibility.
    wildcard: Vec<(String, Tier)>,
    /// Imports edges to emit: (file or symbol key, tier, evidence).
    imports: Vec<(String, Tier, Evidence)>,
    /// Imports that resolve outside the repository.
    externals: Vec<(String, Evidence)>,
}

/// Resolution of one file.
pub struct Resolver<'a, 't> {
    ctx: &'a Ctx<'t>,
    fi: u32,
    path: &'a str,
    fam: Family,
    facts: &'a FactSegment,
    scope: Scope,
    /// The rule behind the last answer of `name` or `member`, for the edges it becomes.
    rule: Cell<Rule>,
}

fn split(q: &str, fam: Family) -> Vec<&str> {
    let mut parts = vec![q];
    for sep in fam.separators() {
        parts = parts.iter().flat_map(|p| p.split(sep)).collect();
    }
    parts.into_iter().filter(|p| !p.is_empty()).collect()
}

fn last_segment(spec: &str) -> &str {
    spec.rsplit(['/', '.', ':'])
        .find(|s| !s.is_empty())
        .unwrap_or(spec)
}

impl<'a, 't> Resolver<'a, 't> {
    /// A resolver for file `fi`, whose full facts are `facts`. Builds the import scope.
    pub fn new(ctx: &'a Ctx<'t>, fi: u32, facts: &'a FactSegment) -> Self {
        let f = &ctx.t.files[fi as usize];
        let mut r = Resolver {
            ctx,
            fi,
            path: &f.path,
            fam: ctx.t.family[fi as usize],
            facts,
            scope: Scope::default(),
            rule: Cell::new(Rule::GlobalName),
        };
        r.build_scope();
        r
    }

    fn summary(&self) -> &'t crate::summary::FileSummary {
        &self.ctx.t.files[self.fi as usize]
    }

    fn me(&self, sym: u32) -> SymRef {
        SymRef { file: self.fi, sym }
    }

    fn tier_of(n: usize, base: Tier) -> Tier {
        if n > 1 { Tier::Candidate.min(base) } else { base }
    }

    /// Module-level names of `files` named `name`, following re-exports one level (JavaScript).
    fn top_in(&self, files: &[String], name: &str) -> Vec<SymRef> {
        let mut out: Vec<SymRef> = files.iter().flat_map(|f| self.ctx.top(f, name)).collect();
        if out.is_empty() && self.fam == Family::Js {
            for f in files {
                for (spec, names, wildcard, reexport) in self.ctx.file_imports(f) {
                    if reexport && (wildcard || names.iter().any(|n| n == name)) {
                        let targets = self.ctx.js(f, &spec);
                        out.extend(targets.iter().flat_map(|t| self.ctx.top(t, name)));
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn module_target(files: Vec<String>, tier: Tier) -> Target {
        if files.is_empty() {
            Target::External
        } else {
            Target::Module(files, tier)
        }
    }

    fn bind(&mut self, name: &str, t: Target) {
        self.scope.names.entry(name.to_string()).or_insert(t);
    }

    fn build_scope(&mut self) {
        let f = self.summary();
        let path = self.path.to_string();
        for imp in &f.imports {
            let at = imp.at;
            let spec = imp.specifier.as_str();
            match self.fam {
                Family::Python => {
                    let names = &imp.names;
                    if imp.kind.starts_with("import_from") {
                        let files = self.ctx.python(&path, spec);
                        if imp.wildcard {
                            for m in &files {
                                self.scope.wildcard.push((m.clone(), Tier::Resolved));
                            }
                        }
                        self.import_edges(&files, Tier::Resolved, at);
                        for (i, n) in names.iter().enumerate() {
                            let mut syms = self.top_in(&files, n);
                            let target = if !syms.is_empty() {
                                syms.truncate(MAX_CANDIDATES);
                                let tier = Self::tier_of(syms.len(), Tier::Resolved);
                                Target::Syms(syms, tier)
                            } else {
                                let sub = if spec.ends_with('.') {
                                    format!("{spec}{n}")
                                } else {
                                    format!("{spec}.{n}")
                                };
                                let m = self.ctx.python(&path, &sub);
                                if m.is_empty() && !files.is_empty() {
                                    Target::Value
                                } else {
                                    Self::module_target(m, Tier::Resolved)
                                }
                            };
                            match &target {
                                Target::Syms(s, t) => {
                                    for x in s {
                                        self.scope.imports.push((self.ctx.t.sym(*x).key.clone(), *t, at));
                                    }
                                }
                                // `from . import util`: a submodule is a file-to-file import.
                                Target::Module(m, t) => self.import_edges(m, *t, at),
                                _ => {}
                            }
                            let alias = (i + 1 == names.len()).then_some(imp.alias.as_deref()).flatten();
                            self.bind(alias.unwrap_or(n), target);
                        }
                    } else {
                        let files = self.ctx.python(&path, spec);
                        self.import_edges(&files, Tier::Resolved, at);
                        let t = Self::module_target(files, Tier::Resolved);
                        match &imp.alias {
                            Some(a) => self.bind(a, t.clone()),
                            None => {
                                // `import a.b` binds `a`; the dotted path resolves through the qualifier.
                                let first = spec.split('.').next().unwrap_or(spec);
                                let ft = Self::module_target(self.ctx.python(&path, first), Tier::Resolved);
                                self.bind(first, ft);
                            }
                        }
                        self.bind(spec, t);
                    }
                }
                Family::Js => {
                    let files = self.ctx.js(&path, spec);
                    self.import_edges(&files, Tier::Resolved, at);
                    if imp.reexport {
                        continue;
                    }
                    if files.is_empty() {
                        for n in imp.names.iter().chain(imp.alias.iter()) {
                            self.bind(n, Target::External);
                        }
                        continue;
                    }
                    if let Some(a) = &imp.alias {
                        self.bind(a, Target::Module(files.clone(), Tier::Resolved));
                    }
                    for n in &imp.names {
                        let syms = self.top_in(&files, n);
                        let t = if syms.is_empty() {
                            // A default import, or a name the module does not declare at top level.
                            Target::Module(files.clone(), Tier::Candidate)
                        } else {
                            Target::Syms(syms.clone(), Self::tier_of(syms.len(), Tier::Resolved))
                        };
                        if let Target::Syms(s, tier) = &t {
                            for x in s {
                                self.scope
                                    .imports
                                    .push((self.ctx.t.sym(*x).key.clone(), *tier, at));
                            }
                        }
                        self.bind(n, t);
                    }
                }
                Family::Go => {
                    let files = self.ctx.go(spec);
                    self.import_edges(&files, Tier::Resolved, at);
                    let name = imp
                        .alias
                        .clone()
                        .unwrap_or_else(|| last_segment(spec).to_string());
                    if name == "." {
                        for m in &files {
                            self.scope.wildcard.push((m.clone(), Tier::Resolved));
                        }
                    } else {
                        self.bind(&name, Self::module_target(files, Tier::Resolved));
                    }
                }
                Family::Rust => {
                    let segs: Vec<&str> = spec
                        .trim_end_matches("::*")
                        .split("::")
                        .filter(|s| !s.is_empty() && *s != "{")
                        .collect();
                    if imp.wildcard {
                        if let Some((file, rest)) = self.ctx.rust(&path, &segs)
                            && rest.is_empty()
                        {
                            self.import_edges(std::slice::from_ref(&file), Tier::Resolved, at);
                            self.scope.wildcard.push((file, Tier::Resolved));
                        }
                        continue;
                    }
                    let mut items: Vec<(Vec<&str>, String)> = Vec::new();
                    if imp.names.is_empty() {
                        if let Some(last) = segs.last() {
                            items.push((
                                segs.clone(),
                                imp.alias.clone().unwrap_or_else(|| last.to_string()),
                            ));
                        }
                    } else {
                        for (i, n) in imp.names.iter().enumerate() {
                            let mut p = segs.clone();
                            p.push(n);
                            let alias = (i + 1 == imp.names.len()).then(|| imp.alias.clone()).flatten();
                            items.push((p, alias.unwrap_or_else(|| n.clone())));
                        }
                    }
                    for (p, bind_as) in items {
                        let t = self.rust_path(&p);
                        match &t {
                            Target::Module(files, tier) => self.import_edges(files, *tier, at),
                            Target::Syms(s, tier) => {
                                for x in s {
                                    self.scope
                                        .imports
                                        .push((self.ctx.t.sym(*x).key.clone(), *tier, at));
                                }
                            }
                            _ => {}
                        }
                        self.bind(&bind_as, t);
                    }
                }
                Family::Jvm => {
                    if imp.wildcard {
                        let files = self.ctx.pkg(self.fam, spec);
                        if files.is_empty() {
                            // `import a.b.C.*`: members of a type.
                            continue;
                        }
                        self.import_edges(&files, Tier::Resolved, at);
                        for m in files {
                            self.scope.wildcard.push((m, Tier::Resolved));
                        }
                        continue;
                    }
                    let mut syms = self.ctx.fq(self.fam, spec);
                    if syms.is_empty()
                        && let Some((ty, member)) = spec.rsplit_once('.')
                    {
                        // A static import: `a.b.C.member`.
                        for t in self.ctx.fq(self.fam, ty) {
                            syms.extend(self.ctx.members(t, member));
                        }
                    }
                    let name = imp
                        .alias
                        .clone()
                        .unwrap_or_else(|| last_segment(spec).to_string());
                    if syms.is_empty() {
                        self.bind(&name, Target::External);
                    } else {
                        let tier = Self::tier_of(syms.len(), Tier::Resolved);
                        for x in &syms {
                            self.scope
                                .imports
                                .push((self.ctx.t.sym(*x).key.clone(), tier, at));
                        }
                        self.bind(&name, Target::Syms(syms, tier));
                    }
                }
                Family::CSharp => {
                    if let Some(a) = &imp.alias {
                        let syms = self.ctx.fq(self.fam, spec);
                        let t = if syms.is_empty() {
                            Self::module_target(self.ctx.pkg(self.fam, spec), Tier::Resolved)
                        } else {
                            Target::Syms(syms.clone(), Self::tier_of(syms.len(), Tier::Resolved))
                        };
                        self.bind(a, t);
                    } else {
                        let files = self.ctx.pkg(self.fam, spec);
                        for m in files {
                            self.scope.wildcard.push((m, Tier::Resolved));
                        }
                    }
                }
                Family::C => {
                    let (files, unique) = self.ctx.include(&path, spec);
                    let tier = if unique { Tier::Resolved } else { Tier::Candidate };
                    self.import_edges(&files, tier, at);
                    // Headers and what they include, two levels deep.
                    let mut seen: BTreeSet<String> = BTreeSet::new();
                    let mut frontier: Vec<(String, Tier)> = files.into_iter().map(|f| (f, tier)).collect();
                    for _ in 0..3 {
                        let mut next = Vec::new();
                        for (h, t) in frontier {
                            if !seen.insert(h.clone()) {
                                continue;
                            }
                            self.scope.wildcard.push((h.clone(), t));
                            for (spec2, _, _, _) in self.ctx.file_imports(&h) {
                                let (fs, u) = self.ctx.include(&h, &spec2);
                                let t2 = if u { t } else { Tier::Candidate };
                                next.extend(fs.into_iter().map(|f| (f, t2)));
                            }
                        }
                        frontier = next;
                    }
                }
                Family::Other => {}
            }
        }
        // An import that produced no import edge inside the repository names an external module.
        let internal: std::collections::HashSet<Range> =
            self.scope.imports.iter().map(|(_, _, at)| at.range).collect();
        for imp in &f.imports {
            if !internal.contains(&imp.at.range) && !imp.specifier.trim().is_empty() {
                self.scope.externals.push((imp.specifier.clone(), imp.at));
            }
        }
        // Implicit scopes: the same package (Go, Java, Kotlin), enclosing namespaces (C#).
        match self.fam {
            Family::Go => {
                for m in self.ctx.go_package(&path) {
                    self.scope.wildcard.push((m, Tier::Resolved));
                }
            }
            Family::Jvm => {
                if let Some(p) = &f.package {
                    for m in self.ctx.pkg(self.fam, p) {
                        if m != path {
                            self.scope.wildcard.push((m, Tier::Resolved));
                        }
                    }
                }
            }
            Family::CSharp => {
                let namespaces: BTreeSet<String> = f
                    .syms
                    .iter()
                    .filter(|s| matches!(s.kind, SymbolKind::Namespace))
                    .flat_map(|s| {
                        let parts: Vec<&str> = s.qualified.split('.').collect();
                        (1..=parts.len()).map(move |i| parts[..i].join("."))
                    })
                    .collect();
                for ns in namespaces {
                    for m in self.ctx.pkg(self.fam, &ns) {
                        if m != path {
                            self.scope.wildcard.push((m, Tier::Resolved));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn import_edges(&mut self, files: &[String], tier: Tier, at: Evidence) {
        let tier = Self::tier_of(files.len(), tier);
        for f in files {
            if f != self.path {
                self.scope.imports.push((file_key(f), tier, at));
            }
        }
    }

    /// A Rust path to a target: a module, an item, or a member of an item.
    fn rust_path(&self, segs: &[&str]) -> Target {
        self.rust_path_from(self.path, segs, 0)
    }

    fn rust_path_from(&self, from: &str, segs: &[&str], depth: u32) -> Target {
        let first = segs.first().copied().unwrap_or("");
        let known = matches!(first, "crate" | "self" | "super") || self.ctx.t.modules.is_crate(first);
        let local_module = self
            .ctx
            .rust(from, segs)
            .filter(|(_, rest)| rest.len() < segs.len() || known);
        let Some((file, rest)) = local_module else {
            return Target::External;
        };
        if rest.is_empty() {
            return Target::Module(vec![file], Tier::Resolved);
        }
        let mut syms = self.ctx.top(&file, &rest[0]);
        if syms.is_empty() && depth < 3 {
            // A re-export: `pub use model::User;` in the module file.
            for (spec, names, wildcard, _) in self.ctx.file_imports(&file) {
                let spec_segs: Vec<&str> = spec
                    .trim_end_matches("::*")
                    .split("::")
                    .filter(|s| !s.is_empty())
                    .collect();
                let mut path: Vec<&str> = if names.iter().any(|n| n == &rest[0]) {
                    let mut p = spec_segs.clone();
                    p.push(&rest[0]);
                    p
                } else if names.is_empty() && !wildcard && spec_segs.last() == Some(&rest[0].as_str()) {
                    spec_segs.clone()
                } else if wildcard {
                    let mut p = spec_segs.clone();
                    p.push(&rest[0]);
                    p
                } else {
                    continue;
                };
                path.extend(rest[1..].iter().map(String::as_str));
                let t = self.rust_path_from(&file, &path, depth + 1);
                if matches!(t, Target::Syms(..) | Target::Module(..)) {
                    return t;
                }
            }
        }
        for seg in &rest[1..] {
            syms = syms.iter().flat_map(|t| self.ctx.members(*t, seg)).collect();
        }
        if syms.is_empty() {
            if known { Target::Value } else { Target::External }
        } else {
            let tier = Self::tier_of(syms.len(), Tier::Resolved);
            Target::Syms(syms, tier)
        }
    }

    /// The type a symbol belongs to: its parent chain, else the type named by its qualified name's prefix
    /// (Go receivers, Rust `impl` blocks).
    fn enclosing_type(&self, mut sym: Option<u32>) -> Option<SymRef> {
        let f = self.summary();
        let start = sym;
        while let Some(s) = sym {
            let ss = &f.syms[s as usize];
            if is_type(ss.kind) {
                return Some(self.me(s));
            }
            sym = ss.parent;
        }
        let s = &f.syms[start? as usize];
        let parts = split(&s.qualified, self.fam);
        if parts.len() < 2 {
            return None;
        }
        let owner = parts[parts.len() - 2];
        let mut types: Vec<SymRef> = self
            .ctx
            .top(self.path, owner)
            .into_iter()
            .filter(|r| self.ctx.is_type(*r))
            .collect();
        if types.is_empty() {
            for (m, _) in self.scope.wildcard.clone() {
                types.extend(
                    self.ctx
                        .top(&m, owner)
                        .into_iter()
                        .filter(|r| self.ctx.is_type(*r)),
                );
            }
        }
        (types.len() == 1).then(|| types[0])
    }

    fn is_namespace(&self, r: SymRef) -> bool {
        matches!(
            self.ctx.t.sym(r).kind,
            SymbolKind::Namespace | SymbolKind::Package
        )
    }

    /// C++ and C# namespaces are open: every visible namespace with the same qualified name (this file's
    /// and its headers' or package's) is one container, and a reference to it is resolved.
    fn open_namespace(&self, mut found: Vec<SymRef>) -> Target {
        if matches!(self.fam, Family::C | Family::CSharp) {
            let names: BTreeSet<String> = found
                .iter()
                .map(|r| self.ctx.t.sym(*r).qualified.clone())
                .collect();
            for (m, _) in &self.scope.wildcard {
                for n in &names {
                    let short = n.rsplit([':', '.']).next().unwrap_or(n);
                    found.extend(
                        self.ctx
                            .top(m, short)
                            .into_iter()
                            .filter(|r| self.is_namespace(*r) && self.ctx.t.sym(*r).qualified == *n),
                    );
                }
            }
            found.sort();
            found.dedup();
        }
        Target::Syms(found, Tier::Resolved)
    }

    /// Resolves a bare name in this file.
    pub fn name(&self, name: &str, enclosing: Option<u32>) -> Target {
        if let Some(t) = self.scope.names.get(name) {
            self.rule.set(Rule::Import);
            return t.clone();
        }
        // An implicit receiver: members of the enclosing type.
        if matches!(self.fam, Family::Jvm | Family::CSharp | Family::C)
            && let Some(ty) = self.enclosing_type(enclosing)
        {
            let m = self.ctx.members(ty, name);
            if !m.is_empty() {
                self.rule.set(Rule::EnclosingMember);
                let tier = Self::tier_of(m.len(), Tier::Resolved);
                return Target::Syms(m, tier);
            }
        }
        let own = self.ctx.top(self.path, name);
        if !own.is_empty() {
            self.rule.set(Rule::SameFile);
            if own.iter().all(|r| self.is_namespace(*r)) {
                return self.open_namespace(own);
            }
            let tier = Self::tier_of(own.len(), Tier::Resolved);
            return Target::Syms(own, tier);
        }
        let mut found: Vec<SymRef> = Vec::new();
        let mut tier = Tier::Resolved;
        for (m, t) in &self.scope.wildcard {
            let hits = self.ctx.top(m, name);
            if !hits.is_empty() {
                tier = tier.min(*t);
                found.extend(hits);
            }
        }
        if !found.is_empty() {
            self.rule.set(Rule::VisibleScope);
            found.sort();
            found.dedup();
            if found.iter().all(|r| self.is_namespace(*r)) {
                return self.open_namespace(found);
            }
            let tier = Self::tier_of(found.len(), tier);
            return Target::Syms(found, tier);
        }
        let global: Vec<SymRef> = self
            .ctx
            .name(self.fam, name)
            .into_iter()
            .filter(|r| {
                let s = self.ctx.t.sym(*r);
                s.top || is_type(s.kind)
            })
            .collect();
        if global.is_empty() {
            Target::Value
        } else if global.len() > MAX_NAME_CANDIDATES {
            Target::TooMany
        } else if self.fam == Family::C
            && global.len() == 1
            && is_callable(self.ctx.t.sym(global[0]).kind)
            && !self.path.ends_with(".cpp")
            && !self.path.ends_with(".cc")
        {
            // C has one global namespace for external functions: a unique definition is the target.
            self.rule.set(Rule::UniqueCFunction);
            Target::Syms(global, Tier::Resolved)
        } else {
            self.rule.set(Rule::GlobalName);
            Target::Syms(global, Tier::Candidate)
        }
    }

    /// What a qualifier stands for.
    fn qualifier(&self, q: &str, prev_binding: Option<Option<u32>>, enclosing: Option<u32>) -> Target {
        let segs = split(q, self.fam);
        if segs.is_empty() {
            return Target::Value;
        }
        if self.fam == Family::Python
            && let Some(t) = self.scope.names.get(q)
        {
            return t.clone();
        }
        if self.fam == Family::Rust {
            let first = segs[0];
            let module_path = self
                .ctx
                .rust(self.path, &segs)
                .is_some_and(|(_, rest)| rest.is_empty());
            if matches!(first, "crate" | "super") || self.ctx.t.modules.is_crate(first) || module_path {
                return self.rust_path(&segs);
            }
        }
        if self.fam == Family::Jvm || self.fam == Family::CSharp {
            let fq = self.ctx.fq(self.fam, q);
            if fq.iter().any(|r| self.ctx.is_type(*r)) {
                return Target::Syms(fq, Tier::Resolved);
            }
        }
        // The first segment: a local, an import, a type or a module.
        let mut cur = if segs.len() == 1 {
            match prev_binding {
                Some(Some(sym)) if self.is_namespace(self.me(sym)) => self.open_namespace(vec![self.me(sym)]),
                Some(Some(sym)) => Target::Syms(vec![self.me(sym)], Tier::Resolved),
                Some(None) => Target::Value,
                None => self.name(segs[0], enclosing),
            }
        } else {
            self.name(segs[0], enclosing)
        };
        for seg in &segs[1..] {
            cur = match cur {
                Target::Module(files, tier) => {
                    let syms = self.top_in(&files, seg);
                    if syms.is_empty() {
                        let sub: Vec<String> = match self.fam {
                            Family::Python => {
                                let base = files[0].trim_end_matches("/__init__.py").trim_end_matches(".py");
                                self.ctx
                                    .python(self.path, &format!("{}.{seg}", base.replace('/', ".")))
                            }
                            _ => Vec::new(),
                        };
                        if sub.is_empty() {
                            Target::Value
                        } else {
                            Target::Module(sub, tier)
                        }
                    } else {
                        Target::Syms(syms, tier)
                    }
                }
                Target::Syms(syms, tier) => {
                    let types: Vec<SymRef> = syms.into_iter().filter(|r| self.ctx.is_container(*r)).collect();
                    let m: Vec<SymRef> = types.iter().flat_map(|t| self.ctx.members(*t, seg)).collect();
                    if m.is_empty() {
                        Target::Value
                    } else {
                        Target::Syms(m, tier)
                    }
                }
                other => other,
            };
        }
        match cur {
            // A variable or function: its type is unknown.
            Target::Syms(s, _) if s.iter().all(|r| !self.ctx.is_container(*r)) => Target::Value,
            other => other,
        }
    }

    /// Candidate members named `name` across the family (receiver of unknown type): members of types,
    /// and methods declared outside their type (Go, Rust).
    fn any_member(&self, name: &str) -> Vec<SymRef> {
        self.ctx
            .name(self.fam, name)
            .into_iter()
            .filter(|r| {
                self.ctx.t.parent(*r).is_some_and(|p| self.ctx.is_type(p))
                    || matches!(self.ctx.t.sym(*r).kind, SymbolKind::Method)
            })
            .collect()
    }

    /// Resolves the whole file.
    pub fn run(&self) -> FileLinks {
        let f = self.summary();
        let fkey = file_key(self.path);
        let mut out = FileLinks::default();
        let push = |src: &str, dst: &str, kind: EdgeKind, tier: Tier, at: Evidence, out: &mut FileLinks| {
            // Edges made here have one rule each, given by their kind.
            let rule = match kind {
                EdgeKind::Contains | EdgeKind::Defines => Rule::Structure,
                EdgeKind::Imports => Rule::Import,
                EdgeKind::Extends | EdgeKind::Implements => Rule::Hierarchy,
                EdgeKind::Overrides => Rule::Override,
                _ => Rule::LocalScope,
            };
            out.edge(src, dst, kind, tier, rule, at);
        };
        // Structure.
        for s in &f.syms {
            match s.parent {
                Some(p) if !f.syms[p as usize].top || !s.top => push(
                    &f.syms[p as usize].key,
                    &s.key,
                    EdgeKind::Contains,
                    Tier::Resolved,
                    s.at,
                    &mut out,
                ),
                Some(p) => {
                    push(
                        &f.syms[p as usize].key,
                        &s.key,
                        EdgeKind::Contains,
                        Tier::Resolved,
                        s.at,
                        &mut out,
                    );
                    push(&fkey, &s.key, EdgeKind::Defines, Tier::Resolved, s.at, &mut out);
                }
                None => push(&fkey, &s.key, EdgeKind::Defines, Tier::Resolved, s.at, &mut out),
            }
        }
        out.externals = self.scope.externals.clone();
        // Imports.
        let mut seen_imports = BTreeSet::new();
        for (dst, tier, at) in &self.scope.imports {
            if seen_imports.insert((dst.clone(), at.range)) {
                push(&fkey, dst, EdgeKind::Imports, *tier, *at, &mut out);
            }
        }
        // Type hierarchy of this file's types, from the hierarchy pass.
        for (si, s) in f.syms.iter().enumerate() {
            let me = self.me(si as u32);
            if let Some(sups) = self.ctx.t.supers.get(&me) {
                // Recorded so that this file is re-resolved when its types' supertypes change.
                let _ = self.ctx.supers(me);
                for (sup, tier) in sups {
                    let ss = self.ctx.t.sym(*sup);
                    let kind = if is_interface(ss.kind) && !is_interface(s.kind) {
                        EdgeKind::Implements
                    } else {
                        EdgeKind::Extends
                    };
                    push(&s.key, &ss.key, kind, *tier, s.at, &mut out);
                }
            }
            // Overrides: a method whose type has supertypes with a member of the same name.
            if matches!(
                s.kind,
                SymbolKind::Method | SymbolKind::Function | SymbolKind::Property
            ) && let Some(ty) = self
                .enclosing_type(s.parent)
                .or_else(|| self.enclosing_type(Some(si as u32)))
                && ty != me
            {
                for sup in self.ctx.supers(ty) {
                    let tier = self
                        .ctx
                        .t
                        .supers
                        .get(&ty)
                        .and_then(|v| v.iter().find(|(r, _)| *r == sup).map(|(_, t)| *t))
                        .unwrap_or(Tier::Resolved);
                    for m in self.ctx.members(sup, &s.name) {
                        if is_callable(self.ctx.t.sym(m).kind) || self.ctx.t.sym(m).kind == s.kind {
                            push(
                                &s.key,
                                &self.ctx.t.sym(m).key,
                                EdgeKind::Overrides,
                                tier,
                                s.at,
                                &mut out,
                            );
                        }
                    }
                }
            }
        }
        // References and calls.
        let occ = &self.facts.occurrences;
        for (i, o) in occ.iter().enumerate() {
            let role = o.role;
            if matches!(role, Some(Role::Def) | Some(Role::Import) | Some(Role::Impl)) {
                continue;
            }
            if self.facts.imports.iter().any(|imp| imp.range.contains(&o.range)) {
                continue;
            }
            let at = Evidence {
                range: o.range,
                line: self.facts.line_of(o.range.start),
            };
            let src = o
                .enclosing
                .and_then(|e| f.syms.get(e as usize))
                .map(|s| s.key.clone())
                .unwrap_or_else(|| fkey.clone());
            out.stats.refs += 1;
            let is_call = role == Some(Role::Call);
            // Local scope first.
            if o.qualifier.is_none()
                && let Some((s, b)) = o.binding
                && let Some(bind) = self
                    .facts
                    .scopes
                    .get(s as usize)
                    .and_then(|sc| sc.bindings.get(b as usize))
            {
                match bind.symbol {
                    Some(id) if self.is_namespace(self.me(id)) => self.emit(
                        &self.open_namespace(vec![self.me(id)]),
                        &src,
                        o,
                        is_call,
                        at,
                        &mut out,
                    ),
                    Some(id) => {
                        let t = &f.syms[id as usize];
                        let kind = edge_kind(is_call, t.kind);
                        push(&src, &t.key, kind, Tier::Resolved, at, &mut out);
                        out.stats.resolved += 1;
                    }
                    None if !self.scope.names.contains_key(&o.name) => {
                        out.flows.push((
                            Evidence {
                                range: bind.name_range,
                                line: self.facts.line_of(bind.name_range.start),
                            },
                            at,
                        ));
                        out.stats.local += 1;
                    }
                    None => self.emit(&self.name(&o.name, o.enclosing), &src, o, is_call, at, &mut out),
                }
                continue;
            }
            let target = match &o.qualifier {
                None => self.name(&o.name, o.enclosing),
                Some(q) => self.member(q, &o.name, self.local_binding(i, q), o, is_call),
            };
            self.emit(&target, &src, o, is_call, at, &mut out);
        }
        out
    }

    /// When the qualifier of occurrence `i` is a single name bound in this file, what it is bound to:
    /// `Some(Some(symbol))` for an outline symbol, `Some(None)` for a local or parameter.
    fn local_binding(&self, i: usize, q: &str) -> Option<Option<u32>> {
        let occ = &self.facts.occurrences;
        let o = occ.get(i)?;
        let p = occ.get(i.checked_sub(1)?)?;
        if p.range.end > o.range.start || p.name != q {
            return None;
        }
        let (s, b) = p.binding?;
        let bind = self.facts.scopes.get(s as usize)?.bindings.get(b as usize)?;
        Some(bind.symbol)
    }

    fn member(
        &self,
        q: &str,
        name: &str,
        prev: Option<Option<u32>>,
        o: &cerag_facts::Occurrence,
        is_call: bool,
    ) -> Target {
        let enclosing = o.enclosing;
        match q {
            "self" | "this" | "Self" | "cls" | "me" | "static" => {
                let Some(ty) = self.enclosing_type(enclosing) else {
                    return Target::Value;
                };
                let mut m = self.ctx.members(ty, name);
                if m.is_empty() {
                    return Target::Value;
                }
                self.rule.set(Rule::SelfMember);
                let tier = Self::tier_of(m.len(), Tier::Resolved);
                if is_call && tier == Tier::Resolved {
                    let over = self.ctx.overriders(ty, name);
                    if !over.is_empty() {
                        return Target::Dispatch(m, over);
                    }
                }
                m.truncate(MAX_CANDIDATES);
                Target::Syms(m, tier)
            }
            "super" | "base" => {
                let Some(ty) = self.enclosing_type(enclosing) else {
                    return Target::Value;
                };
                let m: Vec<SymRef> = self
                    .ctx
                    .supers(ty)
                    .into_iter()
                    .flat_map(|s| self.ctx.members(s, name))
                    .collect();
                if m.is_empty() {
                    Target::Value
                } else {
                    self.rule.set(Rule::SuperMember);
                    let tier = Self::tier_of(m.len(), Tier::Resolved);
                    Target::Syms(m, tier)
                }
            }
            "" => Target::Value,
            _ => match self.qualifier(q, prev, enclosing) {
                Target::Module(files, tier) => {
                    let syms = self.top_in(&files, name);
                    if syms.is_empty() {
                        Target::Value
                    } else {
                        self.rule.set(Rule::ModuleMember);
                        let t = Self::tier_of(syms.len(), tier);
                        Target::Syms(syms, t)
                    }
                }
                Target::Syms(types, tier) => {
                    let m: Vec<SymRef> = types
                        .iter()
                        .filter(|t| self.ctx.is_container(**t))
                        .flat_map(|t| self.ctx.members(*t, name))
                        .collect();
                    if m.is_empty() {
                        Target::Value
                    } else {
                        self.rule.set(Rule::TypeMember);
                        let t = Self::tier_of(m.len(), tier);
                        Target::Syms(m, t)
                    }
                }
                Target::External => Target::External,
                Target::Value | Target::Dispatch(..) | Target::TooMany => Target::Value,
            },
        }
    }

    fn emit(
        &self,
        target: &Target,
        src: &str,
        o: &cerag_facts::Occurrence,
        is_call: bool,
        at: Evidence,
        out: &mut FileLinks,
    ) {
        let unresolved = |reason: &str, out: &mut FileLinks| {
            out.stats.unresolved += 1;
            if is_call {
                let src = out.key(src);
                out.unresolved.push(RawUnresolved {
                    src,
                    name: o.name.clone(),
                    qualifier: o.qualifier.clone().unwrap_or_default(),
                    reason: reason.to_string(),
                    at,
                });
            }
        };
        match target {
            Target::Dispatch(stat, over) => {
                for (s, t) in stat
                    .iter()
                    .map(|s| (s, Tier::Resolved))
                    .chain(over.iter().take(MAX_CANDIDATES).map(|s| (s, Tier::Candidate)))
                {
                    let ss = self.ctx.t.sym(*s);
                    let rule = if t == Tier::Resolved {
                        Rule::SelfMember
                    } else {
                        Rule::Dispatch
                    };
                    out.edge(src, &ss.key, edge_kind(is_call, ss.kind), t, rule, at);
                }
                out.stats.resolved += 1;
            }
            Target::Syms(syms, tier) => {
                for s in syms.iter().take(MAX_CANDIDATES) {
                    let ss = self.ctx.t.sym(*s);
                    let t = *tier;
                    out.edge(src, &ss.key, edge_kind(is_call, ss.kind), t, self.rule.get(), at);
                }
                if *tier == Tier::Resolved {
                    out.stats.resolved += 1;
                } else {
                    out.stats.candidate += 1;
                }
            }
            Target::Module(files, tier) => {
                for f in files.iter().take(MAX_CANDIDATES) {
                    out.edge(
                        src,
                        &file_key(f),
                        EdgeKind::References,
                        *tier,
                        Rule::ModuleReference,
                        at,
                    );
                }
                out.stats.resolved += 1;
            }
            Target::External => out.stats.external += 1,
            Target::TooMany => unresolved("too many candidates", out),
            Target::Value => {
                // A member of a value whose type is unknown: every member of that name is a candidate.
                if o.qualifier.is_some() {
                    let c = self.any_member(&o.name);
                    if c.is_empty() {
                        unresolved("unknown receiver", out);
                    } else if c.len() > MAX_NAME_CANDIDATES {
                        unresolved("too many candidates", out);
                    } else {
                        for s in &c {
                            let ss = self.ctx.t.sym(*s);
                            out.edge(
                                src,
                                &ss.key,
                                edge_kind(is_call, ss.kind),
                                Tier::Candidate,
                                Rule::AnyMember,
                                at,
                            );
                        }
                        out.stats.candidate += 1;
                    }
                } else {
                    unresolved("not found", out);
                }
            }
        }
    }

    /// Resolves this file's declared supertypes (the hierarchy pass, before references).
    pub fn supertypes(&self) -> Vec<(SymRef, Vec<(SymRef, Tier)>)> {
        let f = self.summary();
        let mut out = Vec::new();
        for (si, s) in f.syms.iter().enumerate() {
            if s.supers.is_empty() {
                continue;
            }
            let mut sups = Vec::new();
            for (name, q) in &s.supers {
                let t = if q.is_empty() {
                    self.name(name, s.parent)
                } else {
                    self.member(
                        q,
                        name,
                        None,
                        &cerag_facts::Occurrence {
                            range: Range::default(),
                            name: name.clone(),
                            role: Some(Role::Impl),
                            enclosing: s.parent,
                            binding: None,
                            qualifier: Some(q.clone()),
                        },
                        false,
                    )
                };
                if let Target::Syms(syms, tier) = t {
                    let types: Vec<SymRef> = syms
                        .into_iter()
                        .filter(|r| self.ctx.is_type(*r) && *r != self.me(si as u32))
                        .collect();
                    let tier = Self::tier_of(types.len(), tier);
                    for ty in types.into_iter().take(MAX_CANDIDATES) {
                        sups.push((ty, tier));
                    }
                }
            }
            if !sups.is_empty() {
                out.push((self.me(si as u32), sups));
            }
        }
        out
    }
}

/// The edge type of a use: a call of a type or constructor instantiates.
fn edge_kind(is_call: bool, target: SymbolKind) -> EdgeKind {
    if !is_call {
        EdgeKind::References
    } else if is_type(target) || target == SymbolKind::Constructor {
        EdgeKind::Instantiates
    } else {
        EdgeKind::Calls
    }
}
