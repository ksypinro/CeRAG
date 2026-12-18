//! What a tool reads: an indexed generation (base or overlay), or a live scan of the working tree when
//! nothing is indexed (TOOL-030, profile B0).
//!
//! Both tiers expose the same operations with the same safety rules. Content comes out only through
//! `ContentView` (secrets redacted, hazardous Unicode visible) and search reads masked text.

use cerag_catalog::{FileRecord, GenerationRecord, Index, Rendered};
use cerag_classify::{ClassSet, ContentView, RenderOptions, ScanResult};
use cerag_facts::FactSegment;
use cerag_git::Repo;
use cerag_lexical::{DocMeta, Shard, ShardBuilder, TextSource};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One file as tools see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    /// Repository-relative path.
    pub path: String,
    /// Bytes.
    pub size: u64,
    /// Class bits.
    pub classes: u32,
    /// Detected language.
    pub language: Option<String>,
}

/// Live-scan limits: the B0 fallback must answer within the cold-query objective (NFR-001).
pub const LIVE_MAX_FILES: usize = 20_000;

struct LiveFile {
    info: FileInfo,
    /// Decoded original text and its scan, for `ContentView`.
    text: Option<(String, ScanResult)>,
    /// Masked text, for search.
    masked: Option<String>,
    facts: Option<FactSegment>,
}

/// A scan of the working tree done for one call.
pub struct LiveTree {
    files: BTreeMap<String, LiveFile>,
    shard: ShardView,
    /// The walk stopped at [`LIVE_MAX_FILES`].
    pub truncated: bool,
}

impl LiveTree {
    /// Scans `root`: classification, secret masking and parsing as in indexing, in memory.
    pub fn scan(root: &Path) -> Result<Self, String> {
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
        let cfg = read(".cerag.yaml")
            .and_then(|t| cerag_core::config::parse_yaml(&t).ok())
            .unwrap_or_default();
        let inputs = cerag_classify::RepoInputs {
            config: cfg,
            ceragignore: read(".ceragignore"),
            gitattributes: read(".gitattributes")
                .map(|t| vec![(String::new(), t)])
                .unwrap_or_default(),
        };
        let pc = cerag_classify::PathClassifier::new(&inputs)
            .map_err(|_| "invalid classification inputs".to_string())?;
        let reg = cerag_parse::Registry::builtin();
        let overrides = cerag_parse::Overrides::from_gitattributes(&inputs.gitattributes);
        let mut paths = Vec::new();
        let walker = ignore::WalkBuilder::new(root)
            .hidden(false)
            .sort_by_file_name(|a, b| a.cmp(b))
            .filter_entry(|e| e.file_name() != ".git")
            .build();
        let mut truncated = false;
        for entry in walker.flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            if paths.len() >= LIVE_MAX_FILES {
                truncated = true;
                break;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            let rel = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if cerag_git::check_path(&rel).is_err() {
                continue;
            }
            paths.push((rel, entry.path().to_path_buf()));
        }
        let mut files = BTreeMap::new();
        let mut b = ShardBuilder::default();
        for (rel, abs) in paths {
            let size = std::fs::symlink_metadata(&abs).map(|m| m.len()).unwrap_or(0);
            let cands = pc.path_candidates(&rel);
            let (scan, bytes) = if pc.wants_content(&cands, size) {
                match std::fs::read(&abs) {
                    Ok(bytes) => (Some(cerag_classify::scan(&bytes)), Some(bytes)),
                    Err(_) => continue,
                }
            } else {
                (None, None)
            };
            let d = pc.classify(&rel, size, scan.as_ref());
            let policy = d.classes.policy();
            if policy.lexical == cerag_classify::class::Lexical::None {
                continue;
            }
            let mut f = LiveFile {
                info: FileInfo {
                    path: rel.clone(),
                    size,
                    classes: d.classes.0,
                    language: None,
                },
                text: None,
                masked: None,
                facts: None,
            };
            let mut meta = DocMeta {
                path: rel.clone(),
                blob: format!("worktree:{rel}"),
                classes: d.classes.0,
                language: None,
                tier: 3,
                lines: 0,
            };
            let doc = match (scan, bytes, policy.content) {
                (Some(scan), Some(bytes), true) => {
                    let (_, text) = cerag_classify::decode(&bytes);
                    match text {
                        Some(text) => {
                            let mut masked = text.as_bytes().to_vec();
                            cerag_catalog::ingest::mask_secrets(
                                &mut masked,
                                &scan
                                    .secrets
                                    .iter()
                                    .map(|s| (s.start as usize, s.end as usize))
                                    .collect::<Vec<_>>(),
                            );
                            let masked = String::from_utf8_lossy(&masked).into_owned();
                            let lang = reg.detect(&rel, Some(masked.as_bytes()), &overrides);
                            let facts = lang.and_then(|l| {
                                cerag_parse::extract_text(
                                    l,
                                    masked.as_bytes(),
                                    &cerag_parse::ExtractOptions::default(),
                                )
                                .ok()
                            });
                            meta.language = lang.map(|l| l.name.clone());
                            meta.tier = lang.map(|l| l.tier).unwrap_or(3);
                            meta.lines = masked.lines().count() as u32;
                            f.info.language = meta.language.clone();
                            let doc = cerag_lexical::lex_doc(&masked, facts.as_ref());
                            f.text = Some((text.into_owned(), scan));
                            f.masked = Some(masked);
                            f.facts = facts;
                            doc
                        }
                        None => cerag_lexical::lex_doc("", None),
                    }
                }
                _ => cerag_lexical::lex_doc("", None),
            };
            b.add(meta, doc);
            files.insert(rel, f);
        }
        Ok(Self {
            files,
            shard: Arc::new((vec![b.build()], HashSet::new())),
            truncated,
        })
    }
}

