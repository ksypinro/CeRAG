//! The gateway (BP-29: SEC-033, SEC-065, SEC-066, CHG-075, REL-051): every model call passes through
//! it, and it decides whether the call may happen at all.
//!
//! For each call:
//! 1. **Approval (REL-051).** An external provider must be approved in the register, with who approved
//!    it and when. Self-hosted models need no approval.
//! 2. **Policy (SEC-065).** The repository's external-processing mode (`none`, `embeddings-only`,
//!    `inference-allowed`) against the provider's data-handling class and the purpose (embedding,
//!    reranking, generation). On servers the tenant's mode decides and the repository's own
//!    configuration can only tighten it ([`effective`]).
//! 3. **Redaction (SEC-066).** Every text goes through [`cerag_classify::ContentView`]: secrets become
//!    markers, hidden characters become visible. A text that cannot be scanned completely is not sent.
//! 4. **Keys (SEC-033).** Keys come from the gateway's key store, per tenant when configured, and are
//!    added to the request at the last moment. They are never logged, never in errors, and never given
//!    to sandboxes or models.
//! 5. **Metering.** Tokens and cost are recorded with their attribution (NFR-050).
//! 6. **Spend cap.** With a [`SpendCap`], an external call is sent only when its estimated cost fits
//!    under the cap after everything already spent, which a ledger file keeps across processes. A model
//!    without a known price is refused under a cap: nothing is sent whose cost cannot be bounded.
//!
//! A refused call sends nothing.

use crate::{
    ChatProvider, ChatRequest, ChatResponse, DataClass, EmbedRequest, EmbedResponse, EmbeddingProvider,
    InputType, ModelError, ModelInfo, Reranker,
};
use cerag_core::config::ExternalProcessing;
use cerag_telemetry::cost::{Attribution, CostKind, CostMeter, PriceRef};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// What a call is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Embedding chunks or queries.
    Embedding,
    /// Reranking candidates.
    Rerank,
    /// Generating text.
    Generation,
}

/// Whether content from a repository in `mode` may go to a provider of `class` for `purpose`.
pub fn allowed(mode: ExternalProcessing, class: DataClass, purpose: Purpose) -> bool {
    match class {
        DataClass::SelfHosted => true,
        DataClass::EmbeddingsOnly => {
            purpose != Purpose::Generation
                && matches!(
                    mode,
                    ExternalProcessing::EmbeddingsOnly | ExternalProcessing::InferenceAllowed
                )
        }
        DataClass::InferenceAllowed => match purpose {
            Purpose::Generation => mode == ExternalProcessing::InferenceAllowed,
            _ => matches!(
                mode,
                ExternalProcessing::EmbeddingsOnly | ExternalProcessing::InferenceAllowed
            ),
        },
    }
}

/// The stricter of the tenant's mode and the repository's own (a repository can tighten its policy,
/// never loosen it: its configuration is content anyone with write access can change).
pub fn effective(tenant: ExternalProcessing, repo: Option<ExternalProcessing>) -> ExternalProcessing {
    let rank = |m: ExternalProcessing| match m {
        ExternalProcessing::None => 0,
        ExternalProcessing::EmbeddingsOnly => 1,
        ExternalProcessing::InferenceAllowed => 2,
    };
    match repo {
        Some(r) if rank(r) < rank(tenant) => r,
        _ => tenant,
    }
}

/// One provider in the register (`docs/providers.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    /// Provider name.
    pub provider: String,
    /// Its data-handling class, as approved.
    pub data_class: DataClass,
    /// Who approved it (legal or privacy).
    pub approved_by: String,
    /// When (`YYYY-MM-DD`).
    pub approved_on: String,
}

/// The approved providers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Register {
    entries: BTreeMap<String, Approval>,
}

impl Register {
    /// A register of these approvals; entries without an approver or a date are ignored.
    pub fn new(approvals: impl IntoIterator<Item = Approval>) -> Self {
        Self {
            entries: approvals
                .into_iter()
                .filter(|a| !a.approved_by.trim().is_empty() && !a.approved_on.trim().is_empty())
                .map(|a| (a.provider.clone(), a))
                .collect(),
        }
    }

