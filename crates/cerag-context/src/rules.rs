//! Expansion rules and budget policy as data (CTX-010 to CTX-015, CTX-032, CTX-036).
//!
//! The default rule file is `rules/context/expansion.yaml`, compiled in. Another file can be loaded
//! with [`Rules::load`] (`cerag context --rules FILE`, or `CERAG_CONTEXT_RULES`) and evaluated without
//! a release. Every pack records the hash of the rules it used.

use crate::{Category, ContextError, TaskClass};
use serde_norway::Value;
use std::collections::BTreeMap;

/// The compiled-in rule file.
pub const DEFAULT: &str = include_str!("../../../rules/context/expansion.yaml");

/// The rule-file versions this build reads.
pub const VERSIONS: &[u64] = &[1];

/// Relations a step can follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Edge {
    /// The enclosing type or definition (`CONTAINS`, reversed).
    EnclosedBy,
    /// Members (`CONTAINS`).
    Contains,
    /// Callees (`CALLS`, `INSTANTIATES`).
    Calls,
    /// Call sites (`CALLS`, `INSTANTIATES`, reversed).
    CalledBy,
    /// Referenced symbols (`REFERENCES`).
    References,
    /// Every use site (any use edge, reversed).
    ReferencedBy,
    /// Types named in the signature (`REFERENCES` from the declaration's first lines).
    SignatureTypes,
    /// Supertypes (`EXTENDS`, `IMPLEMENTS`).
    Supertypes,
    /// Subtypes (`EXTENDS`, `IMPLEMENTS`, reversed).
    Subtypes,
    /// The interface or base method overridden (`OVERRIDES`).
    Overrides,
    /// Overriding methods (`OVERRIDES`, reversed).
    OverriddenBy,
    /// Construction sites (`INSTANTIATES`, reversed).
    InstantiatedBy,
    /// Tests that exercise it (`TESTS`, reversed).
    TestedBy,
    /// The code a test exercises (`TESTS`).
    Tests,
    /// Definitions of configuration keys it reads (`CONFIGURES`).
    ReadsConfig,
    /// Code that reads a configuration key (`CONFIGURES`, reversed).
    Readers,
    /// Documentation that links to or names it (`DOCUMENTS`, reversed).
    DocumentedBy,
    /// Files a file imports.
    Imports,
    /// Files that import a file.
    ImportedBy,
    /// Other implementations of the same supertype: the convention to follow.
    SiblingImpl,
    /// The `CODEOWNERS` or `OWNERS` rule for the file.
    Owners,
}

impl Edge {
    /// Every relation.
    pub const ALL: [Edge; 21] = [
        Edge::EnclosedBy,
        Edge::Contains,
        Edge::Calls,
        Edge::CalledBy,
        Edge::References,
        Edge::ReferencedBy,
        Edge::SignatureTypes,
        Edge::Supertypes,
        Edge::Subtypes,
        Edge::Overrides,
        Edge::OverriddenBy,
        Edge::InstantiatedBy,
        Edge::TestedBy,
        Edge::Tests,
        Edge::ReadsConfig,
        Edge::Readers,
        Edge::DocumentedBy,
        Edge::Imports,
        Edge::ImportedBy,
        Edge::SiblingImpl,
        Edge::Owners,
    ];

