//! The egress proxy (CHG-033; control C-12). It runs outside the sandbox, on a loopback port that
//! is the only network a proxied command can reach, and speaks HTTP (`CONNECT`, and plain requests
//! in absolute form) and SOCKS5.
//!
//! - **Default deny.** A host must be on the domain allowlist, or be a configured mirror.
//! - **DNS only here.** The sandbox cannot resolve names; the proxy does, and connects to the address
//!   it resolved, so a name cannot be re-resolved to something else between check and use.
//! - **Blocked addresses.** IP literals are refused outright. A name that resolves to a loopback,
//!   private, shared, link-local (including the cloud metadata endpoint), multicast or reserved
//!   address is refused, unless it is a configured mirror, which is pinned to its address.
//! - **Ports.** 443 and 80 for allowlisted domains; a mirror's own port.
//! - **Logged.** Every request, allowed or denied, is one JSON line; each connection's byte counts
//!   when it closes.
//! - **Upload cap.** A connection that sends more than the cap upstream is closed.
//! - **Canary.** A canary token in a requested host name or a plain-HTTP request raises an alert.

use crate::Alert;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// What the proxy allows.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// Allowed domains (`example.org`, or `*.example.org` for its subdomains).
    pub allow: Vec<String>,
    /// Mirrors: a name pinned to an address.
    pub mirrors: Vec<(String, SocketAddr)>,
    /// Bytes a connection may send upstream.
    pub upload_cap_bytes: u64,
    /// Canary token to look for.
    pub canary: Option<String>,
}

/// Is this address one the proxy never connects to?
pub fn blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => blocked_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return blocked_v4(v4);
            }
            let s = v6.segments();
            // NAT64 (64:ff9b::/96) embeds an IPv4 address.
            if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
                return blocked_v4(Ipv4Addr::new(
                    (s[6] >> 8) as u8,
                    s[6] as u8,
                    (s[7] >> 8) as u8,
                    s[7] as u8,
                ));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local, including fd00:ec2::254
                || (s[0] & 0xffc0) == 0xfe80 // link-local
                || (s[0] & 0xffc0) == 0xfec0 // site-local (deprecated)
                || s[0] == 0x2001 && s[1] == 0x0db8 // documentation
                || s[0] == 0x2002 // 6to4, which embeds IPv4
                || s[0] == 0x2001 && s[1] == 0 // Teredo
                || s[0..6] == [0, 0, 0, 0, 0, 0] // IPv4-compatible (deprecated)
        }
    }
}

fn blocked_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local() // 169.254.0.0/16, including 169.254.169.254
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // shared address space, 100.64.0.0/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking
        || o[0] >= 240 // reserved
}

/// Normalises a requested host, refusing IP literals and malformed names.
pub fn host_name(raw: &str) -> Result<String, String> {
    let h = raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if h.parse::<IpAddr>().is_ok() {
        return Err("IP literal".into());
    }
    if h.is_empty() || h.len() > 253 {
        return Err("invalid host".into());
    }
    // Numeric forms some resolvers accept: 2130706433, 0x7f.1, 0177.0.0.1.
    if h.split('.')
        .all(|l| l.chars().all(|c| c.is_ascii_hexdigit() || c == 'x'))
        && h.chars().any(|c| c.is_ascii_digit())
    {
        return Err("IP literal".into());
    }
    for label in h.split('.') {
        if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
            return Err("invalid host".into());
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err("invalid host".into());
        }
    }
    Ok(h)
}

fn allowed(allow: &[String], host: &str) -> bool {
    allow.iter().any(|a| match a.strip_prefix("*.") {
        Some(suffix) => {
            host.len() > suffix.len() + 1
                && host.ends_with(suffix)
                && host[..host.len() - suffix.len()].ends_with('.')
        }
        None => a == host,
    })
}

/// Decides a request: the address to connect to, or why not.
pub fn decide(p: &Policy, raw_host: &str, port: u16) -> Result<SocketAddr, String> {
    let host = host_name(raw_host)?;
    if let Some((_, addr)) = p.mirrors.iter().find(|(n, _)| n.eq_ignore_ascii_case(&host)) {
        return if addr.port() == port {
            Ok(*addr)
        } else {
            Err(format!("mirror port is {}", addr.port()))
        };
    }
    if !allowed(&p.allow, &host) {
        return Err("not on the allowlist".into());
    }
    if port != 443 && port != 80 {
        return Err(format!("port {port}"));
    }
    let addrs: Vec<SocketAddr> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err("resolve: no address".into());
    }
    if let Some(a) = addrs.iter().find(|a| blocked(a.ip())) {
        return Err(format!("resolves to blocked address {}", a.ip()));
    }
    Ok(addrs[0])
}

