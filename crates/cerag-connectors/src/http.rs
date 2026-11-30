//! The HTTP client connectors share: TLS, conditional requests, pagination and rate limits.
//!
//! - **Conditional requests.** Every GET remembers its `ETag`; the next request for the same URL sends
//!   `If-None-Match`, and a `304 Not Modified` is answered from the cache. GitHub does not count 304s
//!   against the rate limit, so reconciliation polling stays cheap.
//! - **Rate limits.** A `429`, or a `403` with `X-RateLimit-Remaining: 0` or `Retry-After`, waits for the
//!   window the host names (capped), then retries; past the cap the call fails with
//!   [`HttpError::RateLimited`] so the caller can reschedule.
//! - **Pagination** follows the `Link: <…>; rel="next"` header, which GitHub and GitLab both send.

use crate::tls;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// An HTTP failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// Could not connect, or the response was unreadable.
    Transport(String),
    /// The host refused or failed the request.
    Status {
        /// HTTP status.
        status: u16,
        /// URL.
        url: String,
        /// The start of the response body.
        body: String,
    },
    /// The rate limit is exhausted for longer than the client waits.
    RateLimited {
        /// Seconds until the host allows requests again.
        retry_after_secs: u64,
    },
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Transport(e) => write!(f, "HTTP: {e}"),
            HttpError::Status { status, url, body } => write!(f, "HTTP {status} from {url}: {body}"),
            HttpError::RateLimited { retry_after_secs } => {
                write!(f, "rate limited for {retry_after_secs} s")
            }
        }
    }
}

impl std::error::Error for HttpError {}

/// A response: status, headers (lower-case names) and body.
#[derive(Debug, Clone)]
pub struct Response {
    /// HTTP status.
    pub status: u16,
    /// Headers, names in lower case.
    pub headers: BTreeMap<String, String>,
    /// Body.
    pub body: Vec<u8>,
    /// Answered from the cache after a `304`.
    pub from_cache: bool,
}

impl Response {
    /// The body as JSON.
    pub fn json(&self) -> Result<Value, HttpError> {
        serde_json::from_slice(&self.body).map_err(|e| HttpError::Transport(format!("bad JSON: {e}")))
    }

    /// The `rel="next"` URL of the `Link` header.
    pub fn next_page(&self) -> Option<String> {
        next_link(self.headers.get("link")?)
    }
}

/// The `rel="next"` target of a `Link` header.
pub fn next_link(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params.split(';').any(|p| p.trim() == "rel=\"next\"").then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string()
        })
    })
}

/// Counters, for tests and metrics.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HttpStats {
    /// Requests sent.
    pub requests: u64,
    /// `304` answers served from the cache.
    pub not_modified: u64,
    /// Waits for a rate limit.
    pub rate_limited: u64,
}

/// A cached answer: its ETag, body and headers.
type Cached = (String, Vec<u8>, BTreeMap<String, String>);

/// A client for one host's API.
pub struct Client {
    http: reqwest::blocking::Client,
    tls: rustls::ClientConfig,
    bounded: OnceLock<Result<reqwest::blocking::Client, HttpError>>,
    etags: Mutex<BTreeMap<String, Cached>>,
    /// The longest a call waits for a rate limit before failing.
    pub max_wait: Duration,
    stats: Mutex<HttpStats>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish()
    }
}

/// Pages a listing may span (100 items each: 100,000 items), so a host that keeps sending `next`
/// links cannot hold a worker forever.
pub const MAX_PAGES: usize = 1000;

/// How many cached responses are kept for conditional requests.
const ETAG_ENTRIES: usize = 4096;

impl Client {
    /// A client trusting the platform's roots and, if given, `extra_ca`.
    pub fn new(extra_ca: Option<&std::path::Path>) -> Result<Self, HttpError> {
        Self::build(extra_ca, true)
    }

    /// A client for privileged writes that refuses HTTP redirects.
    pub fn for_writes() -> Result<Self, HttpError> {
        Self::build(None, false)
    }