    /// The name in rule files.
    pub fn name(self) -> &'static str {
        match self {
            Edge::EnclosedBy => "ENCLOSED_BY",
            Edge::Contains => "CONTAINS",
            Edge::Calls => "CALLS",
            Edge::CalledBy => "CALLED_BY",
            Edge::References => "REFERENCES",
            Edge::ReferencedBy => "REFERENCED_BY",
            Edge::SignatureTypes => "SIGNATURE_TYPES",
            Edge::Supertypes => "SUPERTYPES",
            Edge::Subtypes => "SUBTYPES",
            Edge::Overrides => "OVERRIDES",
            Edge::OverriddenBy => "OVERRIDDEN_BY",
            Edge::InstantiatedBy => "INSTANTIATED_BY",
            Edge::TestedBy => "TESTED_BY",
            Edge::Tests => "TESTS",
            Edge::ReadsConfig => "READS_CONFIG",
            Edge::Readers => "READERS",
            Edge::DocumentedBy => "DOCUMENTED_BY",
            Edge::Imports => "IMPORTS",
            Edge::ImportedBy => "IMPORTED_BY",
            Edge::SiblingImpl => "SIBLING_IMPL",
            Edge::Owners => "OWNERS",
        }
    }

    /// Parses a name.
    pub fn parse(s: &str) -> Option<Edge> {
        Self::ALL.into_iter().find(|e| e.name() == s)
    }

    /// The budget category of what the relation adds.
    pub fn category(self) -> Category {
        match self {
            Edge::EnclosedBy
            | Edge::Contains
            | Edge::Calls
            | Edge::References
            | Edge::SignatureTypes
            | Edge::Supertypes
            | Edge::Overrides
            | Edge::Tests => Category::Definitions,
            Edge::CalledBy
            | Edge::ReferencedBy
            | Edge::Subtypes
            | Edge::OverriddenBy
            | Edge::InstantiatedBy
            | Edge::Readers
            | Edge::Imports
            | Edge::ImportedBy
            | Edge::SiblingImpl => Category::Usages,
            Edge::TestedBy => Category::Tests,
            Edge::ReadsConfig | Edge::DocumentedBy | Edge::Owners => Category::ConfigDocs,
        }
    }
}

/// The richest representation a step allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Render {
    /// Up to the full body.
    Full,
    /// Up to the body with nested blocks elided.
    Elided,
    /// A short excerpt: a use site's lines, or a definition elided (in full when short).
    Snippet,
    /// Up to the signature and documentation.
    Signature,
    /// Name and citation only.
    Name,
}

impl Render {
    fn parse(s: &str) -> Option<Render> {
        Some(match s {
            "full" => Render::Full,
            "elided" => Render::Elided,
            "snippet" => Render::Snippet,
            "signature" => Render::Signature,
            "name" => Render::Name,
            _ => return None,
        })
    }

    /// Lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            Render::Full => "full",
            Render::Elided => "elided",
            Render::Snippet => "snippet",
            Render::Signature => "signature",
            Render::Name => "name",
        }
    }
}

/// One expansion step.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The relation.
    pub edge: Edge,
    /// Steps along it.
    pub depth: u32,
    /// The richest representation allowed.
    pub render: Render,
    /// Most items per seed.
    pub max: usize,
    /// Utility multiplier.
    pub priority: f64,
}

/// Kinds of seeds with their own rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SeedKind {
    /// A function, method or constructor.
    Function,
    /// A class, struct, interface, trait, enum or type alias.
    Type,
    /// A file.
    File,
    /// A configuration key.
    Config,
    /// A test case.
    Test,
    /// Anything else (fields, constants, variables, macros).
    Other,
}

impl SeedKind {
    const ALL: [SeedKind; 6] = [
        SeedKind::Function,
        SeedKind::Type,
        SeedKind::File,
        SeedKind::Config,
        SeedKind::Test,
        SeedKind::Other,
    ];

    /// The name in rule files.
    pub fn name(self) -> &'static str {
        match self {
            SeedKind::Function => "function",
            SeedKind::Type => "type",
            SeedKind::File => "file",
            SeedKind::Config => "config",
            SeedKind::Test => "test",
            SeedKind::Other => "other",
        }
    }
}

/// Caps on expansion (CTX-013).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Most candidates per pack.
    pub max_candidates: usize,
    /// Deepest step.
    pub max_depth: u32,
    /// Used symbols added per item shown with its body.
    pub uses_per_item: usize,
}

/// Budget policy (CTX-032, CTX-036).
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    /// Reserve per category, by [`Category::ALL`] order, as shares of the budget.
    pub reserves: [f64; 6],
    /// Value per level, by [`crate::Level::ALL`] order.
    pub levels: [f64; 4],
    /// Relevance kept per step.
    pub depth_decay: f64,
    /// Least utility for inclusion.
    pub min_utility: f64,
    /// Omitted candidates listed.
    pub overflow_entries: usize,
    /// Longest file shown in full.
    pub max_full_file_lines: u32,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Override {
    only: Option<Vec<Edge>>,
    set: Vec<(Edge, Value)>,
    add: Vec<Step>,
}