    /// The class a model may be used as: self-hosted models as themselves; external ones as their
    /// approval says, and never more than the model declares.
    pub fn class_of(&self, info: &ModelInfo) -> Result<DataClass, ModelError> {
        if info.data_class == DataClass::SelfHosted {
            return Ok(DataClass::SelfHosted);
        }
        let a = self.entries.get(&info.provider).ok_or_else(|| {
            ModelError::Refused(format!(
                "provider {} is not approved in the data-handling register (REL-051)",
                info.provider
            ))
        })?;
        if a.data_class == DataClass::SelfHosted {
            return Err(ModelError::Refused(format!(
                "provider {} is external but registered as self-hosted",
                info.provider
            )));
        }
        // The narrower of the two.
        Ok(
            if a.data_class == DataClass::EmbeddingsOnly || info.data_class == DataClass::EmbeddingsOnly {
                DataClass::EmbeddingsOnly
            } else {
                DataClass::InferenceAllowed
            },
        )
    }
}

/// A provider key. Its `Debug` shows nothing.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Wraps a key.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// Where keys come from.
pub trait KeyStore: Send + Sync {
    /// The key for `provider` when calling for `tenant`.
    fn key(&self, tenant: &str, provider: &str) -> Option<Secret>;
}

/// Keys from environment variables: `CERAG_KEY_<PROVIDER>` (upper case, `-` as `_`), overridden per
/// tenant by `CERAG_KEY_<PROVIDER>__<TENANT>`.
#[derive(Debug, Default)]
pub struct EnvKeys;

fn env_name(provider: &str) -> String {
    provider
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

impl KeyStore for EnvKeys {
    fn key(&self, tenant: &str, provider: &str) -> Option<Secret> {
        let base = format!("CERAG_KEY_{}", env_name(provider));
        std::env::var(format!("{base}__{}", env_name(tenant)))
            .or_else(|_| std::env::var(&base))
            .ok()
            .filter(|k| !k.is_empty())
            .map(Secret::new)
    }
}

/// Keys held in memory (tests, and a control plane that loads them from its secret store).
#[derive(Debug, Default)]
pub struct MemoryKeys(pub BTreeMap<(String, String), Secret>);

impl KeyStore for MemoryKeys {
    fn key(&self, tenant: &str, provider: &str) -> Option<Secret> {
        self.0
            .get(&(tenant.to_string(), provider.to_string()))
            .or_else(|| self.0.get(&(String::new(), provider.to_string())))
            .cloned()
    }
}

/// Redacts a text for sending (SEC-066): secrets become markers and hidden characters visible. Refused
/// when the scanner could not cover the whole text.
pub fn redact(text: &str) -> Result<String, ModelError> {
    let scan = cerag_classify::scan(text.as_bytes());
    let view = cerag_classify::ContentView::new(text, &scan, cerag_classify::ClassSet::default())
        .map_err(|w| ModelError::Refused(format!("content withheld: {w:?}")))?;
    Ok(view.render(&cerag_classify::RenderOptions {
        reveal_invisible: true,
        max_line_chars: usize::MAX,
    }))
}

/// Who a call is for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caller {
    /// Tenant.
    pub tenant: String,
    /// The repository whose content is sent.
    pub repo: String,
    /// Task class, for attribution.
    pub task_class: Option<String>,
    /// Task, for attribution.
    pub task_id: Option<String>,
}

/// One external call's spend, as a ledger line. No content: who, what for, how much.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spend {
    /// Unix seconds.
    pub at: u64,
    /// Provider.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Purpose.
    pub purpose: Purpose,
    /// Tokens billed (reported by the provider, else estimated).
    pub tokens: u64,
    /// US dollars.
    pub usd: f64,
}

/// A hard limit on external model spend (the development budget, Section 1.5 of the plan). The ledger
/// file, when given, holds every call's [`Spend`] as a JSON line, so that the limit covers every
/// process that shares it.
#[derive(Debug)]
pub struct SpendCap {
    limit_usd: f64,
    ledger: Option<PathBuf>,
    spent: Mutex<f64>,
}

impl SpendCap {
    /// A cap of `limit_usd`, counting what `ledger` already records.
    pub fn new(limit_usd: f64, ledger: Option<PathBuf>) -> std::io::Result<Self> {
        let mut spent = 0.0;
        if let Some(p) = &ledger
            && p.exists()
        {
            for line in std::fs::read_to_string(p)?
                .lines()
                .filter(|l| !l.trim().is_empty())
            {
                let s: Spend = serde_json::from_str(line)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                spent += s.usd;
            }
        }
        Ok(Self {
            limit_usd,
            ledger,
            spent: Mutex::new(spent),
        })
    }