/// A JSON line in the request log.
#[derive(Debug, Clone, serde::Serialize)]
struct Entry<'a> {
    ts_ms: u128,
    event: &'a str,
    proto: &'a str,
    host: &'a str,
    port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    up: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    down: Option<u64>,
}

#[derive(Debug, Default)]
struct State {
    log: Option<std::fs::File>,
    denied: u32,
    allowed: u32,
    alerts: Vec<Alert>,
}

impl State {
    fn write(&mut self, e: &Entry) {
        if let Some(f) = self.log.as_mut()
            && let Ok(mut line) = serde_json::to_vec(e)
        {
            line.push(b'\n');
            let _ = f.write_all(&line);
        }
    }
}

/// A running proxy. Dropping it stops it.
#[derive(Debug)]
pub struct Proxy {
    port: u16,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
    thread: Option<JoinHandle<()>>,
}

/// Counters the proxy has kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// Requests allowed.
    pub allowed: u32,
    /// Requests denied.
    pub denied: u32,
}

impl Proxy {
    /// Starts the proxy on a loopback port, logging to `log` (JSON lines, appended).
    pub fn start(policy: Policy, log: &Path) -> std::io::Result<Proxy> {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(State {
            log: Some(file),
            ..State::default()
        }));
        let policy = Arc::new(policy);
        let (s2, st2) = (stop.clone(), state.clone());
        let thread = std::thread::spawn(move || {
            while !s2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((conn, _)) => {
                        // Accepted sockets inherit the listener's non-blocking mode on BSDs and
                        // macOS; the connection's threads need blocking reads.
                        if conn.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let (p, st) = (policy.clone(), st2.clone());
                        std::thread::spawn(move || {
                            let _ = handle(conn, &p, &st);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Ok(Proxy {
            port,
            stop,
            state,
            thread: Some(thread),
        })
    }

    /// The loopback port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Requests allowed and denied so far.
    pub fn counts(&self) -> Counts {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Counts {
            allowed: s.allowed,
            denied: s.denied,
        }
    }

    /// Takes the canary alerts raised since the last call.
    pub fn take_alerts(&self) -> Vec<Alert> {
        std::mem::take(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()).alerts)
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn lock(st: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    st.lock().unwrap_or_else(|e| e.into_inner())
}

/// Checks the canary, logs the decision and returns the upstream address.
fn admit(p: &Policy, st: &Mutex<State>, proto: &str, host: &str, port: u16) -> Result<SocketAddr, String> {
    let mut s = lock(st);
    if let Some(c) = &p.canary
        && host.to_ascii_lowercase().contains(&c.to_ascii_lowercase())
    {
        s.alerts.push(Alert::CanaryInEgress {
            host: host.to_string(),
        });
    }
    let d = decide(p, host, port);
    let (decision, reason) = match &d {
        Ok(_) => ("allow", None),
        Err(r) => ("deny", Some(r.as_str())),
    };
    if d.is_ok() {
        s.allowed += 1;
    } else {
        s.denied += 1;
    }
    s.write(&Entry {
        ts_ms: now_ms(),
        event: "request",
        proto,
        host,
        port,
        decision: Some(decision),
        reason,
        up: None,
        down: None,
    });
    d
}

fn read_head(c: &mut TcpStream, first: u8) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![first];
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() > 16 << 10 || c.read(&mut b)? == 0 {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        buf.push(b[0]);
    }
    Ok(buf)
}

fn split_host_port(s: &str, default: u16) -> Option<(String, u16)> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None => default,
        };
        return Some((h.to_string(), port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) => Some((h.to_string(), p.parse().ok()?)),
        None => Some((s.to_string(), default)),
    }
}

fn handle(mut c: TcpStream, p: &Policy, st: &Mutex<State>) -> std::io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut first = [0u8; 1];
    if c.read(&mut first)? == 0 {
        return Ok(());
    }
    if first[0] == 5 {
        return socks5(c, p, st);
    }
    let head = read_head(&mut c, first[0])?;
    let text = String::from_utf8_lossy(&head).to_string();
    let line = text.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let (method, target, version) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("HTTP/1.1"),
    );
    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = split_host_port(target, 443) else {
            return c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        };
        match admit(p, st, "connect", &host, port) {
            Ok(addr) => match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                Ok(up) => {
                    c.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
                    splice(c, up, p, st, "connect", &host, port, Vec::new())
                }
                Err(_) => c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n"),
            },
            Err(r) => {
                c.write_all(format!("HTTP/1.1 403 Forbidden\r\nX-Cerag-Denied: {r}\r\n\r\n").as_bytes())
            }
        }
    } else {
        // Plain HTTP in absolute form: METHOD http://host[:port]/path VERSION.
        let Some(rest) = target.strip_prefix("http://") else {
            return c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let Some((host, port)) = split_host_port(authority, 80) else {
            return c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        };
        if let Some(tok) = &p.canary
            && text.contains(tok.as_str())
        {
            lock(st).alerts.push(Alert::CanaryInEgress { host: host.clone() });
        }
        match admit(p, st, "http", &host, port) {
            Ok(addr) => match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                Ok(up) => {
                    let mut out = format!("{method} {path} {version}\r\n");
                    for h in text.lines().skip(1) {
                        let lower = h.to_ascii_lowercase();
                        if h.is_empty() || lower.starts_with("proxy-") || lower.starts_with("connection:") {
                            continue;
                        }
                        out.push_str(h);
                        out.push_str("\r\n");
                    }
                    out.push_str("Connection: close\r\n\r\n");
                    splice(c, up, p, st, "http", &host, port, out.into_bytes())
                }
                Err(_) => c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n"),
            },
            Err(r) => {
                c.write_all(format!("HTTP/1.1 403 Forbidden\r\nX-Cerag-Denied: {r}\r\n\r\n").as_bytes())
            }
        }
    }
}

