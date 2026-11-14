//! The symbol table of a generation and the recorded queries over it (INC-092).
//!
//! Resolution reads the table only through [`Ctx`], which records each query with a hash of its answer
//! (the keys and interface hashes of the symbols it returned). A cached file result stays valid while
//! every recorded query still has the same answer: the early cutoff of INC-011, written as memoised
//! queries with tracked dependencies.

use crate::model::{Tier, is_type};
use crate::modules::{Family, ModuleIndex};
use crate::summary::{FileSummary, SymSummary, hash64};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// A symbol: file index and symbol index in that file's summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymRef {
    /// File index.
    pub file: u32,
    /// Symbol index.
    pub sym: u32,
}

/// The symbol table.
#[derive(Debug)]
pub struct SymbolTable {
    /// Summaries, sorted by path.
    pub files: Vec<FileSummary>,
    /// Path to file index.
    pub path: HashMap<String, u32>,
    /// Family of each file.
    pub family: Vec<Family>,
    /// Module-resolution inputs.
    pub modules: ModuleIndex,
    by_key: HashMap<String, SymRef>,
    by_name: HashMap<(Family, String), Vec<SymRef>>,
    top: Vec<HashMap<String, Vec<u32>>>,
    children: Vec<Vec<Vec<SymRef>>>,
    fq: HashMap<(Family, String), Vec<SymRef>>,
    pkg_files: HashMap<(Family, String), Vec<u32>>,
    /// Supertypes per type, from the hierarchy pass.
    pub supers: HashMap<SymRef, Vec<(SymRef, Tier)>>,
    /// Subtypes per type.
    pub subs: HashMap<SymRef, Vec<SymRef>>,
}

impl SymbolTable {
    /// Builds the table (without the hierarchy; see [`SymbolTable::set_hierarchy`]).
    pub fn new(mut files: Vec<FileSummary>, modules: ModuleIndex) -> Self {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut t = SymbolTable {
            path: HashMap::new(),
            family: files.iter().map(|f| Family::of(&f.language)).collect(),
            modules,
            by_key: HashMap::new(),
            by_name: HashMap::new(),
            top: Vec::new(),
            children: Vec::new(),
            fq: HashMap::new(),
            pkg_files: HashMap::new(),
            supers: HashMap::new(),
            subs: HashMap::new(),
            files,
        };
        for (fi, f) in t.files.iter().enumerate() {
            let fi = fi as u32;
            let fam = t.family[fi as usize];
            t.path.insert(f.path.clone(), fi);
            let mut top: HashMap<String, Vec<u32>> = HashMap::new();
            let mut children = vec![Vec::new(); f.syms.len()];
            for (si, s) in f.syms.iter().enumerate() {
                let r = SymRef {
                    file: fi,
                    sym: si as u32,
                };
                t.by_key.insert(s.key.clone(), r);
                t.by_name.entry((fam, s.name.clone())).or_default().push(r);
                if s.top {
                    top.entry(s.name.clone()).or_default().push(si as u32);
                }
                if let Some(p) = s.parent
                    && let Some(c) = children.get_mut(p as usize)
                {
                    c.push(r);
                }
                match fam {
                    Family::Jvm => {
                        let fq = match &f.package {
                            Some(p) if !s.qualified.starts_with(&format!("{p}.")) && s.qualified != *p => {
                                format!("{p}.{}", s.qualified)
                            }
                            _ => s.qualified.clone(),
                        };
                        t.fq.entry((fam, fq)).or_default().push(r);
                    }
                    Family::CSharp => {
                        t.fq.entry((fam, s.qualified.clone())).or_default().push(r);
                        if matches!(s.kind, cerag_facts::SymbolKind::Namespace) {
                            t.pkg_files
                                .entry((fam, s.qualified.clone()))
                                .or_default()
                                .push(fi);
                        }
                    }
                    _ => {}
                }
            }
            if fam == Family::Jvm
                && let Some(p) = &f.package
            {
                t.pkg_files.entry((fam, p.clone())).or_default().push(fi);
            }
            t.top.push(top);
            t.children.push(children);
        }
        for v in t.pkg_files.values_mut() {
            v.sort();
            v.dedup();
        }
        t.attach_detached_members();
        t
    }

