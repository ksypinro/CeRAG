//! Embedding a generation's chunks (BP-29, INC-015): each chunk's header and content, through the model
//! gateway, with the cache in the segment store. The vectors a generation uses are listed in an
//! [`EmbeddingSet`] and published as the generation's `vector` layer: a new generation of the same
//! commit (INC-005), recording the model in its model versions ([`publish`], BP-30).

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
    /// The embedded chunks, in path and chunk order.
    pub vectors: Vec<Embedded>,
    /// The same vectors packed in order, [`BLOCK_ROWS`] to a block (hex keys of [`VectorBlock`]
    /// segments): a search loads a generation's vectors with a few reads, not one per chunk.
    pub blocks: Vec<String>,
}

/// Rows per [`VectorBlock`].
pub const BLOCK_ROWS: usize = 16_384;

/// Consecutive vectors of an [`EmbeddingSet`], row-major, at full precision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorBlock {
    /// Dimensions.
    pub dims: u32,
    /// `rows × dims` values.
    pub data: Vec<f32>,
}

/// One embedded chunk: where it is, which space it belongs to, where its vector is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Embedded {
    /// Chunk id.
    pub chunk: String,
    /// Vector key (hex).
    pub key: String,
    /// File.
    pub path: String,
    /// First line.
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// `code` or `text` (RET-033: documentation and other prose has its own index).
    pub space: String,
}

/// The index name of the vector layer in a generation record.
pub const VECTOR_INDEX: &str = "vector";

/// The space of a chunk: prose (documentation, Tier 3 text) or code.
pub fn space_of(path: &str, kind: cerag_facts::ChunkKind) -> &'static str {
    let p = path.to_ascii_lowercase();
    let prose = [".md", ".markdown", ".mdx", ".rst", ".adoc", ".txt"]
        .iter()
        .any(|e| p.ends_with(e));
    if prose || kind == cerag_facts::ChunkKind::Heading {
        "text"
    } else {
        "code"
    }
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
/// classes, in path and chunk order; and where each chunk is. Files without chunks (path-only,
/// outline-only) give none.
pub fn inputs<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    rec: &GenerationRecord,
) -> Result<Vec<(Input, Embedded)>, IndexError> {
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
            out.push((
                Input {
                    chunk_id: c.id.clone(),
                    text: cerag_chunk::embedding_text(&header, text.get(a..b).unwrap_or("")),
                    classes: file.class_flags,
                },
                Embedded {
                    chunk: c.id.clone(),
                    key: String::new(),
                    path: path.clone(),
                    start_line: c.start_line,
                    end_line: c.end_line,
                    space: space_of(&path, c.kind).to_string(),
                },
            ));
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
    let all = inputs(repo, store, rec)?;
    let (ins, metas): (Vec<Input>, Vec<Embedded>) = all.into_iter().unzip();
    let (vectors, report) =
        pipeline::run(gateway, model, caller, store, &ins, opts).map_err(EmbedError::Model)?;
    // `run` keeps input order and leaves excluded chunks out.
    let mut by_chunk: std::collections::HashMap<String, Embedded> =
        metas.into_iter().map(|m| (m.chunk.clone(), m)).collect();
    let mut set = EmbeddingSet {
        model: model.info().key(),
        dimensions: opts.dimensions,
        vectors: Vec::with_capacity(vectors.len()),
        blocks: Vec::new(),
    };
    let mut block = VectorBlock {
        dims: 0,
        data: Vec::new(),
    };
    let mut rows = 0;
    for (c, k) in vectors {
        let Some(mut m) = by_chunk.remove(&c) else {
            continue;
        };
        let v = store
            .get::<pipeline::Stored>(&k)?
            .ok_or_else(|| IndexError::Corrupt(format!("vector {} of chunk {c} is missing", k.to_hex())))?
            .to_f32();
        if block.dims == 0 {
            block.dims = v.len() as u32;
        }
        block.data.extend_from_slice(&v);
        rows += 1;
        m.key = k.to_hex();
        set.vectors.push(m);
        if rows == BLOCK_ROWS {
            set.blocks.push(put_block(store, &mut block)?);
            rows = 0;
        }
    }
    if rows > 0 {
        set.blocks.push(put_block(store, &mut block)?);
    }
    let payload = cerag_cas::payload(&set)?;
    let key = SegmentKey::of_content("cerag embedding set v2", &payload);
    store.put(&key, &set)?;
    store.flush()?;
    Ok((key, report))
}

fn put_block<S: SegmentStore>(store: &S, block: &mut VectorBlock) -> Result<String, EmbedError> {
    let b = std::mem::replace(
        block,
        VectorBlock {
            dims: block.dims,
            data: Vec::new(),
        },
    );
    let payload = cerag_cas::payload(&b)?;
    let key = SegmentKey::of_content("cerag vector block v1", &payload);
    store.put(&key, &b)?;
    Ok(key.to_hex())
}

/// Publishes a generation's vectors: a new generation of the same commit with the `vector` layer
/// ready and the model in its model versions, moved to `ref_name` by compare-and-swap from `rec`.
pub fn publish(
    catalog: &dyn crate::store::CatalogStore,
    rec: &GenerationRecord,
    set_key: &SegmentKey,
    model: &str,
    ref_name: &str,
) -> Result<GenerationRecord, EmbedError> {
    let mut next = rec.clone();
    next.parent = Some(rec.id.clone());
    next.model_versions.insert("embedding".into(), model.to_string());
    // Index keys are not part of a generation's identity, but a vector set is not a function of the
    // commit alone (the model, its options and the set's format change it): the set's key is.
    next.model_versions
        .insert("embedding_set".into(), set_key.to_hex());
    let mut indexes = rec.indexes.clone();
    indexes.insert(VECTOR_INDEX.into(), vec![set_key.to_hex()]);
    let next = next.with_indexes(indexes);
    let current = catalog
        .resolve(&rec.repo, ref_name)
        .map_err(IndexError::Catalog)?
        .ok_or_else(|| IndexError::Corrupt(format!("{} has no ref {ref_name}", rec.repo)))?;
    if current.generation != rec.id {
        return Err(EmbedError::Index(IndexError::Corrupt(format!(
            "{ref_name} moved on from {} while it was embedded",
            rec.id
        ))));
    }
    catalog
        .publish(&next, ref_name, Some(current.version))
        .map_err(IndexError::Catalog)?;
    Ok(next)
}

/// A generation's embedding set, if it has a vector layer.
pub fn set_of<S: SegmentStore>(
    store: &S,
    rec: &GenerationRecord,
) -> Result<Option<EmbeddingSet>, IndexError> {
    let Some(k) = rec
        .indexes
        .get(VECTOR_INDEX)
        .and_then(|v| v.first())
        .and_then(|h| SegmentKey::from_hex(h))
    else {
        return Ok(None);
    };
    Ok(store.get(&k)?)
}
