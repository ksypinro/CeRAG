//! The pull-through registry mirror (SEC-032; control C-14), for Python's simple repository API.
//!
//! Sandboxes reach registries only through this mirror (pinned in their egress policy, so no
//! public registry is on their allowlist). The mirror fetches from upstream with credentials it
//! obtains outside the sandbox ([`Auth`], backed by the credential broker), so registry
//! credentials never enter a sandbox and no TLS interception is needed. Package pages are
//! rewritten so file links point back at the mirror; files are cached by path.
//!
//! - `GET /simple/<project>/`: the project page from upstream, file links rewritten.
//! - `GET /files/<path>`: a distribution file, from the cache or upstream, size-capped.
//!
//! Project names are normalised (PEP 503) and file paths checked; anything else is a 404.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Fetches from upstream.
pub trait Upstream: Send + Sync {
    /// GET a URL with an optional `Authorization` header: status, body.
    fn get(&self, url: &str, authorization: Option<&str>) -> Result<(u16, Vec<u8>), String>;
}

/// Supplies upstream credentials, per request, from outside the sandbox.
pub trait Auth: Send + Sync {
    /// The `Authorization` header for a request to this upstream URL, if it needs one.
    fn authorization(&self, url: &str) -> Option<String>;
}

/// Where the mirror fetches from.
#[derive(Debug, Clone)]
pub struct Config {
    /// The simple index, without a trailing slash (`https://pypi.org/simple`).
    pub index: String,
    /// The files' base URL, without a trailing slash (`https://files.pythonhosted.org`).
    pub files: String,
    /// Cache directory.
    pub cache: PathBuf,
    /// Largest file, bytes.
    pub max_bytes: u64,
}

impl Config {
    /// PyPI, cached under `cache`.
    pub fn pypi(cache: impl Into<PathBuf>) -> Config {
        Config {
            index: "https://pypi.org/simple".into(),
            files: "https://files.pythonhosted.org".into(),
            cache: cache.into(),
            max_bytes: 512 << 20,
        }
    }
}

/// Counters.
#[derive(Debug, Default)]
pub struct Stats {
    /// Requests served.
    pub requests: AtomicU64,
    /// Upstream fetches.
    pub upstream: AtomicU64,
    /// Files served from the cache.
    pub cache_hits: AtomicU64,
}

/// A running mirror. Dropping it stops it.
#[derive(Debug)]
pub struct Mirror {
    port: u16,
    stop: Arc<AtomicBool>,
    stats: Arc<Stats>,
    thread: Option<JoinHandle<()>>,
}