/// A parsed rule file.
#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    /// Rule-file version.
    pub version: u64,
    /// Expansion caps.
    pub limits: Limits,
    /// Inbound-use percentile above which a symbol is a hub.
    pub hub_percentile: f64,
    /// Least inbound uses of a hub.
    pub hub_min_uses: u32,
    /// Budget policy.
    pub budget: Policy,
    /// BLAKE3 of the file, 16 hex digits: recorded in every pack.
    pub hash: String,
    seed_kinds: BTreeMap<SeedKind, Vec<Step>>,
    overrides: BTreeMap<TaskClass, Override>,
    /// Category reserves per task class (CTX-076), tuned from utilisation data; a class not listed uses
    /// [`Policy::reserves`].
    pub class_reserves: BTreeMap<TaskClass, [f64; 6]>,
}

fn err(s: impl Into<String>) -> ContextError {
    ContextError::Rules(s.into())
}

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_mapping()?.get(Value::String(key.to_string()))
}

fn num(v: &Value, key: &str, default: f64) -> Result<f64, ContextError> {
    match get(v, key) {
        None => Ok(default),
        Some(x) => x
            .as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .ok_or_else(|| err(format!("`{key}` must be a non-negative number"))),
    }
}

fn int(v: &Value, key: &str, default: u64) -> Result<u64, ContextError> {
    match get(v, key) {
        None => Ok(default),
        Some(x) => x
            .as_u64()
            .ok_or_else(|| err(format!("`{key}` must be a non-negative integer"))),
    }
}

fn edge(v: &Value) -> Result<Edge, ContextError> {
    let s = v.as_str().ok_or_else(|| err("an edge name must be a string"))?;
    Edge::parse(s).ok_or_else(|| {
        err(format!(
            "unknown edge `{s}`; known: {}",
            Edge::ALL.map(Edge::name).join(", ")
        ))
    })
}

fn patch(step: &mut Step, v: &Value) -> Result<(), ContextError> {
    let m = v
        .as_mapping()
        .ok_or_else(|| err(format!("the fields of `{}` must be a mapping", step.edge.name())))?;
    for (k, _) in m {
        let k = k.as_str().unwrap_or("");
        if !matches!(k, "edge" | "depth" | "render" | "max" | "priority") {
            return Err(err(format!("unknown step field `{k}`")));
        }
    }
    step.depth = int(v, "depth", step.depth as u64)?.clamp(1, 8) as u32;
    step.max = int(v, "max", step.max as u64)?.clamp(1, 500) as usize;
    step.priority = num(v, "priority", step.priority)?.min(10.0);
    if let Some(r) = get(v, "render") {
        let s = r.as_str().unwrap_or("");
        step.render = Render::parse(s).ok_or_else(|| {
            err(format!(
                "unknown render `{s}`; known: full, elided, snippet, signature, name"
            ))
        })?;
    }
    Ok(())
}

fn step(v: &Value) -> Result<Step, ContextError> {
    let e = edge(get(v, "edge").ok_or_else(|| err("a step needs `edge`"))?)?;
    let mut s = Step {
        edge: e,
        depth: 1,
        render: Render::Signature,
        max: 8,
        priority: 0.5,
    };
    patch(&mut s, v)?;
    Ok(s)
}

fn steps(v: &Value) -> Result<Vec<Step>, ContextError> {
    v.as_sequence()
        .ok_or_else(|| err("steps must be a list"))?
        .iter()
        .map(step)
        .collect()
}

impl Rules {
    /// The compiled-in rules.
    pub fn builtin() -> Rules {
        Self::parse(DEFAULT).expect("the compiled-in expansion rules are valid")
    }

    /// Reads a rule file.
    pub fn load(path: &std::path::Path) -> Result<Rules, ContextError> {
        let text = std::fs::read_to_string(path).map_err(|e| err(format!("{}: {e}", path.display())))?;
        Self::parse(&text)
    }