    fn build(extra_ca: Option<&std::path::Path>, redirects: bool) -> Result<Self, HttpError> {
        let tls = tls::client_config(extra_ca).map_err(|e| HttpError::Transport(e.to_string()))?;
        let mut builder = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("cerag/", env!("CARGO_PKG_VERSION")))
            .tls_backend_preconfigured(tls.clone());
        if !redirects {
            builder = builder
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never());
        }
        let http = builder.build().map_err(|e| HttpError::Transport(e.to_string()))?;
        Ok(Self {
            http,
            tls,
            bounded: OnceLock::new(),
            etags: Mutex::new(BTreeMap::new()),
            max_wait: Duration::from_secs(60),
            stats: Mutex::new(HttpStats::default()),
        })
    }

    /// Counters so far.
    pub fn stats(&self) -> HttpStats {
        *self.stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn count(&self, f: impl FnOnce(&mut HttpStats)) {
        f(&mut self.stats.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// GET with `headers`, conditional on the last ETag for `url`, waiting out rate limits.
    pub fn get(&self, url: &str, headers: &[(&str, String)]) -> Result<Response, HttpError> {
        self.send(reqwest::Method::GET, url, headers, None, true)
    }

    /// Bounded CI reads. Redirects to approved storage receive no API headers, and bodies are
    /// neither cached nor copied into errors.
    pub(crate) fn ci_get(
        &self,
        initial: &reqwest::Url,
        headers: &[(&str, String)],
        cap: u64,
        storage: bool,
    ) -> Result<Response, HttpError> {
        let client = self
            .bounded
            .get_or_init(|| {
                reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(20))
                    .user_agent(concat!("cerag/", env!("CARGO_PKG_VERSION")))
                    .tls_backend_preconfigured(self.tls.clone())
                    .redirect(reqwest::redirect::Policy::none())
                    .retry(reqwest::retry::never())
                    .build()
                    .map_err(|_| HttpError::Transport("CI HTTP client unavailable".into()))
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let mut url = initial.clone();
        let mut send_headers = true;
        for _ in 0..4 {
            let mut request = client.get(url.clone());
            if send_headers {
                for (key, value) in headers {
                    request = request.header(*key, value);
                }
            }
            self.count(|s| s.requests += 1);
            let response = request
                .send()
                .map_err(|_| HttpError::Transport("CI request failed".into()))?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|h| h.to_str().ok())
                    .ok_or_else(|| HttpError::Transport("CI redirect lacks a valid location".into()))?;
                let (next, same_origin) = ci_redirect(initial, &url, location, storage)?;
                send_headers &= same_origin;
                url = next;
                continue;
            }
            let headers: BTreeMap<_, _> = response
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
                .collect();
            if let Some(wait) = rate_limit_wait(status, &headers) {
                return Err(HttpError::RateLimited {
                    retry_after_secs: wait.as_secs().max(1),
                });
            }
            if !(200..300).contains(&status) {
                return Err(HttpError::Status {
                    status,
                    url: "CI endpoint".into(),
                    body: String::new(),
                });
            }
            if response.content_length().is_some_and(|n| n > cap) {
                return Err(HttpError::Transport("CI response exceeds byte limit".into()));
            }
            let mut body = Vec::new();
            response
                .take(cap + 1)
                .read_to_end(&mut body)
                .map_err(|_| HttpError::Transport("CI response read failed".into()))?;
            if body.len() as u64 > cap {
                return Err(HttpError::Transport("CI response exceeds byte limit".into()));
            }
            return Ok(Response {
                status,
                headers,
                body,
                from_cache: false,
            });
        }
        Err(HttpError::Transport("too many CI redirects".into()))
    }

    /// POST a JSON body.
    pub fn post(&self, url: &str, headers: &[(&str, String)], body: &Value) -> Result<Response, HttpError> {
        self.send(reqwest::Method::POST, url, headers, Some(body), true)
    }

    /// POST or PATCH a JSON body once. The caller must reauthorize before retrying.
    pub fn write_once(
        &self,
        update: bool,
        url: &str,
        headers: &[(&str, String)],
        body: &Value,
    ) -> Result<Response, HttpError> {
        let method = if update {
            reqwest::Method::PATCH
        } else {
            reqwest::Method::POST
        };
        self.send(method, url, headers, Some(body), false)
    }

    fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        headers: &[(&str, String)],
        body: Option<&Value>,
        retry: bool,
    ) -> Result<Response, HttpError> {
        let mut waited = Duration::ZERO;
        loop {
            let mut req = self.http.request(method.clone(), url);
            for (k, v) in headers {
                req = req.header(*k, v);
            }
            let cached = (method == reqwest::Method::GET)
                .then(|| {
                    self.etags
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(url)
                        .cloned()
                })
                .flatten();
            if let Some((etag, _, _)) = &cached {
                req = req.header("if-none-match", etag);
            }
            if let Some(b) = body {
                req = req.json(b);
            }
            self.count(|s| s.requests += 1);
            let r = req.send().map_err(|e| HttpError::Transport(e.to_string()))?;
            let status = r.status().as_u16();
            let hdrs: BTreeMap<String, String> = r
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_string())))
                .collect();
            let bytes = r
                .bytes()
                .map_err(|e| HttpError::Transport(e.to_string()))?
                .to_vec();
            if status == 304
                && let Some((_, body, headers)) = cached
            {
                self.count(|s| s.not_modified += 1);
                return Ok(Response {
                    status: 200,
                    headers,
                    body,
                    from_cache: true,
                });
            }
            if retry && let Some(wait) = rate_limit_wait(status, &hdrs) {
                self.count(|s| s.rate_limited += 1);
                if waited + wait > self.max_wait {
                    return Err(HttpError::RateLimited {
                        retry_after_secs: wait.as_secs().max(1),
                    });
                }
                std::thread::sleep(wait);
                waited += wait;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(HttpError::Status {
                    status,
                    url: url.to_string(),
                    body: String::from_utf8_lossy(&bytes).chars().take(300).collect(),
                });
            }
            if method == reqwest::Method::GET
                && let Some(etag) = hdrs.get("etag")
            {
                let mut cache = self.etags.lock().unwrap_or_else(|e| e.into_inner());
                if cache.len() >= ETAG_ENTRIES {
                    cache.clear();
                }
                cache.insert(url.to_string(), (etag.clone(), bytes.clone(), hdrs.clone()));
            }
            return Ok(Response {
                status,
                headers: hdrs,
                body: bytes,
                from_cache: false,
            });
        }
    }

    /// Every page of a JSON-array listing, following `Link` headers, at most [`MAX_PAGES`] of them.
    pub fn get_all(&self, url: &str, headers: &[(&str, String)]) -> Result<Vec<Value>, HttpError> {
        let mut out = Vec::new();
        let mut next = Some(url.to_string());
        let mut pages = 0;
        while let Some(u) = next {
            pages += 1;
            if pages > MAX_PAGES {
                return Err(HttpError::Transport(format!(
                    "more than {MAX_PAGES} pages from {url}; refusing to follow further"
                )));
            }
            let r = self.get(&u, headers)?;
            match r.json()? {
                Value::Array(items) => out.extend(items),
                other => {
                    return Err(HttpError::Transport(format!(
                        "expected a list from {u}, got {}",
                        other.to_string().chars().take(100).collect::<String>()
                    )));
                }
            }
            next = r.next_page();
        }
        Ok(out)
    }
}

