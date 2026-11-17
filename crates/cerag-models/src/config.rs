//! `[models]` in the server configuration (BP-29): providers, the approvals that mirror the data-handling
//! register, the tenant's external-processing mode and per-repository modes, and which model embeds.
//! Keys never appear here: each provider names the environment variable holding it (set from the
//! control plane's secret store), with per-tenant overrides ([`crate::gateway::EnvKeys`]).

use crate::adapters::{local::HashEmbedder, openai::OpenAi, tei::Tei, voyage::Voyage};
use crate::gateway::{Approval, Caller, EnvKeys, Gateway, Register, effective};
use crate::http::Endpoint;
use crate::{DataClass, EmbeddingProvider, ModelError, ModelInfo, ModelKind, Quantization, Similarity};
use cerag_core::config::ExternalProcessing;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// `[models]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelsConfig {
    /// The tenant's external-processing mode; repositories can only tighten it.
    #[serde(default)]
    pub external_processing: ExternalProcessing,
    /// Per-repository modes (catalogue names).
    #[serde(default)]
    pub repos: BTreeMap<String, ExternalProcessing>,
    /// The provider that embeds chunks.
    pub embedding: String,
    /// Providers.
    #[serde(default, rename = "provider")]
    pub providers: Vec<ProviderConfig>,
    /// Approvals: the data-handling register's rows (REL-051).
    #[serde(default, rename = "approval")]
    pub approvals: Vec<Approval>,
}

/// One provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// Name, as in the register.
    pub name: String,
    /// `openai`, `voyage`, `tei` or `local`.
    pub kind: String,
    /// Base URL (not for `local`).
    #[serde(default)]
    pub url: Option<String>,
    /// Model id.
    #[serde(default)]
    pub model: Option<String>,
    /// Model version.
    #[serde(default)]
    pub version: Option<String>,
    /// Dimensions.
    pub dimensions: u32,
    /// The class the provider declares (self-hosted for `tei` and `local`).
    pub data_class: DataClass,
    /// USD per million input tokens.
    #[serde(default)]
    pub usd_per_mtok_in: Option<f64>,
    /// Plain HTTP to a host that is not this machine (behind a mesh).
    #[serde(default)]
    pub allow_plaintext: bool,
}

impl ModelsConfig {
    /// Checks the configuration: the embedding provider exists, self-hosted kinds are self-hosted,
    /// external kinds are not.
    pub fn validate(&self) -> Result<(), String> {
        if !self.providers.iter().any(|p| p.name == self.embedding) {
            return Err(format!(
                "[models] embedding names an unknown provider `{}`",
                self.embedding
            ));
        }
        for p in &self.providers {
            let self_hosted = matches!(p.kind.as_str(), "tei" | "local");
            if !matches!(p.kind.as_str(), "openai" | "voyage" | "tei" | "local") {
                return Err(format!("provider {}: unknown kind `{}`", p.name, p.kind));
            }
            if self_hosted != (p.data_class == DataClass::SelfHosted) {
                return Err(format!(
                    "provider {}: a {} provider must be declared {}",
                    p.name,
                    p.kind,
                    if self_hosted { "self-hosted" } else { "external" }
                ));
            }
            if p.kind != "local" && p.url.is_none() {
                return Err(format!("provider {} needs a url", p.name));
            }
        }
        Ok(())
    }

    /// The gateway: approvals, keys from the environment, and the policy.
    pub fn gateway(&self) -> Gateway {
        let tenant = self.external_processing;
        let repos = self.repos.clone();
        Gateway::new(
            Register::new(self.approvals.clone()),
            Arc::new(EnvKeys),
            Arc::new(move |c: &Caller| effective(tenant, repos.get(&c.repo).copied())),
        )
    }

    /// The embedding model.
    pub fn embedding_model(&self) -> Result<Arc<dyn EmbeddingProvider>, ModelError> {
        let p = self
            .providers
            .iter()
            .find(|p| p.name == self.embedding)
            .ok_or_else(|| ModelError::Refused(format!("no provider {}", self.embedding)))?;
        if p.kind == "local" {
            return Ok(Arc::new(HashEmbedder::new(p.dimensions)));
        }
        let info = ModelInfo {
            provider: p.name.clone(),
            id: p.model.clone().unwrap_or_default(),
            version: p.version.clone().unwrap_or_default(),
            kind: ModelKind::Embedding,
            dimensions: vec![p.dimensions],
            max_input_tokens: 8_192,
            query_instruction: None,
            document_instruction: None,
            similarity: Similarity::Cosine,
            quantization: vec![Quantization::F32, Quantization::I8],
            usd_per_mtok_in: p.usd_per_mtok_in,
            usd_per_mtok_out: None,
            data_class: p.data_class,
        };
        let e = Endpoint::new(
            p.url.as_deref().unwrap_or_default(),
            p.allow_plaintext,
            Duration::from_secs(60),
        )?;
        Ok(match p.kind.as_str() {
            "openai" => Arc::new(OpenAi::new(e, info)),
            "voyage" => Arc::new(Voyage::new(e, info)),
            _ => Arc::new(Tei::new(e, info)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_validates_and_builds() {
        let text = r#"
            external_processing = "embeddings-only"
            embedding = "tei"
            [repos]
            "github.com/acme/vault" = "none"
            [[provider]]
            name = "tei"
            kind = "tei"
            url = "http://127.0.0.1:8080"
            model = "bge-small-en-v1.5"
            version = "a1b2c3"
            dimensions = 384
            data_class = "self-hosted"
            [[provider]]
            name = "openai"
            kind = "openai"
            url = "https://api.openai.com"
            model = "text-embedding-3-small"
            dimensions = 1536
            data_class = "embeddings-only"
            [[approval]]
            provider = "openai"
            data_class = "embeddings-only"
            approved_by = "privacy@acme"
            approved_on = "2026-11-01"
        "#;
        let c: ModelsConfig = toml::from_str(text).unwrap();
        c.validate().unwrap();
        assert_eq!(
            c.embedding_model().unwrap().info().key(),
            "tei/bge-small-en-v1.5@a1b2c3"
        );
        let mut bad = c.clone();
        bad.providers[1].data_class = DataClass::SelfHosted;
        assert!(bad.validate().unwrap_err().contains("must be declared external"));
        let mut bad = c;
        bad.embedding = "nope".into();
        assert!(bad.validate().is_err());
    }
}
