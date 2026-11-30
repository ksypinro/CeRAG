//! Opt-in, versioned schema, service and framework evidence.

mod plugins;
mod schema;

use crate::{GenerationKind, GenerationRecord, Index, IndexError, Result, graph};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_facts::{FactSegment, SymbolKind};
use cerag_git::Repo;
use cerag_link::model::{Rule, file_key};
use cerag_link::table::{LayerEdge, LayerNode};
use cerag_link::{EdgeKind, LinkTable, Tier};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

const INDEX: &str = "services-v2";
const CAP: u64 = 1 << 20;
const TOTAL: u64 = 64 << 20;
const ENTITY_LIMIT: usize = 50_000;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Layer {
    nodes: BTreeSet<LayerNode>,
    edges: BTreeSet<LayerEdge>,
}

impl Layer {
    fn node(&mut self, path: &str, name: &str, line: u32, kind: SymbolKind) -> Option<String> {
        if name.is_empty() || name.len() > 256 || name.contains('#') || name.chars().any(char::is_control) {
            return None;
        }
        let key = format!("cerag-entity {path}#{name}");
        self.nodes.insert(LayerNode {
            path: path.into(),
            key: key.clone(),
            name: name.into(),
            line,
            kind,
        });
        Some(key)
    }

    fn link(&mut self, from: &str, to: &str, kind: EdgeKind, tier: Tier, rule: Rule, site: &Site) {
        if from != to {
            self.edges.insert(LayerEdge {
                from: from.into(),
                to: to.into(),
                kind,
                tier,
                rule,
                path: site.path.clone(),
                start: site.start,
                end: site.end,
                line: site.line,
            });
        }
    }

    pub(crate) fn apply(self, table: LinkTable) -> LinkTable {
        let mut aliases = BTreeMap::new();
        let nodes = self
            .nodes
            .into_iter()
            .filter(|entity| {
                let known = unique(table.find_name(&entity.name).into_iter().filter(|&n| {
                    table.node_path(n) == entity.path
                        && table.nodes.qualified[n as usize] == entity.name
                        && table.node_kind(n) == cerag_link::NodeKind::Symbol(entity.kind)
                }));
                if let Some(n) = known {
                    aliases.insert(entity.key.clone(), table.nodes.key[n as usize].clone());
                }
                known.is_none()
            })
            .collect::<Vec<_>>();
        let edges = self
            .edges
            .into_iter()
            .filter_map(|mut edge| {
                if let Some(known) = aliases.get(&edge.from) {
                    edge.from.clone_from(known);
                }
                if let Some(known) = aliases.get(&edge.to) {
                    edge.to.clone_from(known);
                }
                // Existing definitions already carry their syntactic evidence.
                (edge.from != edge.to
                    && !(edge.kind == EdgeKind::Defines && aliases.values().any(|k| k == &edge.to)))
                .then_some(edge)
            })
            .collect::<Vec<_>>();
        table.with_entities(&nodes).with_layer(&edges)
    }
}

fn invalid(msg: &str) -> IndexError {
    IndexError::Corrupt(msg.into())
}

pub(crate) fn load<S: SegmentStore>(store: &S, generation: &GenerationRecord) -> Result<Option<Layer>> {
    let Some(keys) = generation.indexes.get(INDEX) else {
        return Ok(None);
    };
    let key = keys
        .first()
        .and_then(|h| SegmentKey::from_hex(h))
        .ok_or_else(|| invalid("invalid service layer key"))?;
    store
        .get(&key)?
        .ok_or_else(|| invalid("missing service layer"))
        .map(Some)
}

#[derive(Clone)]
struct Site {
    path: String,
    start: u32,
    end: u32,
    line: u32,
}

impl Site {
    fn line(path: &str, line: u32) -> Self {
        Self {
            path: path.into(),
            start: 0,
            end: 0,
            line,
        }
    }
}

struct Code<'a> {
    path: &'a str,
    text: &'a str,
    facts: &'a FactSegment,
    table: &'a LinkTable,
    definitions: BTreeMap<u32, u32>,
    lines: Vec<usize>,
}