    /// Parses a rule file.
    pub fn parse(text: &str) -> Result<Rules, ContextError> {
        let v: Value = serde_norway::from_str(text).map_err(|e| err(e.to_string()))?;
        let version = int(&v, "version", 0)?;
        if !VERSIONS.contains(&version) {
            return Err(err(format!(
                "version {version} is not supported; this build reads 1"
            )));
        }
        let lim = get(&v, "limits").cloned().unwrap_or(Value::Null);
        let limits = Limits {
            max_candidates: int(&lim, "max_candidates", 400)?.clamp(1, 5_000) as usize,
            max_depth: int(&lim, "max_depth", 3)?.clamp(1, 8) as u32,
            uses_per_item: int(&lim, "uses_per_item", 8)?.min(64) as usize,
        };
        let mut seed_kinds = BTreeMap::new();
        let sk = get(&v, "seed_kinds").ok_or_else(|| err("`seed_kinds` is required"))?;
        for kind in SeedKind::ALL {
            let s = match get(sk, kind.name()) {
                Some(x) => steps(x)?,
                None => Vec::new(),
            };
            seed_kinds.insert(kind, s);
        }
        if let Some(m) = sk.as_mapping() {
            for (k, _) in m {
                let k = k.as_str().unwrap_or("");
                if !SeedKind::ALL.iter().any(|s| s.name() == k) {
                    return Err(err(format!(
                        "unknown seed kind `{k}`; known: function, type, file, config, test, other"
                    )));
                }
            }
        }
        let mut overrides = BTreeMap::new();
        if let Some(m) = get(&v, "task_class_overrides").and_then(Value::as_mapping) {
            for (k, body) in m {
                let name = k.as_str().unwrap_or("");
                let class = TaskClass::parse(name)
                    .ok_or_else(|| err(format!("unknown task class `{name}`; known: T1 to T6")))?;
                let mut o = Override::default();
                for (field, val) in body
                    .as_mapping()
                    .ok_or_else(|| err("an override must be a mapping"))?
                {
                    match field.as_str().unwrap_or("") {
                        "only" => {
                            o.only = Some(
                                val.as_sequence()
                                    .ok_or_else(|| err("`only` must be a list of edges"))?
                                    .iter()
                                    .map(edge)
                                    .collect::<Result<_, _>>()?,
                            );
                        }
                        "add" => o.add = steps(val)?,
                        e => {
                            let e = edge(&Value::String(e.to_string()))?;
                            // Checked against a scratch step, so errors surface at load time.
                            patch(
                                &mut Step {
                                    edge: e,
                                    depth: 1,
                                    render: Render::Signature,
                                    max: 8,
                                    priority: 0.5,
                                },
                                val,
                            )?;
                            o.set.push((e, val.clone()));
                        }
                    }
                }
                overrides.insert(class, o);
            }
        }
        let b = get(&v, "budget").cloned().unwrap_or(Value::Null);
        let res = get(&b, "reserves").cloned().unwrap_or(Value::Null);
        let defaults = [0.45, 0.20, 0.12, 0.10, 0.08, 0.05];
        let mut reserves = [0.0; 6];
        for (i, c) in Category::ALL.iter().enumerate() {
            reserves[i] = num(&res, c.name(), defaults[i])?;
        }
        let total: f64 = reserves.iter().sum();
        if total > 1.0 + 1e-9 {
            return Err(err(format!("category reserves sum to {total:.2}, more than 1")));
        }
        // Learned budget policy (CTX-076): `reserves_by_class: { T3: { tests: 0.2, ... } }`; a category
        // not given keeps the global reserve.
        let mut class_reserves = BTreeMap::new();
        if let Some(m) = get(&b, "reserves_by_class").and_then(Value::as_mapping) {
            for (k, body) in m {
                let name = k.as_str().unwrap_or("");
                let class = TaskClass::parse(name)
                    .ok_or_else(|| err(format!("unknown task class `{name}`; known: T1 to T6")))?;
                let mut r = [0.0; 6];
                for (i, c) in Category::ALL.iter().enumerate() {
                    r[i] = num(body, c.name(), reserves[i])?;
                }
                let t: f64 = r.iter().sum();
                if t > 1.0 + 1e-9 {
                    return Err(err(format!("{name} reserves sum to {t:.2}, more than 1")));
                }
                class_reserves.insert(class, r);
            }
        }
        let lv = get(&b, "levels").cloned().unwrap_or(Value::Null);
        let levels = [
            num(&lv, "full", 1.0)?,
            num(&lv, "elided", 0.75)?,
            num(&lv, "signature", 0.4)?,
            num(&lv, "name", 0.1)?,
        ];
        if levels.windows(2).any(|w| w[0] < w[1]) {
            return Err(err("level values must not increase from full to name"));
        }
        let budget = Policy {
            reserves,
            levels,
            depth_decay: num(&b, "depth_decay", 0.7)?.min(1.0),
            min_utility: num(&b, "min_utility", 0.02)?,
            overflow_entries: int(&b, "overflow_entries", 20)?.min(200) as usize,
            max_full_file_lines: int(&b, "max_full_file_lines", 300)?.max(1) as u32,
        };
        Ok(Rules {
            version,
            limits,
            hub_percentile: num(&v, "hub_threshold_percentile", 99.5)?.min(100.0),
            hub_min_uses: int(&v, "hub_min_uses", 25)? as u32,
            budget,
            hash: blake3::hash(text.as_bytes()).to_hex()[..16].to_string(),
            seed_kinds,
            overrides,
            class_reserves,
        })
    }

