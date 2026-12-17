//! Generated text as a retrieval field (ING-094): a BM25 index over chunk descriptions, or over file
//! summaries, whose hits point at the code the artefact cites. Search fuses its hits with the other
//! paths by reciprocal rank; the layer stays off until its ablation passes (RET-040).

use crate::{Artefact, Level};
use cerag_lexical::tokenize::text_tokens;
use std::collections::{BTreeMap, HashMap};

const K1: f64 = 1.2;
const B: f64 = 0.75;

/// Where a hit points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Path.
    pub path: String,
    /// Blob the artefact cites.
    pub blob: String,
    /// First line; 0 for a whole file.
    pub start_line: u32,
    /// Last line; 0 for a whole file.
    pub end_line: u32,
    /// Artefact key.
    pub key: String,
}

/// A BM25 index over one level's generated text.
#[derive(Debug, Default)]
pub struct TextIndex {
    docs: Vec<Target>,
    lens: Vec<u32>,
    avg: f64,
    postings: HashMap<String, Vec<(u32, u32)>>,
}

impl TextIndex {
    /// Index the artefacts of `level`: chunk descriptions point at their chunk, file summaries at
    /// their file.
    pub fn build<'a>(artefacts: impl IntoIterator<Item = &'a Artefact>, level: Level) -> Self {
        let mut ix = TextIndex::default();
        for a in artefacts.into_iter().filter(|a| a.level == level) {
            let target = match level {
                Level::Chunk => {
                    let Some(c) = a.sentences.first().and_then(|s| s.citations.first()) else {
                        continue;
                    };
                    Target {
                        path: c.path.clone(),
                        blob: c.blob.clone(),
                        start_line: c.start_line,
                        end_line: c.end_line,
                        key: a.key.clone(),
                    }
                }
                _ => {
                    let Some(c) = a.citations().into_iter().find(|c| c.path == a.subject) else {
                        continue;
                    };
                    Target {
                        path: a.subject.clone(),
                        blob: c.blob.clone(),
                        start_line: 0,
                        end_line: 0,
                        key: a.key.clone(),
                    }
                }
            };
            let tokens = text_tokens(&a.text());
            let doc = ix.docs.len() as u32;
            let mut tf: BTreeMap<String, u32> = BTreeMap::new();
            for t in &tokens {
                *tf.entry(t.clone()).or_default() += 1;
            }
            for (t, n) in tf {
                ix.postings.entry(t).or_default().push((doc, n));
            }
            ix.lens.push(tokens.len() as u32);
            ix.docs.push(target);
        }
        let total: u64 = ix.lens.iter().map(|&l| u64::from(l)).sum();
        ix.avg = if ix.docs.is_empty() {
            0.0
        } else {
            total as f64 / ix.docs.len() as f64
        };
        ix
    }

    /// Documents indexed.
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    /// Whether nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// The best `limit` targets for `query`, best first; ties by path and line.
    pub fn search(&self, query: &str, limit: usize) -> Vec<(f64, &Target)> {
        let n = self.docs.len() as f64;
        let mut scores: HashMap<u32, f64> = HashMap::new();
        let mut terms = text_tokens(query);
        terms.sort();
        terms.dedup();
        for t in terms {
            let Some(list) = self.postings.get(&t) else {
                continue;
            };
            let idf = ((n - list.len() as f64 + 0.5) / (list.len() as f64 + 0.5) + 1.0).ln();
            for &(doc, tf) in list {
                let len = f64::from(self.lens[doc as usize]);
                let tf = f64::from(tf);
                let norm = tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * len / self.avg.max(1.0)));
                *scores.entry(doc).or_default() += idf * norm;
            }
        }
        let mut ranked: Vec<(f64, &Target)> = scores
            .into_iter()
            .map(|(d, s)| (s, &self.docs[d as usize]))
            .collect();
        ranked.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.1.path.cmp(&b.1.path))
                .then_with(|| a.1.start_line.cmp(&b.1.start_line))
        });
        ranked.truncate(limit);
        ranked
    }
}

/// A repository's generated retrieval fields.
#[derive(Debug, Default)]
pub struct Retrieval {
    /// Chunk descriptions (ING-094).
    pub descriptions: TextIndex,
    /// File summaries, as a file-level field (ING-093's retrieval proxy).
    pub summaries: TextIndex,
}

impl Retrieval {
    /// Build both fields from valid artefacts.
    pub fn build(artefacts: &[Artefact]) -> Self {
        Self {
            descriptions: TextIndex::build(artefacts, Level::Chunk),
            summaries: TextIndex::build(artefacts, Level::File),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Citation, Evidence, Kind, artefact, cite};
    use cerag_core::trust::TrustClass;

    fn desc(path: &str, lines: (u32, u32), text: &str, level: Level) -> Artefact {
        let ev = [Evidence {
            citations: vec![Citation {
                path: path.into(),
                blob: "b".into(),
                start_line: lines.0,
                end_line: lines.1,
            }],
            text: "code".into(),
            trust: TrustClass::UnreviewedRepo,
            code: true,
        }];
        let kind = if level == Level::Chunk {
            Kind::Description
        } else {
            Kind::Summary
        };
        let subject = if level == Level::Chunk {
            format!("{path}#{}", lines.0)
        } else {
            path.to_string()
        };
        artefact(
            kind,
            level,
            &subject,
            "acme/app",
            "m",
            &ev,
            cite(&[(text.into(), vec![1])], &ev).unwrap(),
        )
    }

    #[test]
    fn descriptions_bridge_question_words_to_code() {
        let arts = [
            desc(
                "src/net.rs",
                (10, 30),
                "Waits longer after each failed request before trying again.",
                Level::Chunk,
            ),
            desc(
                "src/db.rs",
                (1, 9),
                "Opens a pooled database connection.",
                Level::Chunk,
            ),
            desc(
                "src/db.rs",
                (0, 0),
                "Database access and connection pooling.",
                Level::File,
            ),
        ];
        let r = Retrieval::build(&arts);
        assert_eq!((r.descriptions.len(), r.summaries.len()), (2, 1));
        let hits = r.descriptions.search("retry a failed request after waiting", 5);
        assert_eq!(hits[0].1.path, "src/net.rs");
        assert_eq!((hits[0].1.start_line, hits[0].1.end_line), (10, 30));
        let files = r.summaries.search("database pooling", 5);
        assert_eq!(
            (files[0].1.path.as_str(), files[0].1.start_line),
            ("src/db.rs", 0)
        );
        assert!(r.descriptions.search("zebra", 5).is_empty());
    }
}