impl<'a> Code<'a> {
    fn new(path: &'a str, text: &'a str, facts: &'a FactSegment, table: &'a LinkTable) -> Option<Self> {
        let file = table.find(&file_key(path))?;
        let mut pending = vec![file];
        let mut definitions = BTreeMap::new();
        while let Some(n) = pending.pop() {
            for e in table
                .out_edges_with_hidden(n, true)
                .filter(|e| e.tier != Tier::Exact && matches!(e.kind, EdgeKind::Defines | EdgeKind::Contains))
            {
                if definitions.insert(e.start, e.dst).is_none() {
                    pending.push(e.dst);
                }
            }
        }
        let lines = std::iter::once(0)
            .chain(
                text.bytes()
                    .enumerate()
                    .filter_map(|(i, b)| (b == b'\n').then_some(i + 1)),
            )
            .collect();
        Some(Self {
            path,
            text,
            facts,
            table,
            definitions,
            lines,
        })
    }

    fn site(&self, start: usize, end: usize) -> Site {
        Site {
            path: self.path.into(),
            start: start as u32,
            end: end as u32,
            line: self.lines.partition_point(|&p| p <= start) as u32,
        }
    }

    fn key(&self, n: u32) -> &str {
        &self.table.nodes.key[n as usize]
    }

    fn named(&self, name: &str) -> Option<&str> {
        let mut matches = self
            .definitions
            .values()
            .filter(|&&n| self.table.nodes.name[n as usize] == name);
        let node = *matches.next()?;
        matches.next().is_none().then(|| self.key(node))
    }

    fn named_at(&self, at: regex::Match<'_>) -> Option<&str> {
        let (offset, node) = unique(
            self.definitions
                .iter()
                .filter(|&(_, &n)| self.table.nodes.name[n as usize] == at.as_str()),
        )?;
        plugins::matches_binding(self.facts, at, |b| b == *offset as usize).then(|| self.key(*node))
    }

    fn following(&self, end: usize) -> Option<&str> {
        let (at, node) = self.definitions.range(end as u32..).next()?;
        (*at as usize - end < 400).then(|| self.key(*node))
    }

    fn enclosing(&self, at: usize) -> String {
        self.facts
            .outline
            .iter()
            .filter(|s| s.body_range.start <= at as u32 && (at as u32) < s.body_range.end)
            .min_by_key(|s| s.body_range.len())
            .and_then(|s| self.definitions.get(&s.name_range.start))
            .map_or_else(|| file_key(self.path), |&n| self.key(n).into())
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Signature {
    Http(String, String),
    Topic(String),
}

struct Endpoint {
    signature: Signature,
    symbol: String,
    site: Site,
    server: bool,
}

#[derive(Default)]
struct Extracted {
    layer: Layer,
    schemas: Vec<(String, schema::Entity, String)>,
    endpoints: Vec<Endpoint>,
    tables: Vec<(String, String)>,
    table_users: Vec<(String, String, Site)>,
    bindings: Vec<(String, String, Site)>,
    flags: Vec<(String, String, Site)>,
    fixtures: Vec<(String, String, String)>,
    test_params: Vec<(String, Vec<String>, Site)>,
    mocks: Vec<(String, String, Site)>,
}

static CLIENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"\b(?P<receiver>requests|axios|http)\.(?P<verb>get|post|put|delete|patch|Get|Post)\(\s*["'](?P<url>[^"'\n]+)["']|\b(?P<fetch_fn>fetch)\(\s*["'](?P<fetch>[^"'\n]+)["']\s*\)"#
).unwrap()
});
static TOPICS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"\b(?P<broker>\w+)\.(?P<action>publish|subscribe|Publish|Subscribe)\(\s*["'](?P<topic>[^"'\n]+)["'](?:\s*,\s*(?P<handler>\w+))?"#
).unwrap()
});
static TABLES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bcreate\s+table\s+(?:if\s+not\s+exists\s+)?["`]?([a-z_][a-z0-9_.]*)"#).unwrap()
});
static TABLE_USES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)(?:__tablename__\s*=\s*|@(?:Table|Entity)\(\s*(?:name\s*=\s*)?)["'](?P<model>[a-z_][a-z0-9_.]*)["']|["'`](?:SELECT\b[^"'`\n]*?\bFROM|INSERT\s+INTO|UPDATE|DELETE\s+FROM)\s+(?P<query>[a-z_][a-z0-9_.]*)"#
).unwrap()
});
static RPC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"\b(?:Register(?P<server>[A-Z]\w*)Server|New(?P<client>[A-Z]\w*)Client|(?P<stub>[A-Z]\w*)Stub)\s*\("#
).unwrap()
});
static FFI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?m)^\s*(?:extern\s+)?(?:[A-Za-z_]\w*\s+)+(?P<c>\w+)\([^;{}\n]*\)\s*;|\bfn\s+(?P<rust>\w+)\([^;{}\n]*\)[^;{}\n]*;"#
).unwrap()
});
static SURFACES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\s*@(?:Scheduled\(|\w+\.task\(|\w+\.command\(|\w+\.field\b).*$"#).unwrap()
});
static RESOLVERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)\b(?P<root>Query|Mutation|Subscription)\s*:\s*\{(?P<body>[^{}]{1,2048})\}"#).unwrap()
});
static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\b(\w+)\s*:\s*(\w+)"#).unwrap());
static FLAGS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"\b(?:flag_enabled|is_enabled|isEnabled|feature_enabled|getenv|LookupEnv|Getenv|env::var)\(\s*["']([^"'\n]+)["']|\bprocess\.env\.([A-Z][A-Z_0-9]*)"#
).unwrap()
});
static FIXTURE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)^\s*@(?:pytest\.)?fixture(?:\([^\n]*\))?[^\S\n]*$"#).unwrap());
static MOCKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:mock\.patch|unittest\.mock\.patch|jest\.mock)\(\s*["']([^"'\n]+)["']"#).unwrap()
});

