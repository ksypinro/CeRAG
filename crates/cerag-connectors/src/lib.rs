//! Code-host connectors (BP-23, NFR-072): GitHub and GitLab behind one interface.
//!
//! A [`Connector`] lists a repository's refs, reads pull requests and issues with their reviews and
//! comments, says how to fetch the repository, and verifies and normalises webhook deliveries. The
//! pipeline (`cerag-server`) only sees this interface and the [`model`] types.
//!
//! - [`github`]: a read-only GitHub App (or a token).
//! - [`gitlab`]: group or project tokens, project webhooks and system hooks.
//! - [`http`]: TLS, conditional requests, pagination and rate limits.
//! - [`tls`]: the TLS client configuration shared with server storage.

mod ci;
pub mod github;
pub mod gitlab;
pub mod http;
pub mod model;
pub mod tls;

pub use model::*;
use std::collections::BTreeMap;

/// Request headers, names in lower case.
pub type Headers = BTreeMap<String, String>;

/// A connector failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorError {
    /// Misconfigured (bad key, missing secret).
    Config(String),
    /// The host refused the credentials, or a webhook failed verification.
    Unauthorized(String),
    /// A malformed webhook.
    BadRequest(String),
    /// Not on the host.
    NotFound(String),
    /// Rate limited for longer than the client waits; reschedule.
    RateLimited {
        /// Seconds until the host allows requests again.
        retry_after_secs: u64,
    },
    /// Any other host or transport failure.
    Host(String),
}

impl std::fmt::Display for ConnectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectorError::Config(e) => write!(f, "connector configuration: {e}"),
            ConnectorError::Unauthorized(e) => write!(f, "unauthorized: {e}"),
            ConnectorError::BadRequest(e) => write!(f, "bad request: {e}"),
            ConnectorError::NotFound(e) => write!(f, "not found: {e}"),
            ConnectorError::RateLimited { retry_after_secs } => {
                write!(f, "rate limited for {retry_after_secs} s")
            }
            ConnectorError::Host(e) => write!(f, "code host: {e}"),
        }
    }
}

impl std::error::Error for ConnectorError {}

/// How to fetch a repository: its URL, and an HTTP header carrying the credential. Pass the header to
/// Git through `GIT_CONFIG_*` environment variables (`http.extraHeader`), never on the command line.
#[derive(Clone, PartialEq, Eq)]
pub struct FetchAuth {
    /// Clone URL.
    pub url: String,
    /// `Authorization: …` header, if credentials are needed.
    pub header: Option<String>,
    /// What a mirror fetches: branches and pull-request heads.
    pub refspecs: Vec<String>,
    /// A pull request's head ref in the mirror, with `{n}` for its number.
    pub pull_ref: String,
}

impl std::fmt::Debug for FetchAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchAuth")
            .field("url", &self.url)
            .field("header", &self.header.as_ref().map(|_| "…"))
            .field("refspecs", &self.refspecs)
            .finish()
    }
}