fn ci_redirect(
    initial: &reqwest::Url,
    current: &reqwest::Url,
    location: &str,
    storage: bool,
) -> Result<(reqwest::Url, bool), HttpError> {
    let next = current
        .join(location)
        .map_err(|_| HttpError::Transport("invalid CI redirect".into()))?;
    let same = next.origin() == initial.origin();
    let approved = storage
        && next.scheme() == "https"
        && next.port_or_known_default() == Some(443)
        && next.host_str().is_some_and(|h| {
            h.ends_with(".actions.githubusercontent.com")
                || h.starts_with("productionresultssa") && h.ends_with(".blob.core.windows.net")
        });
    if !next.username().is_empty() || next.password().is_some() || !(same || approved) {
        return Err(HttpError::Transport("unapproved CI redirect".into()));
    }
    Ok((next, same))
}

/// How long a rate-limited response asks to wait, if it is one.
pub fn rate_limit_wait(status: u16, headers: &BTreeMap<String, String>) -> Option<Duration> {
    if status != 429 && status != 403 {
        return None;
    }
    if let Some(secs) = headers
        .get("retry-after")
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        return Some(Duration::from_secs(secs));
    }
    let exhausted = headers.get("x-ratelimit-remaining").map(|v| v.trim()) == Some("0");
    if status == 429 || exhausted {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let reset = headers
            .get("x-ratelimit-reset")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(now + 60);
        return Some(Duration::from_secs(reset.saturating_sub(now).max(1)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_storage_redirects_are_credential_free_and_host_limited() {
        let api = reqwest::Url::parse("https://api.github.com/repos/a/r/actions/jobs/7/logs").unwrap();
        let (_, same) = ci_redirect(&api, &api, "/logs/7", true).unwrap();
        assert!(same);
        let storage = "https://productionresultssa1.blob.core.windows.net/job/log";
        let (_, same) = ci_redirect(&api, &api, storage, true).unwrap();
        assert!(!same);
        assert!(ci_redirect(&api, &api, storage, false).is_err());
        assert!(ci_redirect(&api, &api, "https://api.github.com@other.invalid/log", true).is_err());
        assert!(ci_redirect(&api, &api, "http://api.github.com/log", true).is_err());
    }

    #[test]
    fn link_headers_name_the_next_page() {
        let l =
            r#"<https://api.github.com/x?page=2>; rel="next", <https://api.github.com/x?page=5>; rel="last""#;
        assert_eq!(next_link(l).as_deref(), Some("https://api.github.com/x?page=2"));
        assert_eq!(next_link(r#"<https://x/?page=1>; rel="prev""#), None);
    }

    #[test]
    fn rate_limits_are_recognised() {
        let h = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(
            rate_limit_wait(403, &h(&[("retry-after", "7")])),
            Some(Duration::from_secs(7))
        );
        assert!(rate_limit_wait(403, &h(&[("x-ratelimit-remaining", "0")])).is_some());
        assert_eq!(rate_limit_wait(403, &h(&[("x-ratelimit-remaining", "12")])), None);
        assert_eq!(rate_limit_wait(404, &h(&[("retry-after", "7")])), None);
        assert!(rate_limit_wait(429, &h(&[])).is_some());
    }
}
