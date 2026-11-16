//! Generation records (INC-060).
//!
//! A generation is an immutable description of a complete index for one commit: its manifest, the state
//! of each index layer, and the versions that produced it. Its ID is derived from those identity fields,
//! so re-running the same job yields the same ID (ING-005). A checksum covers every field.

use cerag_cas::SegmentKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Base generations index a commit; overlays add, change or hide paths over a base (pull requests,
/// working trees).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GenerationKind {
    /// A complete index of a commit.
    Base,
    /// Changes over a base generation.
    Overlay,
}

/// State of one index layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerState {
    /// Not built for this generation.
    Absent,
    /// Being built; a later generation of the same commit will carry it.
    Pending,
    /// Built and queryable.
    Ready,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Counts recorded at publication.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    /// Files in the manifest.
    pub files: u64,
    /// Total blob bytes.
    pub bytes: u64,
    /// Tree entries skipped because their path was unsafe.
    pub skipped_paths: u64,
    /// Git LFS pointer files.
    pub lfs_pointers: u64,
    /// Submodule pointers.
    pub submodules: u64,
    /// Files per class name (classes are not exclusive).
    #[serde(default)]
    pub classes: BTreeMap<String, u64>,
    /// Secret findings across all scanned files. Values are never stored.
    #[serde(default)]
    pub secret_findings: u64,
    /// Flagged Unicode characters and identifiers across all scanned files.
    #[serde(default)]
    pub unicode_flags: u64,
    /// Files per detected language (BP-08).
    #[serde(default)]
    pub languages: BTreeMap<String, u64>,
    /// Symbols in fact segments parsed by this ingest (reused segments are not counted).
    #[serde(default)]
    pub symbols: u64,
    /// Syntax errors in files parsed by this ingest.
    #[serde(default)]
    pub parse_errors: u64,
    /// Files that could not be parsed (worker crash, timeout); they keep their other facts.
    #[serde(default)]
    pub parse_failures: u64,
    /// Files skipped because their parse failed repeatedly (INC-054). Their other data is kept.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub quarantined: u64,
}

/// An immutable generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationRecord {
    /// `g-` followed by 26 hex characters derived from the identity fields.
    pub id: String,
    /// Repository name, for example `github.com/acme/payments`.
    pub repo: String,
    /// Full commit ID.
    pub commit: String,
    /// The generation this ref pointed to before, if any. Not part of the identity.
    pub parent: Option<String>,
    /// Base or overlay.
    pub kind: GenerationKind,
    /// Root manifest node, hex.
    pub root_manifest: String,
    /// State of each layer by name: `manifest`, `facts`, `lexical`, `link`, `vector`, `precise`.
    pub layers: BTreeMap<String, LayerState>,
    /// Hash of the extractor versions that produced the facts.
    pub extractor_set: String,
    /// Hash of the configuration and index-affecting flags.
    pub config_hash: String,
    /// Model versions used by model-derived layers.
    pub model_versions: BTreeMap<String, String>,
    /// Counts.
    pub stats: Stats,
    /// Seconds since the Unix epoch. Not part of the identity.
    pub created_at_unix: u64,
    /// For overlays: the base generation they sit on (BP-10).
    #[serde(default)]
    pub base: Option<String>,
    /// Index segments by layer, for example `lexical` to its shards (hex keys). Derived from the
    /// manifest, so not part of the identity.
    #[serde(default)]
    pub indexes: BTreeMap<String, Vec<String>>,
    /// BLAKE3 over every other field.
    pub checksum: String,
}

#[derive(Serialize)]
struct Identity<'a> {
    repo: &'a str,
    commit: &'a str,
    kind: GenerationKind,
    root_manifest: &'a str,
    layers: &'a BTreeMap<String, LayerState>,
    extractor_set: &'a str,
    config_hash: &'a str,
    model_versions: &'a BTreeMap<String, String>,
}

