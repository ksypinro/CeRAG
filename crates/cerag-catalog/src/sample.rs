//! The background audit sampler (BP-25, INC-052).
//!
//! It picks files of a published generation, recomputes their per-file segments (scan and facts)
//! from the commit in a scratch store, and compares the payloads with what the index holds. A
//! difference means corruption in storage, or an extractor that is not deterministic. Either way the
//! generation should not be trusted until it is rebuilt.

use crate::ingest::{FACTS_SEGMENT, SCAN_SEGMENT};
use crate::{CatalogError, GenerationRecord};
use cerag_cas::{MemoryStore, SegmentKey, SegmentStore};
use cerag_git::{EntryKind, Repo, TreeEntry};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, CatalogError>;

fn ce(e: impl std::fmt::Display) -> CatalogError {
    CatalogError::Corrupt(e.to_string())
}

/// One segment whose recomputation differs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mismatch {
    /// File.
    pub path: String,
    /// Segment name (`classify.scan`, `facts`).
    pub segment: String,
    /// What was wrong: `missing` in the store, `unreadable`, `differs`, or `not recomputed`.
    pub problem: String,
}

/// An audit's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audit {
    /// Generation audited.
    pub generation: String,
    /// Files sampled.
    pub files: usize,
    /// Segments compared.
    pub segments: usize,
    /// Differences.
    pub mismatches: Vec<Mismatch>,
}

impl Audit {
    /// Whether every sampled segment matched.
    pub fn clean(&self) -> bool {
        self.mismatches.is_empty()
    }
}

/// The payload of a stored object: its bytes after unsealing.
fn payload<S: SegmentStore>(store: &S, key: &SegmentKey) -> std::result::Result<Option<[u8; 32]>, String> {
    match store.get_raw(key) {
        Ok(None) => Ok(None),
        Ok(Some(raw)) => cerag_cas::open(&raw)
            .map(|p| *blake3::hash(&p).as_bytes())
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// A deterministic pick of `n` indices out of `len`, from `seed`.
fn pick(len: usize, n: usize, seed: u64) -> Vec<usize> {
    let mut idx: Vec<(u64, usize)> = (0..len)
        .map(|i| {
            let h = blake3::hash(format!("{seed}:{i}").as_bytes());
            (
                u64::from_le_bytes(h.as_bytes()[..8].try_into().expect("8 bytes")),
                i,
            )
        })
        .collect();
    idx.sort();
    let mut out: Vec<usize> = idx.into_iter().take(n).map(|(_, i)| i).collect();
    out.sort();
    out
}

/// Recomputes the scan and facts segments of `n` files of `rec`, chosen by `seed`, and compares them
/// with `store`. `repo` must hold the generation's commit.
pub fn audit<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    rec: &GenerationRecord,
    n: usize,
    seed: u64,
    isolation: &cerag_parse::Isolation,
) -> Result<Audit> {
    let root = SegmentKey::from_hex(&rec.root_manifest).ok_or_else(|| ce("bad manifest key"))?;
    let files = crate::manifest::files(store, &root).map_err(ce)?;
    let entries = repo.ls_tree(&rec.commit).map_err(ce)?;
    let mut warnings = Vec::new();
    let (inputs, _) = crate::ingest::repo_inputs(repo, &entries, &mut warnings);
    let chosen: Vec<&(String, crate::FileRecord)> = pick(files.len(), n, seed)
        .into_iter()
        .map(|i| &files[i])
        .filter(|(_, r)| {
            r.segments
                .iter()
                .any(|(s, _)| s == SCAN_SEGMENT || s == FACTS_SEGMENT)
        })
        .collect();
    let sample: Vec<TreeEntry> = chosen
        .iter()
        .filter_map(|(p, _)| entries.iter().find(|e| &e.path == p).cloned())
        .filter(|e| matches!(e.kind, EntryKind::File | EntryKind::Executable))
        .collect();
    // Recompute in a scratch store: nothing cached, every segment rebuilt.
    let scratch = MemoryStore::new();
    let processed =
        crate::ingest::process_entries(repo, &scratch, sample, &inputs, isolation, Vec::new()).map_err(ce)?;
    let mut out = Audit {
        generation: rec.id.clone(),
        files: chosen.len(),
        segments: 0,
        mismatches: Vec::new(),
    };
    for (path, stored) in chosen {
        let fresh = processed.files.iter().find(|(p, _)| p == path).map(|(_, r)| r);
        for (name, key) in &stored.segments {
            if name != SCAN_SEGMENT && name != FACTS_SEGMENT {
                continue;
            }
            out.segments += 1;
            let mut problem = |what: &str| {
                out.mismatches.push(Mismatch {
                    path: path.clone(),
                    segment: name.clone(),
                    problem: what.to_string(),
                })
            };
            // The recomputed key must be the same (same inputs, same extractor)…
            let recomputed = fresh.and_then(|f| f.segments.iter().find(|(n, _)| n == name).map(|(_, k)| *k));
            if recomputed != Some(*key) {
                problem("not recomputed");
                continue;
            }
            // …and so must the content.
            match (payload(store, key), payload(&scratch, key)) {
                (Ok(Some(a)), Ok(Some(b))) if a == b => {}
                (Ok(Some(_)), Ok(Some(_))) => problem("differs"),
                (Ok(None), _) => problem("missing"),
                (Err(_), _) => problem("unreadable"),
                (_, _) => problem("not recomputed"),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::pick;

    #[test]
    fn picks_are_deterministic_and_bounded() {
        assert_eq!(pick(10, 3, 7), pick(10, 3, 7));
        assert_ne!(pick(100, 5, 1), pick(100, 5, 2));
        assert_eq!(pick(4, 10, 1), vec![0, 1, 2, 3]);
        assert!(pick(0, 3, 1).is_empty());
    }
}