fn http_path(url: &str) -> Option<&str> {
    let path = if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "http" | "https") {
            return None;
        }
        &rest[rest.find('/')?..]
    } else {
        url
    };
    let path = path.split(['?', '#']).next()?;
    path.starts_with('/').then_some(path)
}

static BROKER_PARAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?P<name>\w+)\s*(?::\s*|\s+\*?)nats\.(?:Conn|Client)\b").unwrap());

fn known_broker(c: &Code<'_>, receiver: regex::Match<'_>) -> bool {
    // The literal topic rule currently recognizes typed NATS parameters.
    BROKER_PARAM.captures_iter(c.text).any(|m| {
        m.name("name").is_some_and(|name| {
            name.as_str() == receiver.as_str()
                && plugins::occurrence(c.facts, name).is_some()
                && plugins::matches_binding(c.facts, receiver, |offset| offset == name.start())
                && c.facts.outline.iter().any(|s| {
                    s.body_range.start as usize <= name.start()
                        && receiver.end() < s.body_range.end as usize
                        && name.start() < receiver.start()
                })
        })
    }) && c.facts.imports.iter().any(|i| {
        matches!(i.specifier.as_str(), "nats" | "github.com/nats-io/nats.go")
            && i.alias.as_deref().unwrap_or("nats") == "nats"
    })
}