    /// Methods declared outside their type's body (Go receivers, Rust `impl` blocks, C++ out-of-class
    /// definitions) have no parent but a qualified name `Type.m` or `Type::m`. They become members of
    /// that type: in the same file, else (Go) in the same package directory.
    fn attach_detached_members(&mut self) {
        let mut by_dir: HashMap<&str, Vec<u32>> = HashMap::new();
        for (fi, f) in self.files.iter().enumerate() {
            let dir = f.path.rfind('/').map(|i| &f.path[..i]).unwrap_or("");
            by_dir.entry(dir).or_default().push(fi as u32);
        }
        let mut adds: Vec<(SymRef, SymRef)> = Vec::new();
        for (fi, f) in self.files.iter().enumerate() {
            let fam = self.family[fi];
            for (si, s) in f.syms.iter().enumerate() {
                if s.parent.is_some() || is_type(s.kind) {
                    continue;
                }
                let parts: Vec<&str> = {
                    let mut p = vec![s.qualified.as_str()];
                    for sep in fam.separators() {
                        p = p.iter().flat_map(|x| x.split(sep)).collect();
                    }
                    p.into_iter().filter(|x| !x.is_empty()).collect()
                };
                if parts.len() < 2 {
                    continue;
                }
                let owner = parts[parts.len() - 2];
                let qualified_owner = s.qualified[..s.qualified.len() - parts[parts.len() - 1].len()]
                    .trim_end_matches(['.', ':']);
                let find = |file: u32| -> Option<SymRef> {
                    self.files[file as usize]
                        .syms
                        .iter()
                        .enumerate()
                        .find(|(_, t)| is_type(t.kind) && (t.qualified == qualified_owner || t.name == owner))
                        .map(|(i, _)| SymRef { file, sym: i as u32 })
                };
                let mut owner_ref = find(fi as u32);
                if owner_ref.is_none() && fam == Family::Go {
                    let dir = f.path.rfind('/').map(|i| &f.path[..i]).unwrap_or("");
                    owner_ref = by_dir
                        .get(dir)
                        .into_iter()
                        .flatten()
                        .filter(|&&o| o != fi as u32)
                        .find_map(|&o| find(o));
                }
                if let Some(o) = owner_ref {
                    adds.push((
                        o,
                        SymRef {
                            file: fi as u32,
                            sym: si as u32,
                        },
                    ));
                }
            }
        }
        for (o, m) in adds {
            self.children[o.file as usize][o.sym as usize].push(m);
        }
    }

    /// Records the type hierarchy.
    pub fn set_hierarchy(&mut self, supers: HashMap<SymRef, Vec<(SymRef, Tier)>>) {
        let mut subs: HashMap<SymRef, Vec<SymRef>> = HashMap::new();
        for (sub, sups) in &supers {
            for (s, _) in sups {
                subs.entry(*s).or_default().push(*sub);
            }
        }
        for v in subs.values_mut() {
            v.sort();
            v.dedup();
        }
        self.supers = supers;
        self.subs = subs;
    }

    /// A symbol's summary.
    pub fn sym(&self, r: SymRef) -> &SymSummary {
        &self.files[r.file as usize].syms[r.sym as usize]
    }

    /// A symbol by key.
    pub fn by_key(&self, key: &str) -> Option<SymRef> {
        self.by_key.get(key).copied()
    }

    /// The parent of a symbol.
    pub fn parent(&self, r: SymRef) -> Option<SymRef> {
        self.sym(r).parent.map(|p| SymRef { file: r.file, sym: p })
    }

