//! The embedding pipeline (BP-29: RET-038, RET-039, INC-015, NFR-052).
//!
//! - **Exclusions (RET-039).** Chunks of generated, vendored, lockfile, binary or sensitive files are
//!   never embedded.
//! - **Cache (RET-038).** A vector is stored under a key derived from the embedded text (the chunk with
//!   its header), the model's identity and version, the dimensions and the precision. Only texts never
//!   embedded before are sent (INC-015); a model upgrade is a new key space, so new vectors are built
//!   beside the old ones.
//! - **Batching.** Inputs are sent in batches bounded by count and by estimated tokens; identical texts
//!   in one run are sent once.
//! - **Rate limits.** At most a set number of requests a minute; a provider's `429` is retried after
//!   its `Retry-After`, a few times.
//! - **Metering.** The gateway records tokens and cost per call (NFR-050).
//! - **Quantization (NFR-052).** Vectors are stored as 32-bit floats or as 8-bit integers with a scale.

use crate::gateway::{Caller, Gateway};
use crate::{EmbeddingProvider, InputType, ModelError, Quantization};
use cerag_cas::{SegmentKey, SegmentStore};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// One chunk to embed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// Chunk id.
    pub chunk_id: String,
    /// The text embedded: the chunk's header and content (`cerag_chunk::embedding_text`).
    pub text: String,
    /// Its file's class bits (`cerag_classify::class`).
    pub classes: u32,
}

/// Why a chunk is not embedded, when it is not (RET-039).
pub fn excluded(classes: u32) -> Option<&'static str> {
    use cerag_classify::class;
    let set = cerag_classify::ClassSet(classes);
    [
        (class::SENSITIVE, "sensitive"),
        (class::BINARY, "binary"),
        (class::LFS_POINTER, "binary"),
        (class::GENERATED, "generated"),
        (class::VENDORED, "vendored"),
        (class::LOCKFILE, "lockfile"),
        (class::IGNORED, "ignored"),
    ]
    .into_iter()
    .find(|(bit, _)| set.has(*bit))
    .map(|(_, why)| why)
}

/// Settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Options {
    /// Inputs per request.
    pub batch_inputs: usize,
    /// Estimated tokens per request.
    pub batch_tokens: usize,
    /// Requests per minute; `0` is unlimited.
    pub requests_per_minute: u32,
    /// Dimensions, when the model offers several.
    pub dimensions: Option<u32>,
    /// Storage precision.
    pub quantization: Quantization,
    /// Retries after a `429`.
    pub retries: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            batch_inputs: 64,
            batch_tokens: 16_000,
            requests_per_minute: 0,
            dimensions: None,
            quantization: Quantization::F32,
            retries: 3,
        }
    }
}

/// A stored vector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Stored {
    /// 32-bit floats.
    F32(Vec<f32>),
    /// 8-bit integers; value = byte × scale.
    I8 {
        /// Scale.
        scale: f32,
        /// Values.
        data: Vec<i8>,
    },
}

impl Stored {
    /// Stores `v` at a precision.
    pub fn new(v: &[f32], q: Quantization) -> Self {
        match q {
            Quantization::F32 => Stored::F32(v.to_vec()),
            Quantization::I8 => {
                let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
                let scale = if max > 0.0 { max / 127.0 } else { 1.0 };
                Stored::I8 {
                    scale,
                    data: v
                        .iter()
                        .map(|x| (x / scale).round().clamp(-127.0, 127.0) as i8)
                        .collect(),
                }
            }
        }
    }

    /// The vector as floats.
    pub fn to_f32(&self) -> Vec<f32> {
        match self {
            Stored::F32(v) => v.clone(),
            Stored::I8 { scale, data } => data.iter().map(|b| f32::from(*b) * scale).collect(),
        }
    }
}

