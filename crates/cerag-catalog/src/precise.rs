//! Project-scoped input keys and immutable precise layers (BP-46).

use crate::manifest::{FileMode, FileRecord};
use crate::{CatalogStore, GenerationKind, GenerationRecord, IndexError, Result, graph};
use cerag_cas::{SegmentKey, SegmentStore, payload};
use cerag_facts::{FactSegment, SymbolKind};
use cerag_git::Repo;
use cerag_link::precise::{self, Document};
use cerag_link::{LinkTable, scip};
use cerag_projects::{Family, ProjectGraph};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;

/// Generation index containing the precise graph and its inputs.
pub const INDEX: &str = "precise";

const VERSION_KEY: &str = "precise_translation";

const SOURCE_CAP: u64 = 16 << 20;

/// Stable reasons a project produced no precise facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// No matching configured tool is available.
    Unavailable,
    /// The build environment does not have a validation that applies.
    BuildNotValidated,
    /// The indexer ran out of time.
    Timeout,
    /// The indexer or sandbox exited unsuccessfully.
    Crash,
    /// The output was missing, malformed, too large or inconsistent with the commit.
    InvalidOutput,
}

/// One project's immutable cached result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectResult {
    /// Pinned tool identity.
    pub tool: String,
    /// The keys of the translated documents.
    pub documents: Vec<SegmentKey>,
}

/// The project closures for a committed generation, in graph project order.
pub struct Inputs {
    own: Vec<String>,
    api: Vec<String>,
    direct: Vec<Vec<u32>>,
}

fn digest<T: Serialize>(domain: &str, value: &T) -> Result<String> {
    Ok(SegmentKey::of_content(domain, &payload(value)?).to_hex())
}

/// Reads the existing parser facts for a file.
pub fn facts<S: SegmentStore>(store: &S, rec: &FileRecord) -> Result<Option<FactSegment>> {
    match rec
        .segments
        .iter()
        .find(|(n, _)| n == crate::ingest::FACTS_SEGMENT)
    {
        Some((_, key)) => Ok(store.get(key)?),
        None => Ok(None),
    }
}

// The outline omits some Rust items and truncates signatures. Use the cutoff only
// for files fully accounted for by ordinary functions with complete headers.
fn rust_api<'a>(text: &str, facts: &'a FactSegment) -> Option<Vec<&'a str>> {
    let status = &facts.parse_status;
    if status.error_count != 0 || status.incomplete.is_some() || status.depth_truncated {
        return None;
    }
    let mut end = 0;
    let mut headers = Vec::new();
    for symbol in &facts.outline {
        let start = symbol.body_range.start as usize;
        let finish = symbol.body_range.end as usize;
        let gap = text.get(end..start)?.trim();
        let source = text.get(start..finish)?;
        end = finish;
        if symbol.parent.is_some()
            || symbol.signature.chars().count() >= 240
            || source.contains("#[")
            || source.contains("macro")
        {
            return None;
        }
        if symbol.kind == SymbolKind::Test && gap == "#[test]" {
            continue;
        }
        if symbol.kind != SymbolKind::Function || !gap.is_empty() || source.contains('!') {
            return None;
        }
        let signature = symbol.signature.as_str();
        let (header, _) = source.split_once('{')?;
        // Match the captured signature so a brace inside a generic or an attribute
        // cannot silently truncate the declaration.
        if header.len() >= 2048 || header.split_whitespace().collect::<Vec<_>>().join(" ") != signature {
            return None;
        }
        if signature.starts_with("pub fn ")
            && !signature
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| w == "impl")
        {
            headers.push(signature);
        } else if !signature.starts_with("fn ") {
            return None;
        }
    }
    text.get(end..)?.trim().is_empty().then_some(headers)
}

fn resolution_config(path: &str) -> Option<(&str, Family)> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    match name {
        name if name == "jsconfig.json" || name.starts_with("tsconfig") && name.ends_with(".json") => {
            Some((dir, Family::Js))
        }
        "pyrightconfig.json" | "pyproject.toml" => Some((dir, Family::Python)),
        "rust-toolchain" | "rust-toolchain.toml" => Some((dir, Family::Rust)),
        "config" | "config.toml" => {
            let dir = if dir == ".cargo" {
                ""
            } else {
                dir.strip_suffix("/.cargo")?
            };
            Some((dir, Family::Rust))
        }
        _ => None,
    }
}