    fn exec(&self, q: &Query) -> Answer {
        match q {
            Query::Name(fam, name) => Answer::Syms(
                self.by_name
                    .get(&(Family::from_u8(*fam), name.clone()))
                    .cloned()
                    .unwrap_or_default(),
            ),
            Query::Top(path, name) => Answer::Syms(
                self.path
                    .get(path)
                    .and_then(|&fi| {
                        self.top[fi as usize]
                            .get(name)
                            .map(|v| v.iter().map(|&s| SymRef { file: fi, sym: s }).collect())
                    })
                    .unwrap_or_default(),
            ),
            Query::Members(ty, name) => Answer::Syms(
                self.by_key(ty)
                    .map(|t| self.members_of(t, name))
                    .unwrap_or_default(),
            ),
            Query::Overriders(ty, name) => Answer::Syms(
                self.by_key(ty)
                    .map(|t| self.overriders(t, name))
                    .unwrap_or_default(),
            ),
            Query::Supers(ty) => Answer::Syms(
                self.by_key(ty)
                    .and_then(|t| self.supers.get(&t))
                    .map(|v| v.iter().map(|(s, _)| *s).collect())
                    .unwrap_or_default(),
            ),
            Query::Fq(fam, name) => Answer::Syms(
                self.fq
                    .get(&(Family::from_u8(*fam), name.clone()))
                    .cloned()
                    .unwrap_or_default(),
            ),
            Query::Pkg(fam, name) => Answer::Files(
                self.pkg_files
                    .get(&(Family::from_u8(*fam), name.clone()))
                    .map(|v| v.iter().map(|&f| self.files[f as usize].path.clone()).collect())
                    .unwrap_or_default(),
            ),
            Query::Python(from, spec) => Answer::Files(self.modules.python(from, spec)),
            Query::Js(from, spec) => Answer::Files(self.modules.js(from, spec)),
            Query::Go(spec) => Answer::Files(self.modules.go(spec)),
            Query::GoPackage(from) => Answer::Files(self.modules.go_package(from)),
            Query::Rust(from, segs) => {
                let s: Vec<&str> = segs.iter().map(String::as_str).collect();
                match self.modules.rust(from, &s) {
                    Some((f, rest)) => Answer::Rust(Some(f), rest),
                    None => Answer::Rust(None, Vec::new()),
                }
            }
            Query::Include(from, spec) => {
                let (files, unique) = self.modules.include(from, spec);
                Answer::Include(files, unique)
            }
            Query::FileImports(path) => Answer::Imports(
                self.path
                    .get(path)
                    .map(|&fi| {
                        self.files[fi as usize]
                            .imports
                            .iter()
                            .map(|i| (i.specifier.clone(), i.names.clone(), i.wildcard, i.reexport))
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
        }
    }

    /// Members named `name` of a type, else of its nearest supertypes (breadth-first, depth 8).
    pub fn members_of(&self, ty: SymRef, name: &str) -> Vec<SymRef> {
        let mut queue = VecDeque::from([(ty, 0u32)]);
        let mut seen = HashSet::from([ty]);
        let mut found = Vec::new();
        let mut found_depth = None;
        while let Some((t, d)) = queue.pop_front() {
            if found_depth.is_some_and(|fd| d > fd) {
                break;
            }
            for &c in &self.children[t.file as usize][t.sym as usize] {
                if self.sym(c).name == name {
                    found.push(c);
                    found_depth = Some(d);
                }
            }
            if d < 8
                && let Some(sups) = self.supers.get(&t)
            {
                for (s, _) in sups {
                    if seen.insert(*s) {
                        queue.push_back((*s, d + 1));
                    }
                }
            }
        }
        found
    }

    /// Members named `name` of the subtypes of a type (transitively): the dispatch candidates of a call
    /// through the type (GRA-031).
    pub fn overriders(&self, ty: SymRef, name: &str) -> Vec<SymRef> {
        let mut out = Vec::new();
        let mut queue = VecDeque::from([(ty, 0u32)]);
        let mut seen = HashSet::from([ty]);
        while let Some((t, d)) = queue.pop_front() {
            if d >= 8 {
                continue;
            }
            for s in self.subs.get(&t).into_iter().flatten() {
                if seen.insert(*s) {
                    for &c in &self.children[s.file as usize][s.sym as usize] {
                        if self.sym(c).name == name {
                            out.push(c);
                        }
                    }
                    queue.push_back((*s, d + 1));
                }
            }
        }
        out
    }

    fn hash(&self, a: &Answer) -> u64 {
        let mut parts: Vec<Vec<u8>> = Vec::new();
        match a {
            Answer::Syms(v) => {
                for r in v {
                    let s = self.sym(*r);
                    parts.push(s.key.as_bytes().to_vec());
                    parts.push(s.interface.to_le_bytes().to_vec());
                }
            }
            Answer::Files(v) => parts.extend(v.iter().map(|p| p.as_bytes().to_vec())),
            Answer::Rust(f, rest) => {
                parts.push(f.clone().unwrap_or_default().into_bytes());
                parts.extend(rest.iter().map(|s| s.as_bytes().to_vec()));
            }
            Answer::Include(v, u) => {
                parts.extend(v.iter().map(|p| p.as_bytes().to_vec()));
                parts.push(vec![*u as u8]);
            }
            Answer::Imports(v) => {
                for (s, n, w, r) in v {
                    parts.push(format!("{s}|{}|{w}|{r}", n.join(",")).into_bytes());
                }
            }
        }
        let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        hash64(&refs)
    }

    /// Whether every recorded query still has its recorded answer.
    pub fn still_valid(&self, deps: &[(Query, u64)]) -> bool {
        deps.iter().all(|(q, h)| self.hash(&self.exec(q)) == *h)
    }
}

impl Family {
    fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> Family {
        [
            Family::Python,
            Family::Js,
            Family::Go,
            Family::Rust,
            Family::Jvm,
            Family::CSharp,
            Family::C,
            Family::Other,
        ]
        .get(v as usize)
        .copied()
        .unwrap_or(Family::Other)
    }
}

/// A query over the table. Serialisable, so it can be stored with a cached result and re-checked.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Query {
    /// Every symbol with a name, in a family.
    Name(u8, String),
    /// Module-level symbols of a file with a name.
    Top(String, String),
    /// Members of a type (by key) with a name, through supertypes.
    Members(String, String),
    /// Members with a name in subtypes of a type.
    Overriders(String, String),
    /// Direct supertypes of a type.
    Supers(String),
    /// A fully qualified name (Java, Kotlin, C#).
    Fq(u8, String),
    /// Files of a package or namespace.
    Pkg(u8, String),
    /// Python module files.
    Python(String, String),
    /// JavaScript or TypeScript module files.
    Js(String, String),
    /// Go package files.
    Go(String),
    /// The other files of a Go file's package.
    GoPackage(String),
    /// A Rust path.
    Rust(String, Vec<String>),
    /// An include.
    Include(String, String),
    /// The imports of a file (re-exports and transitive includes).
    FileImports(String),
}

enum Answer {
    Syms(Vec<SymRef>),
    Files(Vec<String>),
    Rust(Option<String>, Vec<String>),
    Include(Vec<String>, bool),
    Imports(Vec<(String, Vec<String>, bool, bool)>),
}

/// Recording access to the table for resolving one file.
pub struct Ctx<'t> {
    /// The table.
    pub t: &'t SymbolTable,
    deps: RefCell<BTreeMap<Query, u64>>,
}

impl<'t> Ctx<'t> {
    /// A recorder over `t`.
    pub fn new(t: &'t SymbolTable) -> Self {
        Self {
            t,
            deps: RefCell::new(BTreeMap::new()),
        }
    }

