//! Test support: an in-process S3-compatible server that checks every request's SigV4 signature, and
//! a Git repository builder.

#![allow(dead_code)]

use cerag_server::s3::{S3Config, authorization};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Objects by key: (bytes, last-modified Unix time).
pub type Objects = Arc<Mutex<BTreeMap<String, (Vec<u8>, u64)>>>;

/// A running fake S3 server.
pub struct FakeS3 {
    /// Client configuration that reaches it.
    pub config: S3Config,
    /// Its objects, including the bucket name as the first path segment.
    pub objects: Objects,
    /// Requests whose signature did not verify.
    pub bad_signatures: Arc<AtomicU64>,
    /// Requests served.
    pub requests: Arc<AtomicU64>,
}

/// Keys per ListObjectsV2 page, small so that paging is exercised.
const PAGE: usize = 3;

pub fn fake_s3() -> FakeS3 {
    start(None)
}

/// The same server over TLS, with the certificate and key in `certs` (from [`dev_certs`]). The
/// client configuration trusts `certs/ca.pem`.
pub fn fake_s3_tls(certs: &Path) -> FakeS3 {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let chain = CertificateDer::pem_file_iter(certs.join("server.pem"))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_file(certs.join("server.key")).unwrap();
    let cfg = rustls::ServerConfig::builder_with_provider(cerag_server::tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    let mut fake = start(Some(Arc::new(cfg)));
    fake.config.ca_file = Some(certs.join("ca.pem"));
    fake
}

/// Development certificates from `deploy/compose/dev-certs.sh` in `dir`, or `None` (with a note)
/// when `openssl` is not installed.
pub fn dev_certs(dir: &Path) -> Option<std::path::PathBuf> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/compose/dev-certs.sh");
    let out = Command::new("sh").arg(&script).arg(dir).output();
    match out {
        Ok(o) if o.status.success() => Some(dir.to_path_buf()),
        Ok(o) => {
            eprintln!(
                "skipped: dev-certs.sh failed: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            None
        }
        Err(e) => {
            eprintln!("skipped: cannot run dev-certs.sh: {e}");
            None
        }
    }
}

fn start(tls: Option<Arc<rustls::ServerConfig>>) -> FakeS3 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let scheme = if tls.is_some() { "https" } else { "http" };
    let config = S3Config {
        endpoint: format!(
            "{scheme}://{}",
            addr.to_string().replace("127.0.0.1", "localhost")
        ),
        region: "us-east-1".into(),
        bucket: "cerag".into(),
        access_key: "test-access".into(),
        secret_key: "test-secret".into(),
        ..Default::default()
    };
    let objects: Objects = Arc::default();
    let bad = Arc::new(AtomicU64::new(0));
    let reqs = Arc::new(AtomicU64::new(0));
    let (o, b, r, c) = (objects.clone(), bad.clone(), reqs.clone(), config.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (o, b, r, c) = (o.clone(), b.clone(), r.clone(), c.clone());
            let tls = tls.clone();
            std::thread::spawn(move || match tls {
                Some(cfg) => {
                    let Ok(conn) = rustls::ServerConnection::new(cfg) else {
                        return;
                    };
                    serve(rustls::StreamOwned::new(conn, stream), &o, &b, &r, &c);
                }
                None => serve(stream, &o, &b, &r, &c),
            });
        }
    });
    FakeS3 {
        config,
        objects,
        bad_signatures: bad,
        requests: reqs,
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 3 <= b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn serve<S: Read + Write>(stream: S, objects: &Objects, bad: &AtomicU64, reqs: &AtomicU64, cfg: &S3Config) {
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let (method, target) = (
            parts.next().unwrap_or("").to_string(),
            parts.next().unwrap_or("").to_string(),
        );
        let mut headers: Vec<(String, String)> = Vec::new();
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap_or(0) == 0 {
                return;
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                headers.push((k.trim().to_lowercase(), v.trim().to_string()));
            }
        }
        let get = |k: &str| {
            headers
                .iter()
                .find(|h| h.0 == k)
                .map(|h| h.1.clone())
                .unwrap_or_default()
        };
        let len: usize = get("content-length").parse().unwrap_or(0);
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        reqs.fetch_add(1, Ordering::Relaxed);
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        let path = decode(path);
        let query: Vec<(String, String)> = query
            .split('&')
            .filter(|q| !q.is_empty())
            .map(|q| {
                let (k, v) = q.split_once('=').unwrap_or((q, ""));
                (decode(k), decode(v))
            })
            .collect();
        // Verify the signature and the payload hash.
        let hash = get("x-amz-content-sha256");
        let date = get("x-amz-date");
        let signed = vec![
            ("host".to_string(), get("host")),
            ("x-amz-content-sha256".to_string(), hash.clone()),
            ("x-amz-date".to_string(), date.clone()),
        ];
        let want = authorization(cfg, &method, &path, &query, &signed, &hash, &date);
        let body_hash: String = {
            use sha2::Digest;
            sha2::Sha256::digest(&body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        if get("authorization") != want || body_hash != hash {
            bad.fetch_add(1, Ordering::Relaxed);
            respond(
                reader.get_mut(),
                403,
                b"<Error><Code>SignatureDoesNotMatch</Code></Error>",
                false,
            );
            continue;
        }
        let key = path.trim_start_matches('/').to_string();
        let is_bucket = !key.contains('/');
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut objs = objects.lock().unwrap();
        let out = reader.get_mut();
        match (method.as_str(), is_bucket) {
            ("PUT", true) => {
                objs.insert(format!("{key}/"), (Vec::new(), now));
                respond(out, 200, b"", false);
            }
            ("HEAD", true) => {
                let code = if objs.contains_key(&format!("{key}/")) {
                    200
                } else {
                    404
                };
                respond(out, code, b"", true);
            }
            ("GET", true) => {
                let prefix = query
                    .iter()
                    .find(|q| q.0 == "prefix")
                    .map(|q| q.1.clone())
                    .unwrap_or_default();
                let after = query
                    .iter()
                    .find(|q| q.0 == "continuation-token")
                    .map(|q| q.1.clone());
                let full = format!("{key}/{prefix}");
                let keys: Vec<(String, u64)> = objs
                    .range(full.clone()..)
                    .take_while(|(k, _)| k.starts_with(&full))
                    .filter(|(k, _)| after.as_ref().is_none_or(|a| *k > a))
                    .map(|(k, v)| (k.clone(), v.1))
                    .collect();
                let page = &keys[..keys.len().min(PAGE)];
                let mut xml = String::from("<ListBucketResult>");
                for (k, _) in page {
                    let short = k.strip_prefix(&format!("{key}/")).unwrap_or(k);
                    xml.push_str(&format!(
                        "<Contents><Key>{short}</Key><LastModified>2026-01-02T03:04:05.000Z</LastModified></Contents>"
                    ));
                }
                if keys.len() > PAGE {
                    xml.push_str(&format!(
                        "<IsTruncated>true</IsTruncated><NextContinuationToken>{}</NextContinuationToken>",
                        page.last().unwrap().0
                    ));
                } else {
                    xml.push_str("<IsTruncated>false</IsTruncated>");
                }
                xml.push_str("</ListBucketResult>");
                respond(out, 200, xml.as_bytes(), false);
            }
            ("PUT", false) => {
                objs.insert(key, (body, now));
                respond(out, 200, b"", false);
            }
            ("GET", false) => match objs.get(&key) {
                Some((b, _)) => {
                    let b = b.clone();
                    respond(out, 200, &b, false);
                }
                None => respond(out, 404, b"<Error><Code>NoSuchKey</Code></Error>", false),
            },
            ("HEAD", false) => {
                let code = if objs.contains_key(&key) { 200 } else { 404 };
                respond(out, code, b"", true);
            }
            ("DELETE", false) => {
                objs.remove(&key);
                respond(out, 204, b"", true);
            }
            _ => respond(out, 400, b"", false),
        }
    }
}

fn respond(out: &mut impl Write, code: u16, body: &[u8], no_body: bool) {
    let reason = match code {
        200 => "OK",
        204 => "No Content",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let len = if no_body { 0 } else { body.len() };
    let _ = write!(
        out,
        "HTTP/1.1 {code} {reason}\r\nContent-Length: {len}\r\nConnection: keep-alive\r\n\r\n"
    );
    if !no_body {
        let _ = out.write_all(body);
    }
    let _ = out.flush();
}

pub fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

/// A repository with two commits.
pub fn repo(dir: &Path) -> cerag_git::Repo {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    write(
        dir,
        "app/main.py",
        "from app.util import helper\n\n\ndef main():\n    return helper()\n",
    );
    write(dir, "app/util.py", "def helper():\n    return 1\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "one"]);
    write(
        dir,
        "app/util.py",
        "def helper():\n    return 2\n\n\ndef other():\n    return 3\n",
    );
    git(dir, &["commit", "-qam", "two"]);
    cerag_git::Repo::open(dir).unwrap()
}

pub fn opts(name: &str, rev: &str) -> cerag_catalog::IngestOptions {
    cerag_catalog::IngestOptions {
        repo_name: name.into(),
        rev: rev.into(),
        ref_name: "HEAD".into(),
        config_hash: "c".into(),
        isolation: Default::default(),
    }
}