fn is_ancestor(dir: &str, project: &str) -> bool {
    dir.is_empty()
        || dir == project
        || project
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl Inputs {
    /// Hashes the files a project owns, its workspace manifests and lockfiles, and its exported
    /// signatures separately. Dependency walks use full inputs when the export digest is incomplete.
    pub fn new<S: SegmentStore>(
        repo: &Repo,
        store: &S,
        graph: &ProjectGraph,
        files: &BTreeMap<String, FileRecord>,
    ) -> Result<Self> {
        let n = graph.projects.len();
        let mut own = vec![Vec::new(); n];
        let mut api = vec![Vec::new(); n];
        let mut direct = vec![Vec::new(); n];
        let mut trusted: Vec<_> = graph.projects.iter().map(|p| p.family == Family::Rust).collect();
        for (path, rec) in files {
            if let Some(i) = graph.project_of(path).map(|i| i as usize) {
                own[i].push((path.as_str(), rec.blob_oid.as_str(), rec.class_flags));
                if trusted[i] && path.ends_with(".rs") {
                    // Build scripts can change the generated interface through their bodies.
                    if !path.ends_with("/build.rs")
                        && path != "build.rs"
                        && eligible(rec)
                        && let Some(facts) = facts(store, rec)?
                        && let Ok(text) = String::from_utf8(repo.read_blob(&rec.blob_oid, SOURCE_CAP)?)
                        && let Some(headers) = rust_api(&text, &facts)
                    {
                        api[i].extend(headers.into_iter().map(|h| (path.as_str(), h.to_string())));
                    } else {
                        trusted[i] = false;
                    }
                } else {
                    api[i].push((path.as_str(), rec.blob_oid.clone()));
                }
            }
            if let Some((dir, family)) = resolution_config(path) {
                for (i, project) in graph.projects.iter().enumerate() {
                    if project.family == family && is_ancestor(dir, &project.root) {
                        own[i].push((path.as_str(), rec.blob_oid.as_str(), rec.class_flags));
                        api[i].push((path.as_str(), rec.blob_oid.clone()));
                    }
                }
            }
        }
        let mut own_digests = Vec::new();
        let mut api_digests = Vec::new();
        for (i, project) in graph.projects.iter().enumerate() {
            let mut root = Some(i as u32);
            let mut seen = BTreeSet::new();
            while let Some(id) = root.filter(|id| seen.insert(*id)) {
                let p = &graph.projects[id as usize];
                for path in
                    std::iter::once(&p.manifest).chain(graph.lockfiles.iter().filter_map(|(path, family)| {
                        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
                        (*family == project.family && dir == p.root).then_some(path)
                    }))
                {
                    if let Some(rec) = files.get(path) {
                        own[i].push((path, &rec.blob_oid, rec.class_flags));
                        api[i].push((path, rec.blob_oid.clone()));
                    }
                }
                root = p.workspace;
            }
            own[i].sort_unstable();
            own[i].dedup();
            api[i].sort_unstable();
            let deps: Vec<_> = graph.deps_of(i as u32).collect();
            direct[i].extend(deps.iter().filter_map(|d| d.internal));
            own_digests.push(digest(
                "cerag precise project inputs v1",
                &(project, &own[i], deps),
            )?);
            api_digests.push(if trusted[i] {
                digest("cerag precise project exports v1", &api[i])?
            } else {
                own_digests[i].clone()
            });
        }
        Ok(Self {
            own: own_digests,
            api: api_digests,
            direct,
        })
    }

    /// Cache identity for an owning project and the public API of its transitive dependencies.
    pub fn key(&self, project: u32, tool: &str, environment: &str) -> Result<SegmentKey> {
        let mut pending = self.direct[project as usize].clone();
        let mut seen = BTreeSet::from([project]);
        let mut apis = Vec::new();
        while let Some(dep) = pending.pop() {
            if seen.insert(dep) {
                apis.push(&self.api[dep as usize]);
                pending.extend(&self.direct[dep as usize]);
            }
        }
        apis.sort_unstable();
        Ok(SegmentKey::of_content(
            "cerag precise project result v1",
            &payload(&(
                precise::PRECISE_VERSION,
                tool,
                environment,
                &self.own[project as usize],
                apis,
            ))?,
        ))
    }
}

/// Whether precise analysis may use the original bytes of this manifest entry.
pub fn eligible(rec: &FileRecord) -> bool {
    use cerag_classify::class;
    matches!(rec.mode, FileMode::Regular | FileMode::Executable)
        && rec.size <= SOURCE_CAP
        && rec.class_flags
            & (class::SENSITIVE | class::HAS_SECRETS | class::BINARY | class::IGNORED | class::LFS_POINTER)
            == 0
}

fn read_bounded(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    std::fs::File::open(path)?.take(max + 1).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(std::io::Error::other("input too large"));
    }
    Ok(out)
}