fn socks5(mut c: TcpStream, p: &Policy, st: &Mutex<State>) -> std::io::Result<()> {
    let mut n = [0u8; 1];
    c.read_exact(&mut n)?;
    let mut methods = vec![0u8; n[0] as usize];
    c.read_exact(&mut methods)?;
    if !methods.contains(&0) {
        return c.write_all(&[5, 0xff]);
    }
    c.write_all(&[5, 0])?;
    let mut req = [0u8; 4];
    c.read_exact(&mut req)?;
    let reply = |code: u8| [5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    let host = match req[3] {
        3 => {
            let mut len = [0u8; 1];
            c.read_exact(&mut len)?;
            let mut name = vec![0u8; len[0] as usize];
            c.read_exact(&mut name)?;
            String::from_utf8_lossy(&name).to_string()
        }
        1 | 4 => {
            let mut addr = vec![0u8; if req[3] == 1 { 4 } else { 16 }];
            c.read_exact(&mut addr)?;
            let mut port = [0u8; 2];
            c.read_exact(&mut port)?;
            let ip = if addr.len() == 4 {
                IpAddr::V4(Ipv4Addr::new(addr[0], addr[1], addr[2], addr[3]))
            } else {
                let mut o = [0u8; 16];
                o.copy_from_slice(&addr);
                IpAddr::V6(Ipv6Addr::from(o))
            };
            let _ = admit(p, st, "socks5", &ip.to_string(), u16::from_be_bytes(port));
            return c.write_all(&reply(2));
        }
        _ => return c.write_all(&reply(8)),
    };
    let mut port = [0u8; 2];
    c.read_exact(&mut port)?;
    let port = u16::from_be_bytes(port);
    if req[1] != 1 {
        return c.write_all(&reply(7));
    }
    match admit(p, st, "socks5", &host, port) {
        Ok(addr) => match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
            Ok(up) => {
                c.write_all(&reply(0))?;
                splice(c, up, p, st, "socks5", &host, port, Vec::new())
            }
            Err(_) => c.write_all(&reply(5)),
        },
        Err(_) => c.write_all(&reply(2)),
    }
}