impl TextSource for LiveTree {
    fn text(&self, d: &DocMeta) -> Option<String> {
        self.files.get(&d.path).and_then(|f| f.masked.clone())
    }
}

/// What search reads for a generation: its shards and the base documents an overlay hides.
pub type ShardView = Arc<(Vec<Shard>, HashSet<String>)>;

/// Decoded shards of recent generations. Generations are immutable, so an entry never goes stale;
/// the cache keeps the few most recently used, because decoding a shard costs far more than querying it.
#[derive(Debug, Default)]
pub struct ShardCache(std::sync::Mutex<Vec<(String, ShardView)>>);

/// Generations whose shards stay decoded.
const SHARD_CACHE_GENERATIONS: usize = 4;

impl ShardCache {
    /// Drops every decoded generation.
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn get(&self, index: &Index, generation: &str) -> ViewResult<ShardView> {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = c.iter().position(|(g, _)| g == generation) {
            cerag_telemetry::recorder::count("cache.shards", &[("result", "hit")], 1);
            let hit = c.remove(pos);
            let v = hit.1.clone();
            c.push(hit);
            return Ok(v);
        }
        drop(c);
        cerag_telemetry::recorder::count("cache.shards", &[("result", "miss")], 1);
        let v: ShardView = cerag_telemetry::recorder::stage("load_shards", || {
            index.search_view(generation).map_err(|e| e.to_string())
        })
        .map(Arc::new)?;
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        c.retain(|(g, _)| g != generation);
        c.push((generation.to_string(), v.clone()));
        if c.len() > SHARD_CACHE_GENERATIONS {
            c.remove(0);
        }
        Ok(v)
    }
}

/// Decoded link tables of recent generations (BP-15). Tables can be large, so only two are kept.
#[derive(Default)]
pub struct GraphCache(std::sync::Mutex<Vec<(String, Arc<cerag_link::LinkTable>)>>);

impl std::fmt::Debug for GraphCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GraphCache")
    }
}

/// Generations whose link tables stay decoded.
const GRAPH_CACHE_GENERATIONS: usize = 2;

impl GraphCache {
    /// Drops every decoded table.
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn get(
        &self,
        index: &Index,
        generation: &GenerationRecord,
    ) -> ViewResult<Option<Arc<cerag_link::LinkTable>>> {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = c.iter().position(|(g, _)| *g == generation.id) {
            cerag_telemetry::recorder::count("cache.graph", &[("result", "hit")], 1);
            let hit = c.remove(pos);
            let v = hit.1.clone();
            c.push(hit);
            return Ok(Some(v));
        }
        drop(c);
        cerag_telemetry::recorder::count("cache.graph", &[("result", "miss")], 1);
        let Some(t) = cerag_telemetry::recorder::stage("load_graph", || {
            cerag_catalog::graph::load(&index.store, generation).map_err(|e| e.to_string())
        })?
        else {
            return Ok(None);
        };
        let t = Arc::new(t);
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        c.retain(|(g, _)| *g != generation.id);
        c.push((generation.id.clone(), t.clone()));
        if c.len() > GRAPH_CACHE_GENERATIONS {
            c.remove(0);
        }
        Ok(Some(t))
    }
}