impl Extracted {
    fn source(&mut self, c: &Code<'_>) {
        let file = file_key(c.path);
        for plugin in plugins::PLUGINS.iter() {
            for registration in plugin.registrations(c.path, c.text, c.facts) {
                let Some(handler) = registration
                    .handler
                    .map_or_else(|| c.following(registration.end), |h| c.named_at(h))
                else {
                    continue;
                };
                let site = c.site(registration.at, registration.end);
                let name = format!("{} {}", registration.method, registration.path);
                if let Some(route) = self.layer.node(c.path, &name, site.line, SymbolKind::Route) {
                    self.layer.link(
                        &file,
                        &route,
                        EdgeKind::Defines,
                        Tier::Resolved,
                        registration.rule,
                        &site,
                    );
                    self.layer.link(
                        &route,
                        handler,
                        EdgeKind::Service,
                        Tier::Resolved,
                        registration.rule,
                        &site,
                    );
                    self.endpoints.push(Endpoint {
                        signature: Signature::Http(registration.method, registration.path),
                        symbol: handler.into(),
                        site,
                        server: true,
                    });
                }
            }
        }
        for m in CLIENT.captures_iter(c.text).take(1000) {
            let known = if let Some(receiver) = m.name("receiver") {
                let module = if receiver.as_str() == "http" {
                    "net/http"
                } else {
                    receiver.as_str()
                };
                plugins::imported(c.facts, receiver, module, receiver.as_str())
                    && m.name("verb")
                        .is_some_and(|at| plugins::occurrence(c.facts, at).is_some())
            } else {
                matches!(
                    c.path.rsplit('.').next(),
                    Some("js" | "ts" | "mjs" | "cjs" | "jsx" | "tsx")
                ) && m
                    .name("fetch_fn")
                    .is_some_and(|at| plugins::matches_binding(c.facts, at, |_| false))
            };
            if !known {
                continue;
            }
            let Some(path) = m
                .name("url")
                .or_else(|| m.name("fetch"))
                .and_then(|u| http_path(u.as_str()))
            else {
                continue;
            };
            let at = m.get(0).unwrap();
            self.endpoints.push(Endpoint {
                signature: Signature::Http(
                    m.name("verb")
                        .map_or("GET".into(), |m| m.as_str().to_ascii_uppercase()),
                    path.into(),
                ),
                symbol: c.enclosing(at.start()),
                site: c.site(at.start(), at.end()),
                server: false,
            });
        }
        if ["nats", "redis", "kafka", "paho"]
            .iter()
            .any(|module| c.text.contains(module))
        {
            for m in TOPICS.captures_iter(c.text).take(1000) {
                if !m
                    .name("action")
                    .is_some_and(|at| plugins::occurrence(c.facts, at).is_some())
                    || !m.name("broker").is_some_and(|at| known_broker(c, at))
                {
                    continue;
                }
                let at = m.get(0).unwrap();
                let site = c.site(at.start(), at.end());
                let server = m["action"].eq_ignore_ascii_case("subscribe");
                let symbol = if server {
                    m.name("handler").and_then(|h| c.named_at(h)).map(String::from)
                } else {
                    None
                }
                .unwrap_or_else(|| c.enclosing(at.start()));
                let topic = m["topic"].to_string();
                if let Some(node) = self.layer.node(
                    c.path,
                    &format!("{} {topic}", m["action"].to_ascii_lowercase()),
                    site.line,
                    SymbolKind::Route,
                ) {
                    self.layer.link(
                        &node,
                        &symbol,
                        EdgeKind::Service,
                        Tier::Inferred,
                        Rule::Surface,
                        &site,
                    );
                    self.endpoints.push(Endpoint {
                        signature: Signature::Topic(topic),
                        symbol,
                        site,
                        server,
                    });
                }
            }
        }
        self.named_relationships(c);
    }