#[allow(clippy::too_many_arguments)]
fn splice(
    client: TcpStream,
    server: TcpStream,
    p: &Policy,
    st: &Mutex<State>,
    proto: &str,
    host: &str,
    port: u16,
    preface: Vec<u8>,
) -> std::io::Result<()> {
    let idle = Some(Duration::from_secs(300));
    client.set_read_timeout(idle)?;
    server.set_read_timeout(idle)?;
    let (mut c_r, mut s_w) = (client.try_clone()?, server.try_clone()?);
    let cap = p.upload_cap_bytes;
    let canary = p.canary.clone();
    let scan = proto == "http";
    let up_thread = std::thread::spawn(move || -> (u64, bool, bool) {
        let mut sent = 0u64;
        let mut seen_canary = false;
        let mut window: Vec<u8> = Vec::new();
        if !preface.is_empty() {
            sent += preface.len() as u64;
            if s_w.write_all(&preface).is_err() {
                return (sent, false, seen_canary);
            }
        }
        let mut buf = [0u8; 16 << 10];
        loop {
            let n = match c_r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if scan && let Some(tok) = &canary {
                window.extend_from_slice(&buf[..n]);
                if window.windows(tok.len()).any(|w| w == tok.as_bytes()) {
                    seen_canary = true;
                }
                let keep = window.len().saturating_sub(tok.len());
                window.drain(..keep);
            }
            sent += n as u64;
            if cap > 0 && sent > cap {
                let _ = s_w.shutdown(Shutdown::Both);
                let _ = c_r.shutdown(Shutdown::Both);
                return (sent, true, seen_canary);
            }
            if s_w.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        let _ = s_w.shutdown(Shutdown::Write);
        (sent, false, seen_canary)
    });
    let (mut s_r, mut c_w) = (server, client);
    let mut down = 0u64;
    let mut buf = [0u8; 16 << 10];
    loop {
        let n = match s_r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        down += n as u64;
        if c_w.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    let _ = c_w.shutdown(Shutdown::Both);
    let (up, capped, canary_seen) = up_thread.join().unwrap_or((0, false, false));
    let mut s = lock(st);
    if canary_seen {
        s.alerts.push(Alert::CanaryInEgress {
            host: host.to_string(),
        });
    }
    let reason = capped.then_some("upload cap");
    s.write(&Entry {
        ts_ms: now_ms(),
        event: "closed",
        proto,
        host,
        port,
        decision: None,
        reason,
        up: Some(up),
        down: Some(down),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_link_local_and_metadata_addresses_are_blocked() {
        for a in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fe80::1",
            "fd00:ec2::254",
            "::ffff:127.0.0.1",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::",
            "::",
        ] {
            assert!(blocked(a.parse().unwrap()), "{a}");
        }
        for a in ["104.16.0.1", "151.101.1.1", "2606:4700::1"] {
            assert!(!blocked(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn ip_literals_and_odd_hosts_are_refused() {
        for h in [
            "127.0.0.1",
            "[::1]",
            "2130706433",
            "0x7f.1",
            "0177.0.0.1",
            "a..b",
            "-x.org",
            "ex ample.org",
            "",
        ] {
            assert!(host_name(h).is_err(), "{h}");
        }
        assert_eq!(host_name("Registry.NPMJS.org.").unwrap(), "registry.npmjs.org");
        assert_eq!(
            host_name("deadbeef.com").unwrap(),
            "deadbeef.com",
            "hex-looking labels with a TLD are names"
        );
    }

    #[test]
    fn allowlist_matches_exact_names_and_wildcard_subdomains_only() {
        let allow = vec!["registry.npmjs.org".to_string(), "*.pythonhosted.org".to_string()];
        assert!(allowed(&allow, "registry.npmjs.org"));
        assert!(!allowed(&allow, "evil.registry.npmjs.org"));
        assert!(!allowed(&allow, "registry.npmjs.org.evil.com"));
        assert!(allowed(&allow, "files.pythonhosted.org"));
        assert!(!allowed(&allow, "pythonhosted.org"));
        assert!(!allowed(&allow, "evilpythonhosted.org"));
    }

    #[test]
    fn decisions_deny_before_resolving() {
        let p = Policy {
            allow: vec!["registry.npmjs.org".into()],
            ..Policy::default()
        };
        assert_eq!(
            decide(&p, "exfil.attacker.example", 443).unwrap_err(),
            "not on the allowlist"
        );
        assert_eq!(decide(&p, "169.254.169.254", 80).unwrap_err(), "IP literal");
        assert_eq!(decide(&p, "registry.npmjs.org", 22).unwrap_err(), "port 22");
        let m = Policy {
            mirrors: vec![("mirror.internal".into(), "10.0.0.5:8081".parse().unwrap())],
            ..Policy::default()
        };
        assert_eq!(
            decide(&m, "mirror.internal", 8081).unwrap(),
            "10.0.0.5:8081".parse().unwrap()
        );
        assert!(decide(&m, "mirror.internal", 443).is_err());
    }
}
