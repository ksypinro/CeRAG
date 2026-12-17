//! HTTP for the adapters: one client, TLS to any host but this machine, JSON in and out. Keys travel
//! only in request headers and never appear in errors or logs.

use crate::ModelError;
use serde_json::Value;
use std::time::Duration;

/// A provider endpoint.
#[derive(Debug, Clone)]
pub struct Endpoint {
    base: String,
    http: reqwest::blocking::Client,
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    }
}

impl Endpoint {
    /// An endpoint at `base` (`https://api.example.com`). Plain HTTP only to this machine (tests and
    /// a self-hosted server on the same host) unless `allow_plaintext` (behind a TLS-terminating mesh).
    pub fn new(base: &str, allow_plaintext: bool, timeout: Duration) -> Result<Self, ModelError> {
        Self::build(base, allow_plaintext, timeout, false)
    }

    /// A direct model endpoint that uses neither redirects nor environment proxies.
    pub fn direct(base: &str, timeout: Duration) -> Result<Self, ModelError> {
        Self::build(base, false, timeout, true)
    }

    fn build(base: &str, allow_plaintext: bool, timeout: Duration, direct: bool) -> Result<Self, ModelError> {
        if base.starts_with("http://")
            && !cerag_connectors::tls::is_loopback(host_of(base))
            && !allow_plaintext
        {
            return Err(ModelError::Refused(format!(
                "refusing plain HTTP to {}: use https://",
                host_of(base)
            )));
        }
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err(ModelError::Refused(format!("`{base}` is not an http(s) URL")));
        }
        let tls =
            cerag_connectors::tls::client_config(None).map_err(|e| ModelError::Transport(e.to_string()))?;
        let mut builder = reqwest::blocking::Client::builder()
            .timeout(timeout)
            .tls_backend_preconfigured(tls);
        if direct {
            builder = builder.redirect(reqwest::redirect::Policy::none()).no_proxy();
        }
        let http = builder
            .build()
            .map_err(|e| ModelError::Transport(e.to_string()))?;
        Ok(Self {
            base: base.trim_end_matches('/').to_string(),
            http,
        })
    }

    /// POSTs JSON to `path` with `headers`; the response as JSON.
    pub fn post(&self, path: &str, headers: &[(&str, String)], body: &Value) -> Result<Value, ModelError> {
        let mut req = self.http.post(format!("{}{path}", self.base)).json(body);
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        let resp = req
            .send()
            .map_err(|e| ModelError::Transport(scrub(&e.to_string())))?;
        let status = resp.status();
        let retry = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let text = resp
            .text()
            .map_err(|e| ModelError::Transport(scrub(&e.to_string())))?;
        if status.as_u16() == 429 {
            return Err(ModelError::RateLimited(retry.unwrap_or(1) * 1000));
        }
        if !status.is_success() {
            let excerpt: String = text.chars().take(300).collect();
            return Err(ModelError::Provider(format!("HTTP {status}: {excerpt}")));
        }
        serde_json::from_str(&text).map_err(|e| ModelError::Provider(format!("unreadable response: {e}")))
    }
}

/// Removes anything that looks like a URL query (where some clients put keys) from an error.
fn scrub(e: &str) -> String {
    match e.find('?') {
        Some(i) => format!("{}?…", &e[..i]),
        None => e.to_string(),
    }
}

/// A number from JSON as u64.
pub fn u64_at(v: &Value, path: &[&str]) -> u64 {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_u64().unwrap_or(0)
}

/// A JSON array of numbers as a vector.
pub fn vector(v: &Value) -> Result<Vec<f32>, ModelError> {
    v.as_array()
        .ok_or_else(|| ModelError::Provider("an embedding is not an array".into()))?
        .iter()
        .map(|x| {
            x.as_f64()
                .map(|f| f as f32)
                .ok_or_else(|| ModelError::Provider("an embedding holds a non-number".into()))
        })
        .collect()
}