    /// The recorded queries and answer hashes.
    pub fn into_deps(self) -> Vec<(Query, u64)> {
        self.deps.into_inner().into_iter().collect()
    }

    fn run(&self, q: Query) -> Answer {
        let a = self.t.exec(&q);
        let h = self.t.hash(&a);
        self.deps.borrow_mut().insert(q, h);
        a
    }

    fn syms(&self, q: Query) -> Vec<SymRef> {
        match self.run(q) {
            Answer::Syms(v) => v,
            _ => Vec::new(),
        }
    }

    fn files(&self, q: Query) -> Vec<String> {
        match self.run(q) {
            Answer::Files(v) => v,
            _ => Vec::new(),
        }
    }

    /// Every symbol named `name` in a family.
    pub fn name(&self, fam: Family, name: &str) -> Vec<SymRef> {
        self.syms(Query::Name(fam.to_u8(), name.into()))
    }

    /// Module-level symbols of a file named `name`.
    pub fn top(&self, path: &str, name: &str) -> Vec<SymRef> {
        self.syms(Query::Top(path.into(), name.into()))
    }

    /// Members of a type named `name`, through supertypes.
    pub fn members(&self, ty: SymRef, name: &str) -> Vec<SymRef> {
        self.syms(Query::Members(self.t.sym(ty).key.clone(), name.into()))
    }

