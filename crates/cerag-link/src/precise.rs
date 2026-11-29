//! Compiler-resolved occurrences and their projection onto a generation's graph.

use crate::model::{EdgeKind, NodeKind, Rule, Tier, is_type};
use crate::scip::{self, Encoding};
use crate::table::{EdgeRow, LinkTable, node_kind_code};
use cerag_facts::{FactSegment, Range, Role, SymbolKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Cache version of the SCIP translation and graph projection.
pub const PRECISE_VERSION: u32 = 2;

/// An occurrence with evidence in blob coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    /// Symbol as reported by the indexer.
    pub symbol: String,
    /// Role bits.
    pub roles: i32,
    /// Byte range.
    pub range: Range,
    /// 1-based line.
    pub line: u32,
    /// Source spelling of a definition.
    pub name: String,
}

impl Site {
    fn definition(&self) -> bool {
        self.roles & scip::role::DEFINITION != 0
    }
}

/// One verified SCIP document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    /// Repository-relative path.
    pub path: String,
    /// Git blob ID.
    pub blob: String,
    /// Pinned indexer identity.
    pub tool: String,
    /// Occurrences in the blob.
    pub sites: Vec<Site>,
    /// Declared implementation relationships.
    pub implementations: Vec<scip::Implementation>,
}

fn line_offset(line: &str, column: u32, encoding: Encoding) -> Option<usize> {
    let byte = scip::byte_column(line, column, encoding);
    let prefix = line.get(..byte)?;
    let units = match encoding {
        Encoding::Utf8 => byte,
        Encoding::Utf16 | Encoding::Unspecified => prefix.encode_utf16().count(),
        Encoding::Utf32 => prefix.chars().count(),
    };
    (units == column as usize).then_some(byte)
}

/// Verifies embedded text and translates ranges against the already verified input blob.
pub fn document(
    doc: scip::Document,
    path: String,
    blob: String,
    tool: String,
    text: &str,
    default_encoding: Encoding,
) -> Result<Document, scip::ScipError> {
    if doc.text.as_deref().is_some_and(|t| t != text) {
        return Err(scip::ScipError(
            "embedded source differs from the Git blob".into(),
        ));
    }
    let encoding = match doc.encoding {
        Encoding::Unspecified => default_encoding,
        enc => enc,
    };
    let mut offset = 0;
    let lines: Vec<_> = text
        .split('\n')
        .map(|line| {
            let start = offset;
            offset += line.len() + 1;
            (start, line.strip_suffix('\r').unwrap_or(line))
        })
        .collect();
    let position = |line: u32, col: u32| {
        let (start, text) = lines.get(line as usize)?;
        line_offset(text, col, encoding).map(|byte| start + byte)
    };
    let mut sites = Vec::new();
    for o in doc.occurrences.into_iter().filter(|o| !o.symbol.is_empty()) {
        let start = position(o.line, o.start);
        let end = position(o.end_line, o.end);
        let Some((start, end)) = start.zip(end).filter(|(s, e)| s <= e) else {
            return Err(scip::ScipError(format!(
                "invalid range in {path} at line {}",
                o.line.saturating_add(1)
            )));
        };
        let name = if o.is_definition() && end - start <= 256 {
            text[start..end].to_string()
        } else {
            String::new()
        };
        sites.push(Site {
            symbol: o.symbol,
            roles: o.roles,
            range: Range::new(start, end),
            line: o.line + 1,
            name,
        });
    }
    Ok(Document {
        path,
        blob,
        tool,
        sites,
        implementations: doc.implementations,
    })
}

fn new_node(t: &mut LinkTable, file: u32, site: &Site) -> u32 {
    let kind = match scip::kind(&site.symbol) {
        "type" => SymbolKind::Class,
        "method" => SymbolKind::Method,
        "namespace" => SymbolKind::Namespace,
        _ => SymbolKind::Variable,
    };
    let node = t.len() as u32;
    let name = if site.name.is_empty() {
        site.symbol.clone()
    } else {
        site.name.clone()
    };
    t.nodes.key.push(format!(
        "scip:{}:{}:{}",
        t.files[file as usize], site.range.start, site.symbol
    ));
    t.nodes.kind.push(node_kind_code(NodeKind::Symbol(kind)));
    t.nodes.file.push(file);
    t.nodes.qualified.push(name.clone());
    t.nodes.name.push(name);
    t.nodes.line.push(site.line);
    node
}

fn row(src: u32, dst: u32, kind: EdgeKind, file: u32, site: &Site) -> EdgeRow {
    (
        src,
        dst,
        kind,
        Tier::Exact,
        file,
        site.range.start,
        site.range.end,
        site.line,
        Rule::Scip,
    )
}