/// Inputs for a new generation.
#[derive(Debug, Clone)]
pub struct NewGeneration {
    /// Repository name.
    pub repo: String,
    /// Commit.
    pub commit: String,
    /// Previous generation of the ref.
    pub parent: Option<String>,
    /// Kind.
    pub kind: GenerationKind,
    /// Root manifest.
    pub root_manifest: SegmentKey,
    /// Layer states.
    pub layers: BTreeMap<String, LayerState>,
    /// Extractor-set hash.
    pub extractor_set: String,
    /// Configuration hash.
    pub config_hash: String,
    /// Model versions.
    pub model_versions: BTreeMap<String, String>,
    /// Counts.
    pub stats: Stats,
    /// Creation time.
    pub created_at_unix: u64,
}

impl GenerationRecord {
    /// Builds a record, deriving its ID and checksum.
    pub fn new(g: NewGeneration) -> Self {
        let root = g.root_manifest.to_hex();
        let identity = Identity {
            repo: &g.repo,
            commit: &g.commit,
            kind: g.kind,
            root_manifest: &root,
            layers: &g.layers,
            extractor_set: &g.extractor_set,
            config_hash: &g.config_hash,
            model_versions: &g.model_versions,
        };
        let id_bytes = serde_json::to_vec(&identity).expect("serialisable");
        let mut h = blake3::Hasher::new_derive_key("cerag generation id v1");
        h.update(&id_bytes);
        let id = format!("g-{}", &h.finalize().to_hex()[..26]);
        let mut rec = Self {
            id,
            repo: g.repo,
            commit: g.commit,
            parent: g.parent,
            kind: g.kind,
            root_manifest: root,
            layers: g.layers,
            extractor_set: g.extractor_set,
            config_hash: g.config_hash,
            model_versions: g.model_versions,
            stats: g.stats,
            created_at_unix: g.created_at_unix,
            base: None,
            indexes: BTreeMap::new(),
            checksum: String::new(),
        };
        rec.checksum = rec.compute_checksum();
        rec
    }

    fn compute_checksum(&self) -> String {
        let mut copy = self.clone();
        copy.checksum = String::new();
        let bytes = serde_json::to_vec(&copy).expect("serialisable");
        let mut h = blake3::Hasher::new_derive_key("cerag generation checksum v1");
        h.update(&bytes);
        h.finalize().to_hex().to_string()
    }

    /// Sets the index segments and the layer states they make ready, recomputing the checksum.
    pub fn with_indexes(mut self, indexes: BTreeMap<String, Vec<String>>) -> Self {
        for layer in indexes.keys() {
            self.layers.insert(layer.clone(), LayerState::Ready);
        }
        self.indexes = indexes;
        // Layer states are part of the identity, so the ID moves with them.
        let rebuilt = GenerationRecord::new(NewGeneration {
            repo: self.repo.clone(),
            commit: self.commit.clone(),
            parent: self.parent.clone(),
            kind: self.kind,
            root_manifest: self.root().expect("valid root"),
            layers: self.layers.clone(),
            extractor_set: self.extractor_set.clone(),
            config_hash: self.config_hash.clone(),
            model_versions: self.model_versions.clone(),
            stats: self.stats.clone(),
            created_at_unix: self.created_at_unix,
        });
        self.id = rebuilt.id;
        self.checksum = self.compute_checksum();
        self
    }

    /// Sets the base generation of an overlay, recomputing the checksum.
    pub fn with_base(mut self, base: String) -> Self {
        self.base = Some(base);
        self.checksum = self.compute_checksum();
        self
    }

    /// Whether the checksum matches the fields.
    pub fn verify(&self) -> bool {
        self.checksum == self.compute_checksum()
    }

    /// The root manifest key.
    pub fn root(&self) -> Option<SegmentKey> {
        SegmentKey::from_hex(&self.root_manifest)
    }
}

/// Default layer states for a freshly ingested commit: only the manifest exists.
pub fn manifest_only_layers() -> BTreeMap<String, LayerState> {
    let mut m = BTreeMap::new();
    m.insert("manifest".to_string(), LayerState::Ready);
    for l in ["facts", "lexical", "link", "vector", "precise"] {
        m.insert(l.to_string(), LayerState::Absent);
    }
    m
}