    /// Members named `name` in subtypes of a type.
    pub fn overriders(&self, ty: SymRef, name: &str) -> Vec<SymRef> {
        self.syms(Query::Overriders(self.t.sym(ty).key.clone(), name.into()))
    }

    /// Direct supertypes.
    pub fn supers(&self, ty: SymRef) -> Vec<SymRef> {
        self.syms(Query::Supers(self.t.sym(ty).key.clone()))
    }

    /// A fully qualified name.
    pub fn fq(&self, fam: Family, name: &str) -> Vec<SymRef> {
        self.syms(Query::Fq(fam.to_u8(), name.into()))
    }

    /// Files of a package or namespace.
    pub fn pkg(&self, fam: Family, name: &str) -> Vec<String> {
        self.files(Query::Pkg(fam.to_u8(), name.into()))
    }

    /// Python module files.
    pub fn python(&self, from: &str, spec: &str) -> Vec<String> {
        self.files(Query::Python(from.into(), spec.into()))
    }

    /// JavaScript or TypeScript module files.
    pub fn js(&self, from: &str, spec: &str) -> Vec<String> {
        self.files(Query::Js(from.into(), spec.into()))
    }

    /// Go package files.
    pub fn go(&self, spec: &str) -> Vec<String> {
        self.files(Query::Go(spec.into()))
    }

    /// The other files of a Go file's package.
    pub fn go_package(&self, from: &str) -> Vec<String> {
        self.files(Query::GoPackage(from.into()))
    }

    /// A Rust path: the module file and the item segments after it.
    pub fn rust(&self, from: &str, segs: &[&str]) -> Option<(String, Vec<String>)> {
        match self.run(Query::Rust(
            from.into(),
            segs.iter().map(|s| s.to_string()).collect(),
        )) {
            Answer::Rust(Some(f), rest) => Some((f, rest)),
            _ => None,
        }
    }

    /// An include: files, and whether the match is unique.
    pub fn include(&self, from: &str, spec: &str) -> (Vec<String>, bool) {
        match self.run(Query::Include(from.into(), spec.into())) {
            Answer::Include(v, u) => (v, u),
            _ => (Vec::new(), false),
        }
    }

    /// A file's imports: (specifier, names, wildcard, re-export).
    pub fn file_imports(&self, path: &str) -> Vec<(String, Vec<String>, bool, bool)> {
        match self.run(Query::FileImports(path.into())) {
            Answer::Imports(v) => v,
            _ => Vec::new(),
        }
    }

    /// Whether a symbol is a type.
    pub fn is_type(&self, r: SymRef) -> bool {
        is_type(self.t.sym(r).kind)
    }

    /// Whether names can be looked up through a symbol (a type, namespace, module or package).
    pub fn is_container(&self, r: SymRef) -> bool {
        crate::model::is_container(self.t.sym(r).kind)
    }
}