/// Merges compiler-resolved definitions and references with existing graph identities. A call
/// requires a SCIP reference and an identifier classified as a call by the syntax extractor.
pub fn merge(
    mut table: LinkTable,
    documents: &[Document],
    facts: &BTreeMap<String, FactSegment>,
) -> LinkTable {
    let mut outline: HashMap<(u32, u32), u32> = HashMap::new();
    for i in 0..table.edges.src.len() as u32 {
        let e = table.edge(i);
        if matches!(e.kind, EdgeKind::Defines | EdgeKind::Contains) {
            outline.insert((e.file, e.start), e.dst);
        }
    }
    let mut definitions = HashMap::<_, Vec<u32>>::new();
    let mut evidence = HashMap::new();
    let mut rows = Vec::new();
    let mut extractors = BTreeMap::new();
    let files: Vec<_> = documents
        .iter()
        .filter_map(|doc| {
            table
                .find(&crate::model::file_key(&doc.path))
                .map(|file| (file, doc))
        })
        .collect();
    for &(file, doc) in &files {
        extractors.insert(file, doc.tool.clone());
        for site in doc
            .sites
            .iter()
            .filter(|s| s.definition() && !scip::is_local(&s.symbol))
        {
            let node = if site.range.is_empty() && scip::kind(&site.symbol) == "namespace" {
                file
            } else {
                outline
                    .get(&(file, site.range.start))
                    .copied()
                    .filter(|&n| table.nodes.name[n as usize] == site.name)
                    .unwrap_or_else(|| new_node(&mut table, file, site))
            };
            let defs = definitions.entry(site.symbol.as_str()).or_default();
            if !defs.contains(&node) {
                defs.push(node);
            }
            evidence.insert((file, &site.symbol), site);
            if node != file {
                rows.push(row(file, node, EdgeKind::Defines, file, site));
            }
        }
    }
    for &(file, doc) in &files {
        let facts = facts.get(&doc.path);
        let by_start: HashMap<_, _> = facts
            .into_iter()
            .flat_map(|f| &f.occurrences)
            .map(|o| (o.range.start, o))
            .collect();
        for site in doc.sites.iter().filter(|s| !s.definition()) {
            let Some(targets) = definitions.get(site.symbol.as_str()) else {
                continue;
            };
            let occurrence = by_start.get(&site.range.start);
            let is_call = occurrence.is_some_and(|o| o.role == Some(Role::Call));
            let import = site.roles & scip::role::IMPORT != 0;
            let source = if import {
                file
            } else {
                occurrence
                    .and_then(|o| o.enclosing)
                    .and_then(|n| facts?.outline.get(n as usize))
                    .and_then(|s| outline.get(&(file, s.name_range.start)).copied())
                    .unwrap_or(file)
            };
            for &target in targets {
                let kind = if import {
                    EdgeKind::Imports
                } else if is_call {
                    match table.node_kind(target) {
                        NodeKind::Symbol(kind) if is_type(kind) => EdgeKind::Instantiates,
                        NodeKind::Symbol(
                            SymbolKind::Function
                            | SymbolKind::Method
                            | SymbolKind::Constructor
                            | SymbolKind::Macro
                            | SymbolKind::Test,
                        ) => EdgeKind::Calls,
                        _ => EdgeKind::References,
                    }
                } else {
                    EdgeKind::References
                };
                rows.push(row(source, target, kind, file, site));
            }
        }
        for rel in &doc.implementations {
            let Some(site) = evidence.get(&(file, &rel.symbol)) else {
                continue;
            };
            let Some(sources) = definitions.get(rel.symbol.as_str()) else {
                continue;
            };
            let Some(targets) = definitions.get(rel.target.as_str()) else {
                continue;
            };
            for &source in sources.iter().filter(|&&n| table.nodes.file[n as usize] == file) {
                let kind = match table.node_kind(source) {
                    NodeKind::Symbol(k) if is_type(k) => EdgeKind::Implements,
                    _ => EdgeKind::Overrides,
                };
                for &target in targets {
                    rows.push(row(source, target, kind, file, site));
                }
            }
        }
    }
    table.stats.symbols = (table.len() - table.files.len()) as u32;
    let mut table = table.extend_exact(rows);
    table.set_precise_extractors(extractors);
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_embedded_text_and_utf16_boundaries() {
        let mut doc = scip::Document {
            text: Some("a🚀z".into()),
            encoding: Encoding::Utf16,
            occurrences: vec![scip::Occurrence {
                symbol: "local 0".into(),
                line: 0,
                start: 3,
                end_line: 0,
                end: 4,
                roles: scip::role::DEFINITION,
            }],
            ..Default::default()
        };
        let translate = |d, text| document(d, "x".into(), "blob".into(), "tool".into(), text, Encoding::Utf8);
        assert_eq!(
            translate(doc.clone(), "a🚀z").unwrap().sites[0].range,
            Range::new(5, 6)
        );
        assert!(translate(doc.clone(), "a🚀a").is_err());
        doc.occurrences[0].start = 2;
        assert!(translate(doc, "a🚀z").is_err());
    }
}