    /// Dollars spent so far, this process and the ledger's.
    pub fn spent(&self) -> f64 {
        *self.spent.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The limit.
    pub fn limit(&self) -> f64 {
        self.limit_usd
    }

    fn check(&self, provider: &str, estimate: f64) -> Result<(), ModelError> {
        let spent = self.spent();
        if spent + estimate > self.limit_usd {
            return Err(ModelError::Refused(format!(
                "spend cap: ${spent:.4} spent of ${:.2}; this call to {provider} would cost about ${estimate:.4}",
                self.limit_usd
            )));
        }
        Ok(())
    }

    fn record(&self, s: Spend) {
        // The line is written whole, in one write, while the lock is held: concurrent callers (BP-53's
        // parallel workers) must not interleave their lines.
        let mut spent = self.spent.lock().unwrap_or_else(|e| e.into_inner());
        *spent += s.usd;
        if let Some(p) = &self.ledger {
            let line = format!("{}\n", serde_json::to_string(&s).unwrap_or_default());
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .and_then(|mut f| f.write_all(line.as_bytes()));
            if let Err(e) = written {
                tracing::error!(error = %e, "the spend ledger could not be written");
            }
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Counters.
#[derive(Debug, Default)]
pub struct GatewayStats {
    /// Calls sent to external providers.
    pub external_calls: AtomicU64,
    /// Calls to self-hosted models.
    pub self_hosted_calls: AtomicU64,
    /// Calls refused.
    pub refused: AtomicU64,
    /// Secrets redacted from outgoing text.
    pub redacted_texts: AtomicU64,
}

/// The gateway.
pub struct Gateway {
    register: Register,
    keys: Arc<dyn KeyStore>,
    policy: Arc<dyn Fn(&Caller) -> ExternalProcessing + Send + Sync>,
    meter: Option<Arc<CostMeter>>,
    cap: Option<Arc<SpendCap>>,
    /// Counters.
    pub stats: GatewayStats,
}

impl std::fmt::Debug for Gateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gateway")
            .field("register", &self.register)
            .finish()
    }
}

impl Gateway {
    /// A gateway. `policy` gives a caller's repository's effective external-processing mode.
    pub fn new(
        register: Register,
        keys: Arc<dyn KeyStore>,
        policy: Arc<dyn Fn(&Caller) -> ExternalProcessing + Send + Sync>,
    ) -> Self {
        Self {
            register,
            keys,
            policy,
            meter: None,
            cap: None,
            stats: GatewayStats::default(),
        }
    }

    /// Records every call's cost in `meter`.
    pub fn with_meter(mut self, meter: Arc<CostMeter>) -> Self {
        self.meter = Some(meter);
        self
    }

    /// Limits external spend to `cap`.
    pub fn with_cap(mut self, cap: Arc<SpendCap>) -> Self {
        self.cap = Some(cap);
        self
    }

    /// Before an external call under a cap: its estimated cost must fit. `per_mtok` is the price per
    /// million tokens.
    fn reserve(
        &self,
        info: &ModelInfo,
        external: bool,
        tokens: u64,
        per_mtok: Option<f64>,
    ) -> Result<(), ModelError> {
        let Some(cap) = self.cap.as_ref().filter(|_| external) else {
            return Ok(());
        };
        let Some(p) = per_mtok else {
            self.stats.refused.fetch_add(1, Ordering::Relaxed);
            return Err(ModelError::Refused(format!(
                "spend cap: {}/{} has no known price, so its cost cannot be bounded",
                info.provider, info.id
            )));
        };
        cap.check(&info.provider, tokens as f64 * p / 1e6)
            .inspect_err(|_| {
                self.stats.refused.fetch_add(1, Ordering::Relaxed);
            })
    }

    fn spend(&self, info: &ModelInfo, external: bool, purpose: Purpose, tokens: u64, per_mtok: Option<f64>) {
        if let (Some(cap), true, Some(p)) = (&self.cap, external, per_mtok) {
            cap.record(Spend {
                at: now(),
                provider: info.provider.clone(),
                model: info.id.clone(),
                purpose,
                tokens,
                usd: tokens as f64 * p / 1e6,
            });
        }
    }

    /// Decides a call: the key to use (`None` for self-hosted), or why not.
    fn admit(
        &self,
        info: &ModelInfo,
        caller: &Caller,
        purpose: Purpose,
    ) -> Result<Option<Secret>, ModelError> {
        let refuse = |e: ModelError| {
            self.stats.refused.fetch_add(1, Ordering::Relaxed);
            cerag_telemetry::recorder::count("models.refused", &[("provider", &info.provider)], 1);
            Err(e)
        };
        let class = match self.register.class_of(info) {
            Ok(c) => c,
            Err(e) => return refuse(e),
        };
        let mode = (self.policy)(caller);
        if !allowed(mode, class, purpose) {
            return refuse(ModelError::Refused(format!(
                "repository {} allows {:?} external processing; provider {} ({:?}) may not receive it for {:?}",
                caller.repo, mode, info.provider, class, purpose
            )));
        }
        if class == DataClass::SelfHosted {
            self.stats.self_hosted_calls.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }
        match self.keys.key(&caller.tenant, &info.provider) {
            Some(k) => {
                self.stats.external_calls.fetch_add(1, Ordering::Relaxed);
                Ok(Some(k))
            }
            None => refuse(ModelError::Refused(format!(
                "no key for provider {}",
                info.provider
            ))),
        }
    }

    fn redact_all(&self, texts: &[String]) -> Result<Vec<String>, ModelError> {
        texts
            .iter()
            .map(|t| {
                let r = redact(t)?;
                if r != *t {
                    self.stats.redacted_texts.fetch_add(1, Ordering::Relaxed);
                }
                Ok(r)
            })
            .collect()
    }

    fn meter(&self, info: &ModelInfo, caller: &Caller, kind: CostKind, units: u64, per_mtok: Option<f64>) {
        let Some(m) = &self.meter else { return };
        let side = if kind == CostKind::ModelOutputTokens {
            "out"
        } else {
            "in"
        };
        let price = match per_mtok {
            Some(p) => PriceRef::known(format!("{}/{}/{side}", info.provider, info.id), p / 1e6),
            None => PriceRef::unknown(format!("{}/{}/{side}", info.provider, info.id)),
        };
        m.record_cost(
            kind,
            units as f64,
            &price,
            &Attribution {
                tenant: caller.tenant.clone(),
                repo: Some(caller.repo.clone()),
                task_class: caller.task_class.clone(),
                task_id: caller.task_id.clone(),
            },
        );
    }

    /// Embeds texts for a caller.
    pub fn embed(
        &self,
        model: &dyn EmbeddingProvider,
        caller: &Caller,
        texts: &[String],
        input_type: InputType,
        dimensions: Option<u32>,
    ) -> Result<EmbedResponse, ModelError> {
        let info = model.info();
        let key = self.admit(info, caller, Purpose::Embedding)?;
        let inputs = self.redact_all(texts)?;
        let estimate = crate::adapters::estimate_tokens(&inputs);
        self.reserve(info, key.is_some(), estimate, info.usd_per_mtok_in)?;
        let resp = model.embed(
            &EmbedRequest {
                inputs,
                input_type,
                dimensions,
            },
            key.as_ref().map(Secret::expose),
        )?;
        let billed = if resp.input_tokens > 0 {
            resp.input_tokens
        } else {
            estimate
        };
        self.spend(
            info,
            key.is_some(),
            Purpose::Embedding,
            billed,
            info.usd_per_mtok_in,
        );
        self.meter(
            info,
            caller,
            CostKind::EmbeddingTokens,
            resp.input_tokens,
            info.usd_per_mtok_in,
        );
        Ok(resp)
    }

    /// Reranks documents for a caller.
    pub fn rerank(
        &self,
        model: &dyn Reranker,
        caller: &Caller,
        query: &str,
        documents: &[String],
    ) -> Result<Vec<f32>, ModelError> {
        let info = model.info();
        let key = self.admit(info, caller, Purpose::Rerank)?;
        let query = redact(query)?;
        let docs = self.redact_all(documents)?;
        // Token-priced rerankers bill the query with every document.
        let estimate = crate::adapters::estimate_tokens(&docs)
            + crate::adapters::estimate_tokens(std::slice::from_ref(&query)) * docs.len() as u64;
        let per_token = model.priced_per_token();
        if per_token {
            self.reserve(info, key.is_some(), estimate, info.usd_per_mtok_in)?;
        } else {
            // Priced per call: `usd_per_mtok_in` is the price of one call, as a million tokens'.
            self.reserve(info, key.is_some(), 1_000_000, info.usd_per_mtok_in)?;
        }
        let (out, tokens) = model.rerank_metered(&query, &docs, key.as_ref().map(Secret::expose))?;
        if per_token {
            let billed = tokens.unwrap_or(estimate);
            self.spend(info, key.is_some(), Purpose::Rerank, billed, info.usd_per_mtok_in);
            self.meter(
                info,
                caller,
                CostKind::RerankCalls,
                1,
                info.usd_per_mtok_in.map(|p| p * billed as f64),
            );
        } else {
            self.spend(
                info,
                key.is_some(),
                Purpose::Rerank,
                1_000_000,
                info.usd_per_mtok_in,
            );
            self.meter(
                info,
                caller,
                CostKind::RerankCalls,
                1,
                info.usd_per_mtok_in.map(|p| p * 1e6),
            );
        }
        Ok(out)
    }

    /// One chat turn for a caller.
    pub fn complete(
        &self,
        model: &dyn ChatProvider,
        caller: &Caller,
        req: &ChatRequest,
    ) -> Result<ChatResponse, ModelError> {
        let info = model.info();
        let key = self.admit(info, caller, Purpose::Generation)?;
        let mut req = req.clone();
        req.system = redact(&req.system)?;
        for m in &mut req.messages {
            m.content = redact(&m.content)?;
        }
        if key.is_some() && self.cap.is_some() {
            let mut texts = vec![req.system.clone()];
            texts.extend(req.messages.iter().map(|m| m.content.clone()));
            let est_in = crate::adapters::estimate_tokens(&texts);
            let usd = |t: u64, p: Option<f64>| p.map(|p| t as f64 * p);
            // Input and the most output the request allows, at their own prices.
            let combined = match (
                usd(est_in, info.usd_per_mtok_in),
                usd(u64::from(req.max_tokens), info.usd_per_mtok_out),
            ) {
                (Some(a), Some(b)) => Some((a + b) / est_in.max(1) as f64),
                _ => None,
            };
            self.reserve(info, true, est_in.max(1), combined)?;
        }
        let resp = model.complete(&req, key.as_ref().map(Secret::expose))?;
        if key.is_some()
            && let (Some(pi), Some(po)) = (info.usd_per_mtok_in, info.usd_per_mtok_out)
        {
            let usd_total = (resp.input_tokens as f64 * pi + resp.output_tokens as f64 * po) / 1e6;
            let tokens = resp.input_tokens + resp.output_tokens;
            self.spend(
                info,
                true,
                Purpose::Generation,
                tokens.max(1),
                Some(usd_total * 1e6 / tokens.max(1) as f64),
            );
        }
        self.meter(
            info,
            caller,
            CostKind::ModelInputTokens,
            resp.input_tokens,
            info.usd_per_mtok_in,
        );
        self.meter(
            info,
            caller,
            CostKind::ModelOutputTokens,
            resp.output_tokens,
            info.usd_per_mtok_out,
        );
        cerag_telemetry::recorder::count(
            "model.input_tokens",
            &[("client", &info.provider), ("source", "cache_read")],
            resp.cache_read_tokens,
        );
        cerag_telemetry::recorder::count(
            "model.input_tokens",
            &[("client", &info.provider), ("source", "uncached")],
            resp.input_tokens.saturating_sub(resp.cache_read_tokens),
        );
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_matrix() {
        use DataClass::*;
        use ExternalProcessing as E;
        use Purpose::*;
        for p in [Embedding, Rerank, Generation] {
            for m in [E::None, E::EmbeddingsOnly, E::InferenceAllowed] {
                assert!(allowed(m, SelfHosted, p), "self-hosted is always allowed");
            }
            assert!(!allowed(E::None, EmbeddingsOnly, p));
            assert!(!allowed(E::None, InferenceAllowed, p));
        }
        assert!(allowed(E::EmbeddingsOnly, EmbeddingsOnly, Embedding));
        assert!(allowed(E::EmbeddingsOnly, InferenceAllowed, Rerank));
        assert!(!allowed(E::EmbeddingsOnly, InferenceAllowed, Generation));
        assert!(!allowed(E::InferenceAllowed, EmbeddingsOnly, Generation));
        assert!(allowed(E::InferenceAllowed, InferenceAllowed, Generation));
        // A repository can tighten, not loosen.
        assert_eq!(
            effective(E::EmbeddingsOnly, Some(E::InferenceAllowed)),
            E::EmbeddingsOnly
        );
        assert_eq!(effective(E::InferenceAllowed, Some(E::None)), E::None);
        assert_eq!(effective(E::EmbeddingsOnly, None), E::EmbeddingsOnly);
    }

    #[test]
    fn redaction_masks_secrets_and_keys_never_show() {
        let text = "let key = \"AKIAIOSFODNN7EXAMPLE\";\nlet b = 1;\n";
        let r = redact(text).unwrap();
        assert!(!r.contains("AKIAIOSFODNN7EXAMPLE"), "{r}");
        assert!(r.contains("let b = 1;"));
        assert_eq!(format!("{:?}", Secret::new("sk-live-123")), "Secret(…)");
    }
}