/// An indexed generation.
pub struct Indexed<'a> {
    /// The index.
    pub index: &'a Index,
    /// Decoded shards, shared across calls.
    pub cache: &'a ShardCache,
    /// Decoded link tables, shared across calls.
    pub graphs: &'a GraphCache,
    /// The repository, for blob reads.
    pub repo: Arc<Repo>,
    /// The answering generation.
    pub generation: GenerationRecord,
    /// The caller's path-level audience (SEC-025): the generation is that audience's index, and
    /// anything read around it (Git history, citations, diff seeds) is held to the same paths.
    pub gate: Option<cerag_authz::Audience>,
}

/// What a tool reads.
pub enum View<'a> {
    /// An indexed generation.
    Indexed(Box<Indexed<'a>>),
    /// A live scan.
    Live {
        /// The scan.
        tree: Box<LiveTree>,
        /// The repository, when the directory is one (for history).
        repo: Option<Arc<Repo>>,
        /// Working-tree root.
        root: PathBuf,
    },
}

/// Errors reading a view.
pub type ViewResult<T> = Result<T, String>;

fn class_names(bits: u32) -> Vec<String> {
    ClassSet(bits).names().into_iter().map(String::from).collect()
}

impl<'a> View<'a> {
    /// Whether the caller may read `path` (always, without path-level rules). Tools that read outside
    /// the generation (Git history, other commits) check each path with this.
    pub fn allows(&self, path: &str) -> bool {
        match self {
            View::Indexed(i) => i.gate.as_ref().is_none_or(|g| g.allows(path)),
            View::Live { .. } => true,
        }
    }

    /// The caller's path-level audience, when the repository has path rules the caller is held to.
    pub fn gate(&self) -> Option<&cerag_authz::Audience> {
        match self {
            View::Indexed(i) => i.gate.as_ref(),
            View::Live { .. } => None,
        }
    }

    /// The repository, when there is one.
    pub fn repo(&self) -> Option<&Repo> {
        match self {
            View::Indexed(i) => Some(&i.repo),
            View::Live { repo, .. } => repo.as_deref(),
        }
    }

    /// Commit the view reflects (an overlay's base commit), if any.
    pub fn commit(&self) -> Option<&str> {
        match self {
            View::Indexed(i) => Some(&i.generation.commit),
            View::Live { .. } => None,
        }
    }

    /// The commit label used in citations: seven characters of the commit, or `worktree`.
    pub fn cite_label(&self) -> String {
        match self {
            View::Indexed(i) if i.generation.kind == cerag_catalog::GenerationKind::Overlay => {
                "worktree".into()
            }
            View::Indexed(i) => i.generation.commit.chars().take(7).collect(),
            View::Live { .. } => "worktree".into(),
        }
    }

    /// Generation ID, or `live` for a live scan (cursors bind to it).
    pub fn generation_id(&self) -> String {
        match self {
            View::Indexed(i) => i.generation.id.clone(),
            View::Live { .. } => "live".into(),
        }
    }

    /// Every file, in path order.
    pub fn files(&self) -> ViewResult<Vec<FileInfo>> {
        match self {
            View::Indexed(i) => Ok(i
                .index
                .files(&i.generation.id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|(path, r)| info(path, &r))
                .collect()),
            View::Live { tree, .. } => Ok(tree.files.values().map(|f| f.info.clone()).collect()),
        }
    }

    /// One file.
    pub fn file(&self, path: &str) -> ViewResult<Option<FileInfo>> {
        match self {
            View::Indexed(i) => Ok(i
                .index
                .file(&i.generation.id, path)
                .map_err(|e| e.to_string())?
                .map(|r| info(path.to_string(), &r))),
            View::Live { tree, .. } => Ok(tree.files.get(path).map(|f| f.info.clone())),
        }
    }

    /// A file's information and blob id in one lookup, for an indexed generation.
    pub fn file_and_blob(&self, path: &str) -> ViewResult<Option<(FileInfo, String)>> {
        match self {
            View::Indexed(i) => Ok(i
                .index
                .file(&i.generation.id, path)
                .map_err(|e| e.to_string())?
                .map(|r| (info(path.to_string(), &r), r.blob_oid.clone()))),
            View::Live { .. } => Ok(None),
        }
    }

    /// Every file's blob id, for an indexed generation, in path order.
    pub fn blobs(&self) -> ViewResult<Vec<(String, String)>> {
        match self {
            View::Indexed(i) => Ok(i
                .index
                .files(&i.generation.id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|(p, r)| (p, r.blob_oid))
                .collect()),
            View::Live { .. } => Ok(Vec::new()),
        }
    }