    fn named_relationships(&mut self, c: &Code<'_>) {
        let file = file_key(c.path);
        let site_match = |m: regex::Match<'_>| c.site(m.start(), m.end());
        for m in TABLE_USES.captures_iter(c.text).take(1000) {
            let name = m.name("model").or_else(|| m.name("query")).unwrap();
            let at = m.get(0).unwrap();
            self.table_users.push((
                name.as_str().to_ascii_lowercase(),
                c.enclosing(at.start()),
                site_match(at),
            ));
        }
        if c.text.contains("grpc") || c.text.contains("_pb2") || c.path.ends_with(".pb.go") {
            for m in RPC.captures_iter(c.text).take(1000) {
                let service = m
                    .name("server")
                    .or_else(|| m.name("client"))
                    .or_else(|| m.name("stub"))
                    .unwrap();
                let at = m.get(0).unwrap();
                self.bindings.push((
                    format!("rpc:{}", service.as_str()),
                    c.enclosing(at.start()),
                    site_match(at),
                ));
            }
        }
        if matches!(c.path.rsplit('.').next(), Some("h" | "hpp"))
            || c.path.ends_with(".rs") && c.text.contains("extern \"C\"")
        {
            for m in FFI.captures_iter(c.text).take(100) {
                let name = m.name("c").or_else(|| m.name("rust")).unwrap();
                let at = m.get(0).unwrap();
                self.bindings
                    .push((format!("ffi:{}", name.as_str()), file.clone(), site_match(at)));
            }
        }
        for m in RESOLVERS.captures_iter(c.text).take(100) {
            let site = site_match(m.get(0).unwrap());
            for field in FIELD.captures_iter(&m["body"]) {
                if let Some(target) = c.named(&field[2]) {
                    self.bindings.push((
                        format!("field:{}.{}", &m["root"], &field[1]),
                        target.into(),
                        site.clone(),
                    ));
                }
            }
        }
        for m in SURFACES.find_iter(c.text).take(100) {
            if let Some(target) = c.following(m.end()) {
                let site = site_match(m);
                let kind = if m.as_str().contains("command") {
                    "cli"
                } else if m.as_str().contains("field") {
                    "resolver"
                } else {
                    "scheduled"
                };
                let name = format!("{kind} {}", target.rsplit(' ').next().unwrap_or(target));
                if let Some(node) = self.layer.node(c.path, &name, site.line, SymbolKind::Route) {
                    self.layer.link(
                        &file,
                        &node,
                        EdgeKind::Defines,
                        Tier::Inferred,
                        Rule::Surface,
                        &site,
                    );
                    self.layer.link(
                        &node,
                        target,
                        EdgeKind::Service,
                        Tier::Inferred,
                        Rule::Surface,
                        &site,
                    );
                }
            }
        }
        if c.path.ends_with(".rs")
            && c.text.contains("clap")
            && let Some(main) = c.named("main")
        {
            let site = Site::line(c.path, 1);
            if let Some(node) = self.layer.node(c.path, "cli main", 1, SymbolKind::Route) {
                self.layer.link(
                    &node,
                    main,
                    EdgeKind::Service,
                    Tier::Inferred,
                    Rule::Surface,
                    &site,
                );
            }
        }
        for m in FLAGS.captures_iter(c.text).take(1000) {
            let name = m.get(1).or_else(|| m.get(2)).unwrap();
            let at = m.get(0).unwrap();
            self.flags
                .push((name.as_str().into(), c.enclosing(at.start()), site_match(at)));
        }
        if c.path.ends_with(".py") {
            for m in FIXTURE.find_iter(c.text).take(100) {
                if let Some(target) = c.following(m.end())
                    && let Some(n) = c.table.find(target)
                {
                    self.fixtures.push((
                        c.table.nodes.name[n as usize].clone(),
                        target.into(),
                        c.path.into(),
                    ));
                }
            }
            for sym in &c.facts.outline {
                let Some(&n) = c
                    .definitions
                    .get(&sym.name_range.start)
                    .filter(|&&n| c.table.tests.is_case(n))
                else {
                    continue;
                };
                if let Some((_, sig)) = sym.signature.split_once('(')
                    && let Some((params, _)) = sig.split_once(')')
                {
                    let params = params
                        .split(',')
                        .map(|s| s.split([':', '=']).next().unwrap_or_default().trim().to_string())
                        .collect();
                    self.test_params.push((
                        c.key(n).into(),
                        params,
                        c.site(sym.name_range.start as usize, sym.name_range.end as usize),
                    ));
                }
            }
        }
        for m in MOCKS.captures_iter(c.text).take(100) {
            let at = m.get(0).unwrap();
            self.mocks
                .push((m[1].into(), c.enclosing(at.start()), site_match(at)));
        }
    }

    fn schema(&mut self, path: &str, text: &str) {
        for entity in schema::parse(path, text).into_iter().take(2000) {
            if let Some(key) = self
                .layer
                .node(path, &entity.name, entity.line, SymbolKind::Schema)
            {
                self.layer.link(
                    &file_key(path),
                    &key,
                    EdgeKind::Defines,
                    Tier::Resolved,
                    Rule::SchemaEntity,
                    &Site::line(path, entity.line),
                );
                self.schemas.push((path.to_string(), entity, key));
            }
        }
        if path.ends_with(".sql") {
            for m in TABLES.captures_iter(text).take(1000) {
                let at = m.get(0).unwrap();
                let line = text[..at.start()].bytes().filter(|&b| b == b'\n').count() as u32 + 1;
                let name = &m[1];
                if let Some(key) = self.layer.node(path, name, line, SymbolKind::Table) {
                    self.layer.link(
                        &file_key(path),
                        &key,
                        EdgeKind::Defines,
                        Tier::Resolved,
                        Rule::TableName,
                        &Site::line(path, line),
                    );
                    self.tables.push((name.to_ascii_lowercase(), key));
                }
            }
        }
    }
}