    /// The budget policy for a task class: the global policy with the class's reserves, if it has any
    /// (CTX-076).
    pub fn policy(&self, class: TaskClass) -> Policy {
        let mut p = self.budget.clone();
        if let Some(r) = self.class_reserves.get(&class) {
            p.reserves = *r;
        }
        p
    }

    /// The steps for a seed kind under a task class, with depths capped by the limits.
    pub fn steps(&self, kind: SeedKind, class: TaskClass) -> Vec<Step> {
        let mut out = self.seed_kinds.get(&kind).cloned().unwrap_or_default();
        if let Some(o) = self.overrides.get(&class) {
            for (e, v) in &o.set {
                for s in out.iter_mut().filter(|s| s.edge == *e) {
                    let _ = patch(s, v);
                }
            }
            for a in &o.add {
                if !out.iter().any(|s| s.edge == a.edge) {
                    out.push(a.clone());
                }
            }
            if let Some(only) = &o.only {
                out.retain(|s| only.contains(&s.edge));
            }
        }
        for s in &mut out {
            s.depth = s.depth.min(self.limits.max_depth);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_rules_parse_and_overrides_apply() {
        let r = Rules::builtin();
        assert_eq!(r.version, 1);
        let t2 = r.steps(SeedKind::Function, TaskClass::T2);
        let calls = t2.iter().find(|s| s.edge == Edge::Calls).unwrap();
        assert_eq!((calls.depth, calls.max), (2, 12));
        assert!(t2.iter().any(|s| s.edge == Edge::DocumentedBy));
        let t3 = r.steps(SeedKind::Function, TaskClass::T3);
        let callers = t3.iter().find(|s| s.edge == Edge::CalledBy).unwrap();
        assert_eq!((callers.depth, callers.max), (3, 50));
        let t1 = r.steps(SeedKind::Function, TaskClass::T1);
        assert_eq!(t1.iter().map(|s| s.edge).collect::<Vec<_>>(), [Edge::EnclosedBy]);
        assert!((r.budget.reserves.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        assert_eq!(r.hash.len(), 16);
    }

    #[test]
    fn invalid_rules_are_refused_with_the_reason() {
        let bad = |t: &str| Rules::parse(t).unwrap_err().to_string();
        assert!(bad("version: 9\nseed_kinds: {}").contains("not supported"));
        assert!(
            bad("version: 1\nseed_kinds: { function: [ { edge: NOPE } ] }").contains("unknown edge `NOPE`")
        );
        assert!(bad("version: 1\nseed_kinds: { method: [] }").contains("unknown seed kind"));
        assert!(
            bad("version: 1\nseed_kinds: {}\ntask_class_overrides: { T9: {} }")
                .contains("unknown task class")
        );
        assert!(
            bad("version: 1\nseed_kinds: {}\nbudget: { reserves: { seeds: 0.9, tests: 0.5 } }")
                .contains("more than 1")
        );
        assert!(
            bad("version: 1\nseed_kinds: { function: [ { edge: CALLS, render: huge } ] }")
                .contains("unknown render")
        );
    }
}
