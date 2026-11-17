//! Segments in S3-compatible object storage (BP-22): a small client signed with AWS Signature
//! Version 4, and a [`SegmentStore`] over it.
//!
//! Objects live under `tenants/<tenant>/segments/<hh>/<key>`, `hh` the key's first byte in hex, so a
//! tenant's segments can be listed, replicated and deleted as one prefix. `https://` endpoints use TLS
//! ([`crate::tls`]); plain `http://` is refused unless the endpoint is on this machine or the
//! configuration opts in (SEC-061 in transit).

use cerag_cas::{CasError, SegmentKey, SegmentStore};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

/// Where and as whom to reach object storage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct S3Config {
    /// `https://host[:port]`, or `http://` to a loopback host.
    pub endpoint: String,
    /// Signing region (`us-east-1` for MinIO).
    pub region: String,
    /// Bucket.
    pub bucket: String,
    /// Access key ID.
    pub access_key: String,
    /// Secret key.
    pub secret_key: String,
    /// An extra certificate authority (PEM) to trust, for private deployments.
    pub ca_file: Option<std::path::PathBuf>,
    /// Allow plain HTTP to a host that is not this machine (TLS terminated by a service mesh).
    pub allow_plaintext: bool,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

fn hmac(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    m.update(msg);
    m.finalize().into_bytes().to_vec()
}

/// URI-encodes per SigV4: unreserved characters stay, `/` stays in paths.
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || (keep_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `YYYYMMDDTHHMMSSZ` for a Unix time.
pub fn amz_date(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// Parses `2024-05-01T12:34:56.000Z` into a time.
fn parse_iso(s: &str) -> Option<SystemTime> {
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    let h: u64 = s.get(11..13)?.parse().ok()?;
    let mi: u64 = s.get(14..16)?.parse().ok()?;
    let se: u64 = s.get(17..19)?.parse().ok()?;
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(UNIX_EPOCH + Duration::from_secs(days as u64 * 86_400 + h * 3600 + mi * 60 + se))
}

/// The `Authorization` header value of a request (SigV4). `headers` are lowercase names with values,
/// and must include `host`, `x-amz-date` and `x-amz-content-sha256`; `query` is unencoded pairs.
pub fn authorization(
    cfg: &S3Config,
    method: &str,
    path: &str,
    query: &[(String, String)],
    headers: &[(String, String)],
    payload_hash: &str,
    amzdate: &str,
) -> String {
    let date = &amzdate[..8];
    let mut q: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
        .collect();
    q.sort();
    let canonical_query = q
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut h: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| (k.to_lowercase(), v.trim().to_string()))
        .collect();
    h.sort();
    let canonical_headers: String = h.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed: String = h.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!(
        "{method}\n{}\n{canonical_query}\n{canonical_headers}\n{signed}\n{payload_hash}",
        uri_encode(path, true)
    );
    let scope = format!("{date}/{}/s3/aws4_request", cfg.region);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amzdate}\n{scope}\n{}",
        sha256_hex(canonical.as_bytes())
    );
    let k = hmac(format!("AWS4{}", cfg.secret_key).as_bytes(), date.as_bytes());
    let k = hmac(&k, cfg.region.as_bytes());
    let k = hmac(&k, b"s3");
    let k = hmac(&k, b"aws4_request");
    let sig = hex(&hmac(&k, to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={sig}",
        cfg.access_key
    )
}

/// An S3 client for one bucket.
pub struct S3 {
    cfg: S3Config,
    http: reqwest::blocking::Client,
}

impl std::fmt::Debug for S3 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3")
            .field("endpoint", &self.cfg.endpoint)
            .field("bucket", &self.cfg.bucket)
            .finish()
    }
}

fn io(e: impl std::fmt::Display) -> CasError {
    CasError::Io(e.to_string())
}