fn unique<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

fn symbol(table: &LinkTable, id: &str) -> Option<String> {
    let (p, q) = id.split_once('#')?;
    unique(
        table
            .nodes
            .qualified
            .iter()
            .enumerate()
            .filter(|(n, s)| s.as_str() == q && table.node_path(*n as u32) == p)
            .map(|(n, _)| table.nodes.key[n].clone()),
    )
}

impl Extracted {
    fn connect(&mut self, table: &LinkTable) {
        let mut bound = BTreeSet::new();
        for (path, entity, key) in &self.schemas {
            let site = Site::line(path, entity.line);
            let handler = unique(
                entity
                    .bindings
                    .iter()
                    .filter(|(_, server)| *server)
                    .filter_map(|(id, _)| symbol(table, id)),
            );
            let signature = match &entity.kind {
                schema::Kind::Http { method, path } => Some(Signature::Http(method.clone(), path.clone())),
                _ => None,
            };
            let corroborated_handler = handler.as_deref().filter(|name| {
                signature.as_ref().is_some_and(|sig| {
                    let candidates: BTreeSet<_> = self
                        .endpoints
                        .iter()
                        .filter(|e| e.server && &e.signature == sig)
                        .map(|e| e.symbol.as_str())
                        .collect();
                    candidates.len() == 1 && candidates.contains(name)
                })
            });
            for (id, server) in &entity.bindings {
                let Some(node) = symbol(table, id) else { continue };
                let (from, to) = if *server { (key, &node) } else { (&node, key) };
                self.layer.link(
                    from,
                    to,
                    EdgeKind::Service,
                    Tier::Inferred,
                    Rule::SchemaDeclaration,
                    &site,
                );
                if !server && let Some(handler) = &handler {
                    let mut matched = false;
                    if corroborated_handler.is_some()
                        && let Some(sig) = &signature
                    {
                        for e in self
                            .endpoints
                            .iter()
                            .filter(|e| !e.server && e.symbol == node && &e.signature == sig)
                        {
                            self.layer.link(
                                &node,
                                handler,
                                EdgeKind::Service,
                                Tier::Resolved,
                                Rule::SchemaIdentity,
                                &e.site,
                            );
                            bound.insert((e.site.path.clone(), e.site.start, sig.clone()));
                            matched = true;
                        }
                    }
                    if !matched {
                        self.layer.link(
                            &node,
                            handler,
                            EdgeKind::Service,
                            Tier::Inferred,
                            Rule::SchemaDeclaration,
                            &site,
                        );
                    }
                }
            }
            if let schema::Kind::Rpc { request, response } = &entity.kind {
                for type_ in [request, response] {
                    if let Some((_, _, target)) = unique(self.schemas.iter().filter(|(p, e, _)| {
                        p == path
                            && &e.name == type_
                            && matches!(e.kind, schema::Kind::Message | schema::Kind::Type)
                    })) {
                        self.layer.link(
                            key,
                            target,
                            EdgeKind::Binding,
                            Tier::Resolved,
                            Rule::SchemaIdentity,
                            &site,
                        );
                    }
                }
            }
        }
        let mut servers: BTreeMap<_, BTreeMap<&str, &Site>> = BTreeMap::new();
        for e in self.endpoints.iter().filter(|e| e.server) {
            servers
                .entry(&e.signature)
                .or_default()
                .insert(&e.symbol, &e.site);
        }
        for e in self.endpoints.iter().filter(|e| {
            !e.server && !bound.contains(&(e.site.path.clone(), e.site.start, e.signature.clone()))
        }) {
            let direct = servers.get(&e.signature);
            let wildcard = match &e.signature {
                Signature::Http(_, path) => servers.get(&Signature::Http("*".into(), path.clone())),
                _ => None,
            };
            let targets: BTreeSet<_> = direct
                .into_iter()
                .chain(wildcard)
                .flat_map(|s| s.keys().copied())
                .collect();
            let rule = match e.signature {
                Signature::Http(..) => Rule::RouteString,
                Signature::Topic(..) => Rule::TopicString,
            };
            if targets.len() == 1 {
                self.layer.link(
                    &e.symbol,
                    targets.first().unwrap(),
                    EdgeKind::Service,
                    Tier::Inferred,
                    rule,
                    &e.site,
                );
            }
        }
        for (name, user, site) in &self.table_users {
            if let Some((_, target)) = unique(self.tables.iter().filter(|(n, _)| n == name)) {
                self.layer.link(
                    user,
                    target,
                    EdgeKind::DataStore,
                    Tier::Inferred,
                    Rule::TableName,
                    site,
                );
            }
        }
        for (binding, from, site) in &self.bindings {
            let (kind, name) = binding.split_once(':').unwrap();
            if kind == "ffi" {
                let target = unique(
                    table
                        .nodes
                        .name
                        .iter()
                        .enumerate()
                        .filter(|(n, nm)| {
                            nm.as_str() == name
                                && [".c", ".cpp"]
                                    .iter()
                                    .any(|ext| table.node_path(*n as u32).ends_with(ext))
                        })
                        .map(|(n, _)| &table.nodes.key[n]),
                );
                if let Some(to) = target {
                    self.layer.link(
                        from,
                        to,
                        EdgeKind::Binding,
                        Tier::Inferred,
                        Rule::ForeignBinding,
                        site,
                    );
                }
            } else {
                for (_, ent, to) in &self.schemas {
                    if kind == "field" && matches!(ent.kind, schema::Kind::Field) && ent.name == name
                        || kind == "rpc"
                            && matches!(ent.kind, schema::Kind::Rpc { .. })
                            && ent.name.rsplit('.').nth(1) == Some(name)
                    {
                        self.layer.link(
                            from,
                            to,
                            EdgeKind::Binding,
                            Tier::Inferred,
                            Rule::ForeignBinding,
                            site,
                        );
                    }
                }
            }
        }
        self.config(table);
        self.test_support(table);
    }

