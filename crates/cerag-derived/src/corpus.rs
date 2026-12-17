//! The code a generator may be shown: a generation's chunks, as masked for embedding (secrets
//! replaced), without the classes that are never sent to a model (sensitive, binary, generated,
//! vendored, lockfiles, ignored) and without prose chunks.

use crate::{Citation, Evidence};
use cerag_catalog::GenerationRecord;
use cerag_core::trust::TrustClass;
use std::collections::BTreeMap;

/// Longest code text shown for one chunk; longer chunks are cut at a line end.
pub const CHUNK_TEXT: usize = 900;

/// One chunk and its evidence.
#[derive(Debug, Clone)]
pub struct Chunk {
    /// Chunk ID.
    pub id: String,
    /// Its code range and masked text.
    pub evidence: Evidence,
}

/// A generation's chunks and the blob of every file.
#[derive(Debug, Default)]
pub struct Corpus {
    /// Code chunks, in path and chunk order.
    pub chunks: Vec<Chunk>,
    /// Every file's blob at the generation, for invalidation.
    pub blobs: BTreeMap<String, String>,
}

fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].rfind('\n').map_or(&text[..end], |i| &text[..i])
}

/// Trust of a file's code in local mode: vendored code is third-party, the rest unreviewed (TOOL-008).
pub fn trust_for(classes: u32) -> TrustClass {
    if classes & cerag_classify::class::VENDORED != 0 {
        TrustClass::ThirdParty
    } else {
        TrustClass::UnreviewedRepo
    }
}

/// Collect a generation's code chunks.
pub fn collect<S: cerag_cas::SegmentStore>(
    repo: &cerag_git::Repo,
    store: &S,
    rec: &GenerationRecord,
) -> Result<Corpus, String> {
    let root = rec.root().ok_or("generation has a malformed root")?;
    let blobs = cerag_catalog::manifest::files(store, &root)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(path, f)| (path, f.blob_oid))
        .collect::<BTreeMap<_, _>>();
    let mut chunks = Vec::new();
    for (input, meta) in cerag_catalog::embed::inputs(repo, store, rec).map_err(|e| e.to_string())? {
        if meta.space != "code" || cerag_models::pipeline::excluded(input.classes).is_some() {
            continue;
        }
        let Some(blob) = blobs.get(&meta.path) else {
            continue;
        };
        chunks.push(Chunk {
            id: input.chunk_id,
            evidence: Evidence {
                citations: vec![Citation {
                    path: meta.path,
                    blob: blob.clone(),
                    start_line: meta.start_line,
                    end_line: meta.end_line,
                }],
                text: cut(&input.text, CHUNK_TEXT).to_string(),
                trust: trust_for(input.classes),
                code: true,
            },
        });
    }
    Ok(Corpus { chunks, blobs })
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_chunks_are_cut_at_a_line_end() {
        let text = "line one\nline two\nline three";
        assert_eq!(super::cut(text, 12), "line one");
        assert_eq!(super::cut(text, 100), text);
        assert_eq!(super::cut("é".repeat(10).as_str(), 5), "éé");
    }
}