    /// A file's blob id, for an indexed generation.
    pub fn blob(&self, path: &str) -> ViewResult<Option<String>> {
        match self {
            View::Indexed(i) => Ok(i
                .index
                .file(&i.generation.id, path)
                .map_err(|e| e.to_string())?
                .map(|r| r.blob_oid)),
            View::Live { .. } => Ok(None),
        }
    }

    /// Why a file has its classes: (class, rule) pairs (ING-012). Empty for a live scan.
    pub fn reasons(&self, path: &str) -> ViewResult<Vec<(String, String)>> {
        match self {
            View::Indexed(i) => Ok(i
                .index
                .file(&i.generation.id, path)
                .map_err(|e| e.to_string())?
                .map(|r| r.reasons)
                .unwrap_or_default()),
            View::Live { .. } => Ok(Vec::new()),
        }
    }

    /// Lines in a file's text, when its content was read.
    pub fn line_count(&self, path: &str) -> ViewResult<Option<u32>> {
        match self {
            View::Indexed(i) => {
                let Some(rec) = i.index.file(&i.generation.id, path).map_err(|e| e.to_string())? else {
                    return Ok(None);
                };
                // An empty file has no scan, and no lines.
                if rec.size == 0 {
                    return Ok(Some(0));
                }
                Ok(i.index
                    .scan(&rec)
                    .map_err(|e| e.to_string())?
                    .map(|b| b.scan.lines))
            }
            View::Live { tree, .. } => Ok(tree
                .files
                .get(path)
                .and_then(|f| f.text.as_ref())
                .map(|(_, s)| s.lines)),
        }
    }

    /// A file's content through `ContentView`; `lines` is 1-based and inclusive.
    pub fn render(&self, path: &str, lines: Option<(usize, usize)>) -> ViewResult<Rendered> {
        let opts = RenderOptions::default();
        match self {
            View::Indexed(i) => i
                .index
                .render(&i.repo, &i.generation.id, path, lines, &opts)
                .map_err(|e| e.to_string()),
            View::Live { tree, .. } => {
                let Some(f) = tree.files.get(path) else {
                    return Ok(Rendered::Missing);
                };
                let Some((text, scan)) = &f.text else {
                    let c = ClassSet(f.info.classes);
                    return Ok(Rendered::Withheld(if c.has(cerag_classify::class::SENSITIVE) {
                        cerag_classify::Withheld::Sensitive
                    } else if c.has(cerag_classify::class::BINARY) {
                        cerag_classify::Withheld::Binary
                    } else {
                        cerag_classify::Withheld::Unscanned
                    }));
                };
                match ContentView::new(text, scan, ClassSet(f.info.classes)) {
                    Ok(v) => Ok(Rendered::Text(match lines {
                        Some((a, b)) => v.render_lines(a, b, &opts),
                        None => v.render(&opts),
                    })),
                    Err(w) => Ok(Rendered::Withheld(w)),
                }
            }
        }
    }

    /// A file's facts, if it was parsed.
    pub fn facts(&self, path: &str) -> ViewResult<Option<FactSegment>> {
        match self {
            View::Indexed(i) => {
                let Some(rec) = i.index.file(&i.generation.id, path).map_err(|e| e.to_string())? else {
                    return Ok(None);
                };
                i.index.facts(&rec).map_err(|e| e.to_string())
            }
            View::Live { tree, .. } => Ok(tree.files.get(path).and_then(|f| f.facts.clone())),
        }
    }

    /// The generation's link table (BP-14), when it has one. A live scan has none.
    pub fn graph(&self) -> ViewResult<Option<Arc<cerag_link::LinkTable>>> {
        match self {
            View::Indexed(i) => i.graphs.get(i.index, &i.generation),
            View::Live { .. } => Ok(None),
        }
    }

    /// Shards and the base documents an overlay hides.
    pub fn shards(&self) -> ViewResult<ShardView> {
        match self {
            View::Indexed(i) => i.cache.get(i.index, &i.generation.id),
            View::Live { tree, .. } => Ok(tree.shard.clone()),
        }
    }

    /// Runs `f` with the masked-text source search verifies candidates against.
    pub fn with_text<R>(&self, f: impl FnOnce(&dyn TextSource) -> R) -> R {
        match self {
            View::Indexed(i) => f(&cerag_catalog::RepoText {
                repo: &i.repo,
                store: &i.index.store,
            }),
            View::Live { tree, .. } => f(tree.as_ref()),
        }
    }

    /// The class names of a file's class bits.
    pub fn class_names(bits: u32) -> Vec<String> {
        class_names(bits)
    }
}

fn info(path: String, r: &FileRecord) -> FileInfo {
    FileInfo {
        path,
        size: r.size,
        classes: r.class_flags,
        language: r.language.clone(),
    }
}