    fn config(&mut self, table: &LinkTable) {
        let mut keys = BTreeMap::new();
        for config in &table.projects.config_keys {
            if let Some(key) = self
                .layer
                .node(&config.file, &config.key, config.line, SymbolKind::ConfigKey)
            {
                keys.entry(config.key.clone())
                    .or_insert_with(Vec::new)
                    .push((config.file.clone(), key));
            }
        }
        for name in table.flags.keys() {
            if let Some(key) = self
                .layer
                .node(cerag_core::config::FILE_NAME, name, 1, SymbolKind::ConfigKey)
            {
                keys.entry(name.clone())
                    .or_insert_with(Vec::new)
                    .push((cerag_core::config::FILE_NAME.into(), key));
            }
        }
        let mut reads = self.flags.clone();
        reads.extend(table.configures.iter().map(|r| {
            (
                r.key.clone(),
                table.nodes.key[r.node as usize].clone(),
                Site::line(&table.files[r.file as usize], r.line),
            )
        }));
        let mut external = BTreeMap::new();
        for (name, reader, site) in reads {
            let from = if let Some(candidates) = keys.get(&name) {
                if candidates.len() == 1 {
                    Some(candidates[0].1.clone())
                } else {
                    let owner = table.projects.project_of(&site.path);
                    unique(
                        candidates
                            .iter()
                            .filter(|(p, _)| owner.is_some() && table.projects.project_of(p) == owner),
                    )
                    .map(|(_, k)| k.clone())
                }
            } else {
                external
                    .entry(name.clone())
                    .or_insert_with(|| {
                        self.layer
                            .node(&site.path, &name, site.line, SymbolKind::ConfigKey)
                    })
                    .clone()
            };
            if let Some(from) = from {
                self.layer.link(
                    &from,
                    &reader,
                    EdgeKind::Configures,
                    Tier::Inferred,
                    Rule::ConfigRead,
                    &site,
                );
            }
        }
    }