fn lf_bytes(bytes: &[u8]) -> impl Iterator<Item = u8> + '_ {
    bytes
        .iter()
        .copied()
        .enumerate()
        .filter_map(move |(i, b)| (b != b'\r' || bytes.get(i + 1) != Some(&b'\n')).then_some(b))
}

/// Verify each selected document against the committed bytes before admitting it to the store.
/// Workspaces are private scratch checkouts, and the sandboxed child has finished before this runs.
pub fn ingest<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    workspace: &Path,
    root: &str,
    files: &BTreeMap<String, FileRecord>,
    index: scip::Index,
) -> std::result::Result<(ProjectResult, usize), Failure> {
    let tool = &index.tool;
    let mut documents = Vec::new();
    let mut seen = BTreeSet::new();
    let mut written = 0;
    for doc in index.documents {
        cerag_git::check_path(&doc.path).map_err(|_| Failure::InvalidOutput)?;
        let path = if root.is_empty() {
            doc.path.clone()
        } else {
            format!("{root}/{}", doc.path)
        };
        let Some(rec) = files.get(&path) else {
            continue; // Generated or dependency files outside the manifest.
        };
        if !eligible(rec) {
            continue;
        }
        if !seen.insert(path.clone()) {
            return Err(Failure::InvalidOutput);
        }
        let src = workspace.join(&path);
        if !std::fs::symlink_metadata(&src).is_ok_and(|m| m.is_file() && m.len() <= rec.size * 2)
            || !src.canonicalize().is_ok_and(|real| real == src)
        {
            return Err(Failure::InvalidOutput);
        }
        let bytes = repo
            .read_blob(&rec.blob_oid, SOURCE_CAP)
            .map_err(|_| Failure::InvalidOutput)?;
        let checked_out = read_bounded(&src, rec.size * 2).map_err(|_| Failure::InvalidOutput)?;
        if checked_out != bytes {
            if lf_bytes(&checked_out).eq(lf_bytes(&bytes)) {
                tracing::warn!(%path, "skipping precise document with converted checkout line endings");
                continue;
            }
            return Err(Failure::InvalidOutput);
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| Failure::InvalidOutput)?;
        let document = precise::document(
            doc,
            path,
            rec.blob_oid.clone(),
            tool.clone(),
            text,
            scip::Encoding::Utf16,
        )
        .map_err(|_| Failure::InvalidOutput)?;
        // Identical source in another module can resolve differently. The document content pins
        // the path, tool and resolution, while the blob identifies the source of its evidence.
        let hash = digest("cerag precise document v1", &document).map_err(|_| Failure::Crash)?;
        let key = SegmentKey::derive(
            &rec.blob_oid,
            &document.path,
            tool,
            precise::PRECISE_VERSION,
            &hash,
        );
        if !store.contains(&key).map_err(|_| Failure::Crash)? {
            store.put(&key, &document).map_err(|_| Failure::Crash)?;
            written += 1;
        }
        documents.push(key);
    }
    if documents.is_empty() {
        return Err(Failure::InvalidOutput);
    }
    documents.sort_unstable();
    Ok((
        ProjectResult {
            tool: tool.clone(),
            documents,
        },
        written,
    ))
}

/// The languages currently rolled out, in rollout order.
pub fn family_order(family: Family) -> Option<u8> {
    match family {
        Family::Rust => Some(0),
        Family::Python => Some(1),
        Family::Js => Some(2),
        _ => None,
    }
}