/// A code host (NFR-072).
pub trait Connector: Send + Sync {
    /// Host name, as in catalogue names (`github.com`).
    fn host(&self) -> &str;
    /// The default branch's name (`main`).
    fn default_branch(&self, repo: &RepoName) -> Result<String, ConnectorError>;
    /// Branch heads and their commits.
    fn refs(&self, repo: &RepoName) -> Result<Vec<HostRef>, ConnectorError>;
    /// Numbers of pull requests updated since a Unix time (all when `None`), newest first.
    fn pull_requests(&self, repo: &RepoName, since: Option<u64>) -> Result<Vec<u64>, ConnectorError>;
    /// One pull request with its files, reviews and comments.
    fn pull_request(&self, repo: &RepoName, number: u64) -> Result<PullRequest, ConnectorError>;
    /// Numbers of issues updated since a Unix time (all when `None`).
    fn issues(&self, repo: &RepoName, since: Option<u64>) -> Result<Vec<u64>, ConnectorError>;
    /// One issue with its comments.
    fn issue(&self, repo: &RepoName, number: u64) -> Result<Issue, ConnectorError>;
    /// CI jobs for one full commit ID, with any bounded, sanitized failure excerpts.
    fn ci_jobs(&self, _repo: &RepoName, _commit: &str) -> Result<Vec<cerag_core::ci::Job>, ConnectorError> {
        Err(ConnectorError::Config(
            "this connector does not expose CI jobs".into(),
        ))
    }
    /// How to fetch the repository.
    fn fetch_auth(&self, repo: &RepoName) -> Result<FetchAuth, ConnectorError>;
    /// Verifies a webhook delivery and normalises it.
    fn verify(&self, headers: &Headers, body: &[u8]) -> Result<Delivery, ConnectorError>;
    /// Who may read the repository (BP-24): visibility and readers, uncached.
    fn access(&self, repo: &RepoName) -> Result<HostAccess, ConnectorError>;
    /// Whether `login` may read the repository now, asked of the host directly (live checks for
    /// sensitive repositories, SEC-024).
    fn can_read(&self, repo: &RepoName, login: &str) -> Result<bool, ConnectorError>;
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8], url: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                let c = B64[((n >> (18 - 6 * i)) & 63) as usize];
                out.push(match (url, c) {
                    (true, b'+') => '-',
                    (true, b'/') => '_',
                    (_, c) => c as char,
                });
            } else if !url {
                out.push('=');
            }
        }
    }
    out
}

/// Standard base64 with padding.
pub fn base64_std(bytes: &[u8]) -> String {
    base64(bytes, false)
}

/// URL-safe base64 without padding (JSON Web Tokens).
pub fn base64_url(bytes: &[u8]) -> String {
    base64(bytes, true)
}

/// Hex to bytes.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Percent-encodes everything but unreserved characters (GitLab project IDs).
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Unix seconds of an ISO 8601 timestamp: `2026-01-02T03:04:05Z`, with optional fractional seconds
/// and a `±HH:MM` offset.
pub fn iso_to_unix(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' {
        return None;
    }
    let num = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let mut rest = &s[19..];
    if let Some(r) = rest.strip_prefix('.') {
        rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "" | "Z" => 0,
        r if r.len() == 6 && (r.starts_with('+') || r.starts_with('-')) => {
            let sign = if r.starts_with('-') { -1 } else { 1 };
            sign * (r[1..3].parse::<i64>().ok()? * 3600 + r[4..6].parse::<i64>().ok()? * 60)
        }
        _ => return None,
    };
    let t = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset;
    u64::try_from(t).ok()
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds.
pub fn unix_to_iso(t: u64) -> String {
    let days = (t / 86_400) as i64;
    let secs = t % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc_4648() {
        for (plain, std, url) in [
            ("", "", ""),
            ("f", "Zg==", "Zg"),
            ("fo", "Zm8=", "Zm8"),
            ("foo", "Zm9v", "Zm9v"),
            ("foobar", "Zm9vYmFy", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_std(plain.as_bytes()), std);
            assert_eq!(base64_url(plain.as_bytes()), url);
        }
        assert_eq!(base64_url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn timestamps_round_trip() {
        assert_eq!(iso_to_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_to_unix("2026-01-02T03:04:05Z"), Some(1_767_323_045));
        assert_eq!(iso_to_unix("2026-01-02T03:04:05.123Z"), Some(1_767_323_045));
        assert_eq!(iso_to_unix("2026-01-02T05:04:05+02:00"), Some(1_767_323_045));
        assert_eq!(unix_to_iso(1_767_323_045), "2026-01-02T03:04:05Z");
        assert_eq!(iso_to_unix("yesterday"), None);
    }

    #[test]
    fn encodings() {
        assert_eq!(percent_encode("acme/platform api"), "acme%2Fplatform%20api");
        assert_eq!(unhex("00ff"), Some(vec![0, 255]));
        assert_eq!(unhex("0g"), None);
    }
}