    fn test_support(&mut self, table: &LinkTable) {
        for (test, params, site) in &self.test_params {
            for param in params {
                let mut candidates: Vec<_> = self
                    .fixtures
                    .iter()
                    .filter(|(name, _, path)| {
                        name == param
                            && (path == &site.path
                                || path.ends_with("conftest.py")
                                    && site
                                        .path
                                        .starts_with(path.strip_suffix("conftest.py").unwrap_or(path)))
                    })
                    .collect();
                candidates.sort_by_key(|(_, _, p)| std::cmp::Reverse((p == &site.path, p.len())));
                if let Some((_, fixture, _)) = candidates.first() {
                    self.layer.link(
                        test,
                        fixture,
                        EdgeKind::TestSupport,
                        Tier::Inferred,
                        Rule::Fixture,
                        site,
                    );
                }
            }
        }
        for (name, caller, site) in &self.mocks {
            let target = if let Some(path) = name.strip_prefix("./") {
                let parent = site.path.rsplit_once('/').map_or("", |(p, _)| p);
                let path = if parent.is_empty() {
                    path.into()
                } else {
                    format!("{parent}/{path}")
                };
                unique(
                    ["", ".js", ".ts", ".mjs"]
                        .into_iter()
                        .map(|ext| file_key(&format!("{path}{ext}")))
                        .filter(|k| table.find(k).is_some()),
                )
            } else {
                name.rsplit_once('.').and_then(|(module, sym)| {
                    symbol(table, &format!("{}.py#{sym}", module.replace('.', "/")))
                })
            };
            if let Some(target) = target {
                self.layer.link(
                    caller,
                    &target,
                    EdgeKind::TestSupport,
                    Tier::Inferred,
                    Rule::Mock,
                    site,
                );
            }
        }
        for &test in &table.tests.cases {
            for e in table
                .out_edges(test)
                .filter(|e| e.kind == EdgeKind::Calls && e.tier >= Tier::Resolved)
            {
                if table.tests.is_test_file(table.nodes.file[e.dst as usize]) && !table.tests.is_case(e.dst) {
                    self.layer.link(
                        &table.nodes.key[e.src as usize],
                        &table.nodes.key[e.dst as usize],
                        EdgeKind::TestSupport,
                        e.tier,
                        Rule::TestHelper,
                        &Site {
                            path: table.files[e.file as usize].clone(),
                            line: e.line,
                            start: e.start,
                            end: e.end,
                        },
                    );
                }
            }
        }
    }
}

/// Extracts and attaches service evidence to a committed generation.
pub fn publish(
    index: &Index,
    repo: &Repo,
    base: &GenerationRecord,
    reference: &str,
) -> Result<GenerationRecord> {
    if base.kind != GenerationKind::Base {
        return Err(invalid("service evidence requires a committed generation"));
    }
    let table = graph::load_base(&index.store, base)?.ok_or_else(|| invalid("missing base graph"))?;
    let mut found = Extracted::default();
    let mut bytes = 0;
    for (path, file) in index.files(&base.id)? {
        if !crate::precise::eligible(&file)
            || file.size > CAP
            || file.class_flags & cerag_classify::class::UNSCANNED != 0
        {
            continue;
        }
        let suffix = path.rsplit('.').next().unwrap_or_default();
        if !matches!(
            suffix,
            "py" | "js"
                | "mjs"
                | "cjs"
                | "ts"
                | "tsx"
                | "java"
                | "go"
                | "rs"
                | "proto"
                | "graphql"
                | "graphqls"
                | "gql"
                | "yaml"
                | "yml"
                | "json"
                | "h"
                | "hpp"
                | "sql"
        ) {
            continue;
        }
        bytes += file.size;
        if bytes > TOTAL {
            return Err(invalid("service extraction exceeds the source byte limit"));
        }
        let raw = repo.read_blob(&file.blob_oid, CAP)?;
        let (_, Some(text)) = cerag_classify::scan::decode(&raw) else {
            continue;
        };
        found.schema(&path, &text);
        if let Some(facts) = crate::precise::facts(&index.store, &file)?
            && let Some(code) = Code::new(&path, &text, &facts, &table)
        {
            found.source(&code);
        }
        if found.layer.nodes.len() > ENTITY_LIMIT {
            return Err(invalid("too many service entities"));
        }
    }
    found.connect(&table);
    if found.layer.nodes.len() > ENTITY_LIMIT || found.layer.edges.len() > ENTITY_LIMIT * 4 {
        return Err(invalid("too many service entities or edges"));
    }
    if found.layer.nodes.is_empty() && found.layer.edges.is_empty() {
        return Ok(base.clone());
    }
    graph::attach(
        index,
        base,
        reference,
        INDEX,
        "cerag services layer v2",
        &found.layer,
    )
}