impl S3 {
    /// A client.
    pub fn new(cfg: S3Config) -> Result<Self, CasError> {
        let (scheme, rest) = cfg
            .endpoint
            .split_once("://")
            .ok_or_else(|| io(format!("endpoint {} has no scheme", cfg.endpoint)))?;
        let authority = rest.split('/').next().unwrap_or("");
        let host = match authority.rsplit_once(':') {
            Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
            _ => authority,
        };
        match scheme {
            "https" => {}
            "http" if crate::tls::is_loopback(host) || cfg.allow_plaintext => {}
            "http" => {
                return Err(io(format!(
                    "refusing plain HTTP to {host}: use https:// (or allow_plaintext behind a TLS-terminating mesh)"
                )));
            }
            other => return Err(io(format!("unsupported endpoint scheme {other}"))),
        }
        let tls = crate::tls::client_config(cfg.ca_file.as_deref()).map_err(io)?;
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60))
            .tls_backend_preconfigured(tls)
            .build()
            .map_err(io)?;
        Ok(Self { cfg, http })
    }

    fn host(&self) -> String {
        self.cfg
            .endpoint
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .trim_end_matches('/')
            .to_string()
    }

    fn send(
        &self,
        method: reqwest::Method,
        key: Option<&str>,
        query: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<reqwest::blocking::Response, CasError> {
        let path = match key {
            Some(k) => format!("/{}/{k}", self.cfg.bucket),
            None => format!("/{}", self.cfg.bucket),
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let date = amz_date(now);
        let hash = sha256_hex(&body);
        let headers = vec![
            ("host".to_string(), self.host()),
            ("x-amz-content-sha256".to_string(), hash.clone()),
            ("x-amz-date".to_string(), date.clone()),
        ];
        let auth = authorization(&self.cfg, method.as_str(), &path, query, &headers, &hash, &date);
        let mut url = format!(
            "{}{}",
            self.cfg.endpoint.trim_end_matches('/'),
            uri_encode(&path, true)
        );
        if !query.is_empty() {
            let q: Vec<String> = query
                .iter()
                .map(|(k, v)| format!("{}={}", uri_encode(k, false), uri_encode(v, false)))
                .collect();
            url.push('?');
            url.push_str(&q.join("&"));
        }
        self.http
            .request(method, url)
            .header("x-amz-content-sha256", hash)
            .header("x-amz-date", date)
            .header("authorization", auth)
            .body(body)
            .send()
            .map_err(io)
    }

    fn check(r: reqwest::blocking::Response, what: &str) -> Result<reqwest::blocking::Response, CasError> {
        if r.status().is_success() {
            Ok(r)
        } else {
            let status = r.status();
            let body = r.text().unwrap_or_default();
            Err(io(format!(
                "{what}: HTTP {status}: {}",
                body.chars().take(300).collect::<String>()
            )))
        }
    }

    /// Creates the bucket if it does not exist.
    pub fn ensure_bucket(&self) -> Result<(), CasError> {
        let r = self.send(reqwest::Method::HEAD, None, &[], Vec::new())?;
        if r.status().is_success() {
            return Ok(());
        }
        Self::check(
            self.send(reqwest::Method::PUT, None, &[], Vec::new())?,
            "create bucket",
        )
        .map(|_| ())
    }

    /// Writes an object.
    pub fn put(&self, key: &str, body: &[u8]) -> Result<(), CasError> {
        Self::check(
            self.send(reqwest::Method::PUT, Some(key), &[], body.to_vec())?,
            "put",
        )
        .map(|_| ())
    }

    /// Reads an object, if present.
    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CasError> {
        let r = self.send(reqwest::Method::GET, Some(key), &[], Vec::new())?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let r = Self::check(r, "get")?;
        Ok(Some(r.bytes().map_err(io)?.to_vec()))
    }

    /// An object's size, if it exists (from `Content-Length` of a HEAD request).
    pub fn size(&self, key: &str) -> Result<Option<u64>, CasError> {
        let r = self.send(reqwest::Method::HEAD, Some(key), &[], Vec::new())?;
        match r.status() {
            s if s.is_success() => Ok(r
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok())
                .or(Some(0))),
            reqwest::StatusCode::NOT_FOUND => Ok(None),
            s => Err(io(format!("head: HTTP {s}"))),
        }
    }

    /// Whether an object exists.
    pub fn head(&self, key: &str) -> Result<bool, CasError> {
        let r = self.send(reqwest::Method::HEAD, Some(key), &[], Vec::new())?;
        match r.status() {
            s if s.is_success() => Ok(true),
            reqwest::StatusCode::NOT_FOUND => Ok(false),
            s => Err(io(format!("head: HTTP {s}"))),
        }
    }

    /// Deletes an object; a missing one is not an error.
    pub fn delete(&self, key: &str) -> Result<(), CasError> {
        let r = self.send(reqwest::Method::DELETE, Some(key), &[], Vec::new())?;
        if r.status().is_success() || r.status() == reqwest::StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(io(format!("delete: HTTP {}", r.status())))
        }
    }

    /// Every object under a prefix, with its last-modified time (ListObjectsV2, paged).
    pub fn list(&self, prefix: &str) -> Result<Vec<(String, SystemTime)>, CasError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut q = vec![
                ("list-type".to_string(), "2".to_string()),
                ("prefix".to_string(), prefix.to_string()),
            ];
            if let Some(t) = &token {
                q.push(("continuation-token".to_string(), t.clone()));
            }
            let r = Self::check(self.send(reqwest::Method::GET, None, &q, Vec::new())?, "list")?;
            let xml = r.text().map_err(io)?;
            for c in xml.split("<Contents>").skip(1) {
                let key = tag(c, "Key").map(xml_unescape);
                let modified = tag(c, "LastModified").and_then(parse_iso);
                if let Some(k) = key {
                    out.push((k, modified.unwrap_or(UNIX_EPOCH)));
                }
            }
            token = (tag(&xml, "IsTruncated") == Some("true"))
                .then(|| tag(&xml, "NextContinuationToken").map(xml_unescape))
                .flatten();
            if token.is_none() {
                return Ok(out);
            }
        }
    }
}

fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let a = s.find(&open)? + open.len();
    let b = s[a..].find(&close)? + a;
    Some(&s[a..b])
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Wrapped data keys in the bucket, at `tenants/<tenant>/keys/data-key`, beside the segments they
/// seal: durable and shared by every node. Only wrapped keys are stored; the KEK stays in the KMS.
#[derive(Debug)]
pub struct S3Keys(pub S3);

impl crate::crypt::WrappedKeys for S3Keys {
    fn load(&self, tenant: &str) -> Result<Option<Vec<u8>>, CasError> {
        self.0.get(&format!("tenants/{tenant}/keys/data-key"))
    }

    fn save(&self, tenant: &str, wrapped: &[u8]) -> Result<(), CasError> {
        self.0.put(&format!("tenants/{tenant}/keys/data-key"), wrapped)
    }
}

/// A tenant's segments in a bucket.
#[derive(Debug)]
pub struct S3Store {
    s3: S3,
    prefix: String,
}

impl S3Store {
    /// Segments of `tenant` in the client's bucket.
    pub fn new(s3: S3, tenant: &str) -> Self {
        Self {
            s3,
            prefix: format!("tenants/{tenant}/segments/"),
        }
    }

    fn object(&self, key: &SegmentKey) -> String {
        let h = key.to_hex();
        format!("{}{}/{h}", self.prefix, &h[..2])
    }
}

impl SegmentStore for S3Store {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>, CasError> {
        self.s3.get(&self.object(key))
    }

    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.s3.put(&self.object(key), object)
    }

    fn replace_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        // A PUT replaces an object in one step.
        self.s3.put(&self.object(key), object)
    }

    fn contains(&self, key: &SegmentKey) -> Result<bool, CasError> {
        self.s3.head(&self.object(key))
    }

    fn size(&self, key: &SegmentKey) -> Result<Option<u64>, CasError> {
        self.s3.size(&self.object(key))
    }

    fn list(&self) -> Result<Vec<(SegmentKey, SystemTime)>, CasError> {
        Ok(self
            .s3
            .list(&self.prefix)?
            .into_iter()
            .filter_map(|(k, t)| {
                let h = k.rsplit('/').next()?;
                SegmentKey::from_hex(h).map(|k| (k, t))
            })
            .collect())
    }

    fn delete(&self, key: &SegmentKey) -> Result<(), CasError> {
        self.s3.delete(&self.object(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_matches_the_aws_test_vector() {
        // "GET Object" from the AWS Signature Version 4 documentation (Amazon S3 API reference).
        let cfg = S3Config {
            endpoint: "http://examplebucket.s3.amazonaws.com".into(),
            region: "us-east-1".into(),
            bucket: "examplebucket".into(),
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            ..Default::default()
        };
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let headers = vec![
            ("host".to_string(), "examplebucket.s3.amazonaws.com".to_string()),
            ("range".to_string(), "bytes=0-9".to_string()),
            ("x-amz-content-sha256".to_string(), empty.to_string()),
            ("x-amz-date".to_string(), "20130524T000000Z".to_string()),
        ];
        let auth = authorization(&cfg, "GET", "/test.txt", &[], &headers, empty, "20130524T000000Z");
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn dates_and_encoding() {
        assert_eq!(amz_date(1_369_353_600), "20130524T000000Z");
        assert_eq!(amz_date(951_782_400), "20000229T000000Z");
        let t = parse_iso("2013-05-24T00:00:00.000Z").unwrap();
        assert_eq!(t.duration_since(UNIX_EPOCH).unwrap().as_secs(), 1_369_353_600);
        assert_eq!(uri_encode("a b/c~d", true), "a%20b/c~d");
        assert_eq!(uri_encode("a/b", false), "a%2Fb");
        assert_eq!(
            tag("<a><Key>x&amp;y</Key></a>", "Key")
                .map(xml_unescape)
                .as_deref(),
            Some("x&y")
        );
    }
}
