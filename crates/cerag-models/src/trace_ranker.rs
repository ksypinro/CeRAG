//! A small pairwise-trained proxy over query and path metadata (BP-48).

use crate::{DataClass, ModelError, ModelInfo, ModelKind, Reranker, Similarity};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const PROVIDER: &str = "local";
const ID: &str = "cerag-trace-linear";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    schema: u32,
    provider: String,
    id: String,
    version: String,
    tenant: String,
    repos: Vec<String>,
    weights: [f32; 4],
}

/// The active and previous versions in a local side-by-side deployment.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pointer {
    /// Version chosen for new engines. None leaves the default ranker in effect.
    pub active: Option<String>,
    /// Rollback target.
    pub previous: Option<String>,
}

/// The installed model filename. Version names cannot address other files.
pub fn version_path(root: &Path, version: &str) -> Option<PathBuf> {
    (version.len() == 24 && version.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| root.join(format!("{version}.json")))
}

impl Pointer {
    /// Reads the deployment pointer.
    pub fn load(root: &Path) -> Result<Self, std::io::Error> {
        let file = std::fs::File::open(root.join("active.json"))?;
        serde_json::from_reader(file).map_err(std::io::Error::other)
    }
}

/// A tenant-scoped metadata reranker loaded from a versioned training artifact.
pub struct TraceRanker {
    info: ModelInfo,
    artifact: Artifact,
}

impl TraceRanker {
    /// Decodes a trained model and validates its scope, format and bounds.
    pub fn decode(json: &[u8]) -> Result<Self, ModelError> {
        let error = || ModelError::Provider("invalid trace ranker artifact".into());
        let artifact: Artifact = serde_json::from_slice(json).map_err(|_| error())?;
        if artifact.schema != 1
            || artifact.provider != PROVIDER
            || artifact.id != ID
            || version_path(Path::new(""), &artifact.version).is_none()
            || artifact.tenant.is_empty()
            || artifact.repos.is_empty()
            || artifact.weights.iter().any(|w| !w.is_finite() || w.abs() > 100.0)
        {
            return Err(error());
        }
        Ok(Self {
            info: ModelInfo {
                provider: PROVIDER.into(),
                id: ID.into(),
                version: artifact.version.clone(),
                kind: ModelKind::Rerank,
                dimensions: Vec::new(),
                max_input_tokens: 8192,
                query_instruction: None,
                document_instruction: None,
                similarity: Similarity::Dot,
                quantization: Vec::new(),
                usd_per_mtok_in: Some(0.0),
                usd_per_mtok_out: None,
                data_class: DataClass::SelfHosted,
            },
            artifact,
        })
    }

    /// Loads the active version for a new engine.
    pub fn active(root: &Path) -> Option<Self> {
        let version = Pointer::load(root).ok()?.active?;
        let path = version_path(root, &version)?;
        let model = Self::decode(&std::fs::read(path).ok()?).ok()?;
        (model.info.version == version).then_some(model)
    }

    /// Checks the tenant and repository against this model's dataset scope.
    pub fn allows(&self, tenant: &str, repo: &str) -> bool {
        tenant == self.artifact.tenant && self.artifact.repos.iter().any(|r| r == repo)
    }
}

fn words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn features(query: &HashSet<String>, path: &str) -> [f32; 4] {
    let matched = query.intersection(&words(path)).count();
    let leaf = words(path.rsplit('/').next().unwrap_or(""));
    [
        matched as f32 / query.len().max(1) as f32,
        query.intersection(&leaf).count() as f32 / leaf.len().max(1) as f32,
        path.bytes().filter(|&c| c == b'/').count().min(8) as f32 / 8.0,
        if path.ends_with(".rs") { 1.0 } else { 0.0 },
    ]
}

impl Reranker for TraceRanker {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn rerank(&self, query: &str, documents: &[String], _key: Option<&str>) -> Result<Vec<f32>, ModelError> {
        let query = words(query);
        Ok(documents
            .iter()
            .map(|doc| {
                let path = doc
                    .lines()
                    .next()
                    .and_then(|line| line.strip_prefix("path: "))
                    .unwrap_or("");
                features(&query, path)
                    .iter()
                    .zip(self.artifact.weights)
                    .map(|(x, w)| x * w)
                    .sum()
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_trace_model_and_uses_only_path_metadata() {
        let model = TraceRanker::decode(
            br#"{"schema":1,"provider":"local","id":"cerag-trace-linear",
            "version":"123456789012345678901234","tenant":"local","repos":["example/repo"],
            "weights":[1,2,4,8]}"#,
        )
        .unwrap();
        assert!(model.allows("local", "example/repo"));
        assert!(!model.allows("other", "example/repo"));
        assert!(!model.allows("local", "example/private"));
        assert_eq!(model.info().kind, ModelKind::Rerank);
        assert_eq!(
            model
                .rerank(
                    "Find CACHE",
                    &[
                        "path: src/cache.rs\nlanguage: rust\n\nfind".into(),
                        "path: src/other.rs\n\ncache cache cache".into()
                    ],
                    None
                )
                .unwrap(),
            [10.0, 8.5]
        );
        assert!(version_path(Path::new("/tmp"), "../../etc/passwd").is_none());
    }
}