/// Maps per-project cache results onto a graph and publishes a successor at the same commit.
pub fn publish<S: SegmentStore>(
    store: &S,
    catalog: &dyn CatalogStore,
    base: &GenerationRecord,
    reference: &str,
    results: &BTreeMap<SegmentKey, ProjectResult>,
    files: &BTreeMap<String, FileRecord>,
) -> Result<GenerationRecord> {
    if base.kind != GenerationKind::Base || results.is_empty() {
        return Err(IndexError::Corrupt(
            "a precise layer needs a base and indexed projects".into(),
        ));
    }
    let all_documents: BTreeSet<_> = results.values().flat_map(|p| p.documents.iter()).collect();
    let input_keys: Vec<_> = results
        .keys()
        .chain(all_documents.iter().copied())
        .map(SegmentKey::to_hex)
        .collect();
    if base.indexes.get(INDEX).and_then(|keys| keys.get(2..)) == Some(input_keys.as_slice()) {
        return Ok(base.clone());
    }
    let mut documents = Vec::new();
    let mut sources = BTreeMap::new();
    let mut seen = HashMap::new();
    for key in results.values().flat_map(|result| &result.documents) {
        let doc: Document = store
            .get(key)?
            .ok_or_else(|| IndexError::Corrupt(format!("precise document {key} is missing")))?;
        let Some(rec) = files
            .get(&doc.path)
            .filter(|rec| rec.blob_oid == doc.blob && eligible(rec))
        else {
            return Err(IndexError::Corrupt(
                "precise document no longer matches the manifest".into(),
            ));
        };
        if let Some(previous) = seen.insert(doc.path.clone(), *key) {
            if previous != *key {
                return Err(IndexError::Corrupt("overlapping precise documents".into()));
            }
            continue;
        }
        if let Some(facts) = facts(store, rec)? {
            sources.insert(doc.path.clone(), facts);
        }
        documents.push(doc);
    }
    documents.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let table = graph::load_syntactic(store, base)?
        .ok_or_else(|| IndexError::Corrupt("generation has no syntactic graph".into()))?;
    let extractors: BTreeMap<_, _> = documents
        .iter()
        .filter_map(|doc| {
            table
                .find(&cerag_link::model::file_key(&doc.path))
                .map(|file| (file, doc.tool.clone()))
        })
        .collect();
    let table = precise::merge(table, &documents, &sources);
    let table_key = cerag_link::store_table(store, &table).map_err(|e| IndexError::Corrupt(e.to_string()))?;
    let provenance = SegmentKey::of_content("cerag precise provenance v1", &payload(&extractors)?);
    store.put(&provenance, &extractors)?;
    let mut keys = vec![table_key.to_hex(), provenance.to_hex()];
    keys.extend(input_keys);
    let identity = digest("cerag precise layer v1", &keys)?;
    if base.model_versions.get(INDEX) == Some(&identity) {
        return Ok(base.clone());
    }
    let mut next = base.clone();
    next.parent = Some(base.id.clone());
    next.created_at_unix = crate::catalog::now();
    next.model_versions.insert(INDEX.into(), identity);
    next.model_versions
        .insert(VERSION_KEY.into(), precise::PRECISE_VERSION.to_string());
    let mut indexes = base.indexes.clone();
    indexes.insert(INDEX.into(), keys);
    let next = next.with_indexes(indexes);
    let current = catalog
        .resolve(&base.repo, reference)?
        .ok_or_else(|| IndexError::Corrupt(format!("{reference} has no generation")))?;
    if current.generation != base.id {
        return Err(IndexError::Corrupt(format!(
            "{reference} moved on from {}",
            base.id
        )));
    }
    store.flush()?;
    let publish = catalog.publish(&next, reference, Some(current.version));
    crate::store::adopt_if_same(catalog, publish, &base.repo, reference, &next.id)?;
    catalog
        .generation(&next.id)?
        .ok_or_else(|| IndexError::Corrupt("published precise generation vanished".into()))
}

/// Loads the precise graph, with the tool version for each file's exact edges.
pub fn load<S: SegmentStore>(store: &S, generation: &GenerationRecord) -> Result<Option<LinkTable>> {
    let Some(keys) = generation.indexes.get(INDEX) else {
        return Ok(None);
    };
    if generation
        .model_versions
        .get(VERSION_KEY)
        .and_then(|v| v.parse().ok())
        != Some(precise::PRECISE_VERSION)
    {
        return Err(IndexError::Corrupt(
            "unsupported precise translation version".into(),
        ));
    }
    let key = |i: usize| {
        keys.get(i)
            .and_then(|h| SegmentKey::from_hex(h))
            .ok_or_else(|| IndexError::Corrupt("missing precise graph index key".into()))
    };
    let mut table = cerag_link::load_table(store, &key(0)?)
        .map_err(|e| IndexError::Corrupt(e.to_string()))?
        .ok_or_else(|| IndexError::Corrupt("precise graph is missing".into()))?;
    let provenance = store
        .get(&key(1)?)?
        .ok_or_else(|| IndexError::Corrupt("precise graph provenance is missing".into()))?;
    table.set_precise_extractors(provenance);
    Ok(Some(table))
}
