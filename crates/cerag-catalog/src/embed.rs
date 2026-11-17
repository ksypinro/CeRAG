//! Embedding a generation's chunks (BP-29, INC-015): each chunk's header and content, through the model
//! gateway, with the cache in the segment store. The vectors a generation uses are listed in an
//! [`EmbeddingSet`]; publishing them as the generation's vector layer is BP-30's.

use crate::ingest::{CHUNKS_SEGMENT, masked_text};
use crate::{GenerationRecord, IndexError, manifest};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_git::Repo;
use cerag_models::gateway::{Caller, Gateway};
use cerag_models::pipeline::{self, Input, Options, Report};
use cerag_models::{EmbeddingProvider, ModelError};
use serde::{Deserialize, Serialize};

/// The vectors of a generation's chunks under one model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingSet {
    /// `provider/id@version`.
    pub model: String,
    /// Dimensions.
    pub dimensions: Option<u32>,
    /// (chunk id, vector key), in path and chunk order.
    pub vectors: Vec<(String, String)>,
}

/// What embedding a generation can fail on.
#[derive(Debug)]
pub enum EmbedError {
    /// Reading the index or the repository.
    Index(IndexError),
    /// The gateway or the model.
    Model(ModelError),
}

impl std::fmt::Display for EmbedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EmbedError::Index(e) => write!(f, "{e}"),
            EmbedError::Model(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EmbedError {}

impl From<IndexError> for EmbedError {
    fn from(e: IndexError) -> Self {
        EmbedError::Index(e)
    }
}

impl From<cerag_cas::CasError> for EmbedError {
    fn from(e: cerag_cas::CasError) -> Self {
        EmbedError::Index(IndexError::Store(e))
    }
}

/// The text each chunk of a generation is embedded as (`cerag_chunk::embedding_text`), with its file's
/// classes, in path and chunk order. Files without chunks (path-only, outline-only) give none.
pub fn inputs<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    rec: &GenerationRecord,
) -> Result<Vec<Input>, IndexError> {
    let root = rec
        .root()
        .ok_or_else(|| IndexError::Corrupt(format!("generation {} has a malformed root", rec.id)))?;
    let hard_cap = cerag_classify::Limits::default().hard_cap;
    let mut out = Vec::new();
    for (path, file) in manifest::files(store, &root)? {
        let Some((_, key)) = file.segments.iter().find(|(n, _)| n == CHUNKS_SEGMENT) else {
            continue;
        };
        let Some(set) = store.get::<cerag_chunk::ChunkSet>(key)? else {
            continue;
        };
        let Some(text) = masked_text(repo, store, &file.blob_oid, hard_cap)? else {
            continue;
        };
        for c in &set.chunks {
            let (mut a, mut b) = (c.start as usize, (c.end as usize).min(text.len()));
            while a > 0 && !text.is_char_boundary(a) {
                a -= 1;
            }
            while b < text.len() && !text.is_char_boundary(b) {
                b += 1;
            }
            let header = cerag_chunk::Header::of(&path, &set, c);
            out.push(Input {
                chunk_id: c.id.clone(),
                text: cerag_chunk::embedding_text(&header, text.get(a..b).unwrap_or("")),
                classes: file.class_flags,
            });
        }
    }
    Ok(out)
}

/// Embeds a generation's chunks and stores the set of vectors it uses; returns the set's key and what
/// was done.
pub fn embed_generation<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    rec: &GenerationRecord,
    gateway: &Gateway,
    model: &dyn EmbeddingProvider,
    caller: &Caller,
    opts: &Options,
) -> Result<(SegmentKey, Report), EmbedError> {
    let inputs = inputs(repo, store, rec)?;
    let (vectors, report) =
        pipeline::run(gateway, model, caller, store, &inputs, opts).map_err(EmbedError::Model)?;
    let set = EmbeddingSet {
        model: model.info().key(),
        dimensions: opts.dimensions,
        vectors: vectors.into_iter().map(|(c, k)| (c, k.to_hex())).collect(),
    };
    let payload = cerag_cas::payload(&set)?;
    let key = SegmentKey::of_content("cerag embedding set v1", &payload);
    store.put(&key, &set)?;
    store.flush()?;
    Ok((key, report))
}