/// PEP 503 normalisation; `None` for a name that is not a project name.
pub fn normalise(name: &str) -> Option<String> {
    if name.is_empty()
        || name.len() > 200
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    {
        return None;
    }
    let mut out = String::new();
    let mut sep = false;
    for c in name.chars() {
        if "-_.".contains(c) {
            sep = true;
        } else {
            if sep && !out.is_empty() {
                out.push('-');
            }
            sep = false;
            out.push(c.to_ascii_lowercase());
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A distribution file path as PyPI serves them (`packages/ab/cd/…/name-1.0.whl`).
pub fn valid_file_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() < 512
        && !p.starts_with('/')
        && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.+/%".contains(c))
}

/// Rewrites file links in a project page to the mirror.
pub fn rewrite(page: &str, files: &str, mirror: &str) -> String {
    page.replace(&format!("{files}/"), &format!("{mirror}/files/"))
}

fn respond(c: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let _ = write!(
        c,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = c.write_all(body);
}

struct State {
    cfg: Config,
    upstream: Arc<dyn Upstream>,
    auth: Option<Arc<dyn Auth>>,
    stats: Arc<Stats>,
}

impl State {
    fn fetch(&self, url: &str) -> Result<(u16, Vec<u8>), String> {
        self.stats.upstream.fetch_add(1, Ordering::Relaxed);
        let a = self.auth.as_ref().and_then(|a| a.authorization(url));
        self.upstream.get(url, a.as_deref())
    }

    fn handle(&self, mut c: TcpStream) {
        let _ = c.set_read_timeout(Some(Duration::from_secs(30)));
        let mut r = BufReader::new(match c.try_clone() {
            Ok(x) => x,
            Err(_) => return,
        });
        let mut line = String::new();
        if r.by_ref().take(8192).read_line(&mut line).is_err() {
            return;
        }
        let mut host = String::new();
        loop {
            let mut h = String::new();
            if r.by_ref().take(8192).read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                break;
            }
            if let Some(v) = h.strip_prefix("Host:").or_else(|| h.strip_prefix("host:")) {
                host = v.trim().to_string();
            }
        }
        self.stats.requests.fetch_add(1, Ordering::Relaxed);
        let mut parts = line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        // Proxies send absolute URLs; keep the path.
        let path = target
            .strip_prefix("http://")
            .map(|t| t.find('/').map(|i| &t[i..]).unwrap_or("/"))
            .unwrap_or(target);
        if method != "GET"
            || host.is_empty()
            || !host
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ".-:".contains(ch))
        {
            return respond(&mut c, "400 Bad Request", "text/plain", b"bad request");
        }
        let base = format!("http://{host}");
        if let Some(rest) = path.strip_prefix("/simple/") {
            let Some(name) = normalise(rest.trim_end_matches('/')) else {
                return respond(&mut c, "404 Not Found", "text/plain", b"not found");
            };
            match self.fetch(&format!("{}/{name}/", self.cfg.index)) {
                Ok((200, body)) => {
                    let page = rewrite(&String::from_utf8_lossy(&body), &self.cfg.files, &base);
                    respond(&mut c, "200 OK", "text/html", page.as_bytes())
                }
                Ok((404, _)) => respond(&mut c, "404 Not Found", "text/plain", b"not found"),
                _ => respond(&mut c, "502 Bad Gateway", "text/plain", b"upstream failed"),
            }
        } else if let Some(rest) = path.strip_prefix("/files/") {
            let rest = rest.split(['#', '?']).next().unwrap_or("");
            if !valid_file_path(rest) {
                return respond(&mut c, "404 Not Found", "text/plain", b"not found");
            }
            let cached = self
                .cfg
                .cache
                .join(blake3::hash(rest.as_bytes()).to_hex().as_str());
            if let Ok(b) = std::fs::read(&cached) {
                self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
                return respond(&mut c, "200 OK", "application/octet-stream", &b);
            }
            match self.fetch(&format!("{}/{rest}", self.cfg.files)) {
                Ok((200, body)) if body.len() as u64 <= self.cfg.max_bytes => {
                    let tmp = cached.with_extension("partial");
                    if std::fs::write(&tmp, &body).is_ok() {
                        let _ = std::fs::rename(&tmp, &cached);
                    }
                    respond(&mut c, "200 OK", "application/octet-stream", &body)
                }
                Ok((200, _)) => respond(&mut c, "413 Payload Too Large", "text/plain", b"too large"),
                Ok((404, _)) => respond(&mut c, "404 Not Found", "text/plain", b"not found"),
                _ => respond(&mut c, "502 Bad Gateway", "text/plain", b"upstream failed"),
            }
        } else {
            respond(&mut c, "404 Not Found", "text/plain", b"not found")
        }
    }
}

impl Mirror {
    /// Starts the mirror on a loopback port.
    pub fn start(
        cfg: Config,
        upstream: Arc<dyn Upstream>,
        auth: Option<Arc<dyn Auth>>,
    ) -> std::io::Result<Mirror> {
        Mirror::start_on(cfg, upstream, auth, (Ipv4Addr::LOCALHOST, 0))
    }

    /// Starts the mirror on an address.
    pub fn start_on(
        cfg: Config,
        upstream: Arc<dyn Upstream>,
        auth: Option<Arc<dyn Auth>>,
        addr: impl std::net::ToSocketAddrs,
    ) -> std::io::Result<Mirror> {
        std::fs::create_dir_all(&cfg.cache)?;
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Stats::default());
        let state = Arc::new(State {
            cfg,
            upstream,
            auth,
            stats: stats.clone(),
        });
        let s2 = stop.clone();
        let thread = std::thread::spawn(move || {
            while !s2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((c, _)) => {
                        if c.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let st = state.clone();
                        std::thread::spawn(move || st.handle(c));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Ok(Mirror {
            port,
            stop,
            stats,
            thread: Some(thread),
        })
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Counters.
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// The cache directory's files, for tests and reports.
    pub fn cached(cache: &Path) -> usize {
        std::fs::read_dir(cache)
            .map(|d| {
                d.flatten()
                    .filter(|e| !e.file_name().to_string_lossy().ends_with(".partial"))
                    .count()
            })
            .unwrap_or(0)
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        seen: Mutex<Vec<(String, Option<String>)>>,
    }

    impl Upstream for Fake {
        fn get(&self, url: &str, a: Option<&str>) -> Result<(u16, Vec<u8>), String> {
            self.seen
                .lock()
                .unwrap()
                .push((url.to_string(), a.map(str::to_string)));
            if url.ends_with("/simple/demo-pkg/") {
                return Ok((200, b"<a href=\"https://files.example/packages/aa/demo_pkg-1.0-py3-none-any.whl#sha256=00\">demo</a>".to_vec()));
            }
            if url.ends_with("demo_pkg-1.0-py3-none-any.whl") {
                return Ok((200, b"WHEEL".to_vec()));
            }
            Ok((404, Vec::new()))
        }
    }

    struct Key;
    impl Auth for Key {
        fn authorization(&self, url: &str) -> Option<String> {
            url.starts_with("https://index.example/")
                .then(|| "Basic c2VjcmV0".to_string())
        }
    }

    fn get(port: u16, path: &str) -> (String, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: mirror.test:{port}\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (head.lines().next().unwrap().to_string(), body.to_string())
    }

    #[test]
    fn pages_are_rewritten_files_cached_and_credentials_stay_upstream() {
        let cache = tempfile::tempdir().unwrap();
        let fake = Arc::new(Fake {
            seen: Mutex::new(Vec::new()),
        });
        let cfg = Config {
            index: "https://index.example/simple".into(),
            files: "https://files.example".into(),
            cache: cache.path().into(),
            max_bytes: 1 << 20,
        };
        let m = Mirror::start(cfg, fake.clone(), Some(Arc::new(Key))).unwrap();
        let (status, page) = get(m.port(), "/simple/Demo_Pkg/");
        assert_eq!(status, "HTTP/1.1 200 OK");
        let link = format!(
            "http://mirror.test:{}/files/packages/aa/demo_pkg-1.0-py3-none-any.whl#sha256=00",
            m.port()
        );
        assert!(page.contains(&link), "{page}");
        assert!(
            !page.contains("c2VjcmV0") && !page.contains("Basic"),
            "the credential never reaches the client"
        );
        let (s1, b1) = get(m.port(), "/files/packages/aa/demo_pkg-1.0-py3-none-any.whl");
        let (s2, b2) = get(
            m.port(),
            &format!(
                "http://mirror.test:{}/files/packages/aa/demo_pkg-1.0-py3-none-any.whl",
                m.port()
            ),
        );
        assert_eq!(
            (s1.as_str(), b1.as_str(), s2.as_str(), b2.as_str()),
            ("HTTP/1.1 200 OK", "WHEEL", "HTTP/1.1 200 OK", "WHEEL")
        );
        assert_eq!(m.stats().cache_hits.load(Ordering::Relaxed), 1);
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!(
            seen[0],
            (
                "https://index.example/simple/demo-pkg/".to_string(),
                Some("Basic c2VjcmV0".to_string())
            ),
            "normalised, with the credential upstream"
        );
        assert_eq!(seen[1].1, None, "files on another host get no credential");
        for bad in [
            "/simple/../etc/",
            "/files/../../etc/passwd",
            "/files//etc/passwd",
            "/admin",
            "/simple/a%2Fb/",
        ] {
            assert_eq!(get(m.port(), bad).0, "HTTP/1.1 404 Not Found", "{bad}");
        }
    }

    #[test]
    fn names_are_normalised() {
        assert_eq!(normalise("Foo.Bar__baz").as_deref(), Some("foo-bar-baz"));
        assert_eq!(normalise("../x"), None);
        assert!(valid_file_path("packages/ab/cd/x-1.0.tar.gz"));
        assert!(!valid_file_path("packages/../x"));
    }
}