/// The cache key of a text's vector under a model, dimensions and precision.
pub fn cache_key(model: &str, dimensions: Option<u32>, q: Quantization, text: &str) -> SegmentKey {
    let mut h = blake3::Hasher::new_derive_key("cerag embedding cache v1");
    for part in [
        model.as_bytes(),
        &dimensions.unwrap_or(0).to_le_bytes(),
        &[q as u8],
        text.as_bytes(),
    ] {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    SegmentKey::of_content("cerag embedding v1", h.finalize().as_bytes())
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Chunks considered.
    pub chunks: usize,
    /// Not embedded, by reason.
    pub excluded: BTreeMap<String, usize>,
    /// Served from the cache.
    pub cached: usize,
    /// Embedded now.
    pub embedded: usize,
    /// Requests sent.
    pub requests: usize,
    /// Tokens billed.
    pub tokens: u64,
    /// Inputs cut to the model's input limit.
    #[serde(default)]
    pub truncated: usize,
}

impl Report {
    /// Share of embeddable chunks served from the cache.
    pub fn hit_rate(&self) -> f64 {
        let n = self.cached + self.embedded;
        if n == 0 {
            1.0
        } else {
            self.cached as f64 / n as f64
        }
    }
}

/// Whether an error is worth retrying: a server-side failure or a transport error.
pub fn transient(e: &ModelError) -> bool {
    match e {
        ModelError::Transport(_) => true,
        ModelError::Provider(m) => m.starts_with("HTTP 5"),
        _ => false,
    }
}

/// Embeds `inputs` through the gateway, reusing cached vectors. Returns each embedded chunk's vector
/// key, in input order (excluded chunks are left out), and what was done. A refusal stops the run
/// before anything is sent for the refused batch.
pub fn run<S: SegmentStore>(
    gateway: &Gateway,
    model: &dyn EmbeddingProvider,
    caller: &Caller,
    store: &S,
    inputs: &[Input],
    opts: &Options,
) -> Result<(Vec<(String, SegmentKey)>, Report), ModelError> {
    let info = model.info();
    let model_key = info.key();
    // The dimensions the vectors will have: the requested ones, else the model's default, so that one
    // model identity at two sizes never shares a cache entry.
    let dimensions = opts.dimensions.or_else(|| info.dimensions.first().copied());
    let mut report = Report {
        chunks: inputs.len(),
        ..Default::default()
    };
    let mut out = Vec::new();
    // Texts to embed, once each, cut to the model's input limit at two bytes a token. Code tokenizes
    // far denser than prose (a WordPiece model passed 513 tokens for 1,536 bytes of Python), so the cut
    // is conservative: the provider must never refuse the input.
    let limit = (info.max_input_tokens as usize).saturating_mul(2).max(1);
    let mut todo: Vec<(&str, SegmentKey)> = Vec::new();
    let mut seen: HashMap<SegmentKey, ()> = HashMap::new();
    for i in inputs {
        if let Some(why) = excluded(i.classes) {
            *report.excluded.entry(why.to_string()).or_default() += 1;
            continue;
        }
        let key = cache_key(&model_key, dimensions, opts.quantization, &i.text);
        out.push((i.chunk_id.clone(), key));
        if seen.insert(key, ()).is_some() {
            report.cached += 1;
            continue;
        }
        if store
            .contains(&key)
            .map_err(|e| ModelError::Transport(e.to_string()))?
        {
            report.cached += 1;
        } else {
            let mut t = i.text.as_str();
            if info.max_input_tokens > 0 && t.len() > limit {
                let mut cut = limit;
                while !t.is_char_boundary(cut) {
                    cut -= 1;
                }
                t = &t[..cut];
                report.truncated += 1;
            }
            todo.push((t, key));
        }
    }
    // Batches by count and estimated tokens.
    let mut batches: Vec<Vec<(&str, SegmentKey)>> = Vec::new();
    let mut cur: Vec<(&str, SegmentKey)> = Vec::new();
    let mut cur_tokens = 0;
    for (t, k) in todo {
        let est = t.len().div_ceil(4).max(1);
        if !cur.is_empty() && (cur.len() >= opts.batch_inputs || cur_tokens + est > opts.batch_tokens) {
            batches.push(std::mem::take(&mut cur));
            cur_tokens = 0;
        }
        cur.push((t, k));
        cur_tokens += est;
    }
    if !cur.is_empty() {
        batches.push(cur);
    }
    let gap = (opts.requests_per_minute > 0)
        .then(|| Duration::from_secs_f64(60.0 / f64::from(opts.requests_per_minute)));
    let mut last: Option<Instant> = None;
    for batch in batches {
        let texts: Vec<String> = batch.iter().map(|(t, _)| t.to_string()).collect();
        let mut attempt = 0;
        let resp = loop {
            if let (Some(g), Some(l)) = (gap, last)
                && let Some(wait) = g.checked_sub(l.elapsed())
            {
                std::thread::sleep(wait);
            }
            last = Some(Instant::now());
            report.requests += 1;
            match gateway.embed(model, caller, &texts, InputType::Document, opts.dimensions) {
                Err(ModelError::RateLimited(ms)) if attempt < opts.retries => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(ms.min(60_000)));
                }
                // A provider's transient failure (a 5xx from it or its CDN, a dropped connection) is
                // retried with backoff; a refusal or a 4xx is not.
                Err(e) if attempt < opts.retries && transient(&e) => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(1_000 << attempt.min(6)));
                }
                r => break r?,
            }
        };
        report.tokens += resp.input_tokens;
        for ((_, key), v) in batch.iter().zip(&resp.vectors) {
            store
                .put(key, &Stored::new(v, opts.quantization))
                .map_err(|e| ModelError::Transport(e.to_string()))?;
            report.embedded += 1;
        }
    }
    cerag_telemetry::recorder::count("cache.embeddings", &[("result", "hit")], report.cached as u64);
    cerag_telemetry::recorder::count("cache.embeddings", &[("result", "miss")], report.embedded as u64);
    Ok((out, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_server_side_and_transport_failures_are_retried() {
        assert!(transient(&ModelError::Provider(
            "HTTP 520 <unknown status code>: origin error".into()
        )));
        assert!(transient(&ModelError::Provider(
            "HTTP 503 Service Unavailable: busy".into()
        )));
        assert!(transient(&ModelError::Transport("connection reset".into())));
        assert!(!transient(&ModelError::Provider(
            "HTTP 400 Bad Request: too long".into()
        )));
        assert!(!transient(&ModelError::Refused("spend cap".into())));
    }

    #[test]
    fn quantization_round_trips_within_a_step() {
        let v = [0.5f32, -0.25, 0.125, 0.0, -1.0];
        let s = Stored::new(&v, Quantization::I8);
        for (a, b) in s.to_f32().iter().zip(v) {
            assert!((a - b).abs() <= 1.0 / 127.0 + 1e-6, "{a} {b}");
        }
        assert_eq!(Stored::new(&v, Quantization::F32).to_f32(), v);
    }

    #[test]
    fn keys_cover_model_dimensions_precision_and_text() {
        let k = |m: &str, d, q, t: &str| cache_key(m, d, q, t);
        let base = k("local/x@1", None, Quantization::F32, "fn a()");
        assert_eq!(base, k("local/x@1", None, Quantization::F32, "fn a()"));
        assert_ne!(base, k("local/x@2", None, Quantization::F32, "fn a()"));
        assert_ne!(base, k("local/x@1", Some(256), Quantization::F32, "fn a()"));
        assert_ne!(base, k("local/x@1", None, Quantization::I8, "fn a()"));
        assert_ne!(base, k("local/x@1", None, Quantization::F32, "fn b()"));
    }

    #[test]
    fn exclusions() {
        use cerag_classify::class;
        assert_eq!(excluded(class::VENDORED), Some("vendored"));
        assert_eq!(excluded(class::GENERATED | class::TEST), Some("generated"));
        assert_eq!(excluded(class::LOCKFILE), Some("lockfile"));
        assert_eq!(excluded(class::SENSITIVE), Some("sensitive"));
        assert_eq!(excluded(class::TEST), None);
    }
}
