//! How clients reach the daemon (NFR-071, BP-55).
//!
//! - **Unix socket** (macOS, Linux; the default there): `run/daemon.sock`, mode 0600 in a 0700
//!   directory. Only its owner can connect, as with an SSH agent.
//! - **Loopback TCP with a token** (native Windows; on Unix with `CERAG_DAEMON_TRANSPORT=tcp`): the
//!   daemon listens on `127.0.0.1` on a port the system picks, and writes `run/daemon.endpoint`: the
//!   address and a 256-bit random token. Every connection must present the token as its first line
//!   within two seconds, compared in constant time, or it is closed unanswered. The endpoint file is the
//!   access boundary: on Unix it is mode 0600 in the 0700 run directory; on Windows it lives under the
//!   user's profile (`%LOCALAPPDATA%\cerag`), whose access control list admits only that user, SYSTEM
//!   and administrators. Another local user can reach the port but cannot read the token.
//!
//! The token changes every time the daemon starts; a client reads it from the file each time it
//! connects.

use crate::paths::Layout;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

/// How long a TCP client has to present its token.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(2);

/// Which transport this build and environment use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A Unix-domain socket.
    Unix,
    /// Loopback TCP with a token.
    Tcp,
}

/// The transport in use: TCP on Windows, else a Unix socket unless `CERAG_DAEMON_TRANSPORT=tcp`.
pub fn kind() -> Kind {
    if cfg!(windows) || std::env::var("CERAG_DAEMON_TRANSPORT").is_ok_and(|v| v == "tcp") {
        Kind::Tcp
    } else {
        Kind::Unix
    }
}

/// One connection, either way.
#[derive(Debug)]
pub enum Stream {
    /// A Unix socket.
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    /// Loopback TCP.
    Tcp(TcpStream),
}

impl Stream {
    /// A second handle to the same connection.
    pub fn try_clone(&self) -> std::io::Result<Self> {
        Ok(match self {
            #[cfg(unix)]
            Stream::Unix(s) => Stream::Unix(s.try_clone()?),
            Stream::Tcp(s) => Stream::Tcp(s.try_clone()?),
        })
    }

    /// Sets the read timeout.
    pub fn set_read_timeout(&self, d: Option<Duration>) -> std::io::Result<()> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.set_read_timeout(d),
            Stream::Tcp(s) => s.set_read_timeout(d),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.read(buf),
            Stream::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.write(buf),
            Stream::Tcp(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.flush(),
            Stream::Tcp(s) => s.flush(),
        }
    }
}

/// The daemon's listener.
#[derive(Debug)]
pub enum Listener {
    /// A Unix socket.
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixListener),
    /// Loopback TCP and the token connections must present.
    Tcp(TcpListener, [u8; 32]),
}

/// Admits connections: a Unix socket's peer is already its owner; a TCP peer must be on this machine
/// and present the token.
#[derive(Debug, Clone, Copy)]
pub struct Gate(Option<[u8; 32]>);

impl Gate {
    /// The connection, if admitted; a refused one is closed without a byte of reply.
    pub fn admit(&self, s: Stream) -> Option<Stream> {
        let Some(token) = self.0 else {
            return Some(s);
        };
        let Stream::Tcp(t) = s else {
            return None;
        };
        if !t.peer_addr().is_ok_and(|p| p.ip().is_loopback()) {
            return None;
        }
        t.set_read_timeout(Some(TOKEN_TIMEOUT)).ok()?;
        // Byte by byte, so nothing after the token line is consumed here.
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        while line.len() < 128 {
            match (&t).read(&mut b) {
                Ok(1) if b[0] == b'\n' => break,
                Ok(1) => line.push(b[0]),
                _ => {
                    let _ = t.shutdown(std::net::Shutdown::Both);
                    return None;
                }
            }
        }
        if !same(
            String::from_utf8_lossy(&line).trim().as_bytes(),
            hex(&token).as_bytes(),
        ) {
            let _ = t.shutdown(std::net::Shutdown::Both);
            return None;
        }
        t.set_read_timeout(None).ok()?;
        Some(Stream::Tcp(t))
    }
}

/// Writes `text` to `path` readable by its owner only (0600 on Unix; the profile's ACL on Windows),
/// replacing it atomically.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Constant-time equality.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Listener {
    /// Binds the transport of [`kind`] for `layout`; call under the daemon lock (leftovers of a daemon
    /// that did not exit cleanly are replaced).
    pub fn bind(layout: &Layout) -> Result<Self, String> {
        match kind() {
            #[cfg(unix)]
            Kind::Unix => {
                use std::os::unix::fs::PermissionsExt;
                let socket = layout.socket();
                let _ = std::fs::remove_file(&socket);
                let l = std::os::unix::net::UnixListener::bind(&socket)
                    .map_err(|e| format!("{}: {e}", socket.display()))?;
                std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| format!("{}: {e}", socket.display()))?;
                Ok(Listener::Unix(l))
            }
            #[cfg(not(unix))]
            Kind::Unix => Err("Unix sockets are not available on this platform".into()),
            Kind::Tcp => {
                let l = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("127.0.0.1: {e}"))?;
                let mut token = [0u8; 32];
                getrandom::fill(&mut token).map_err(|e| format!("no randomness for the token: {e}"))?;
                let addr = l.local_addr().map_err(|e| e.to_string())?;
                let endpoint = layout.endpoint();
                write_private(&endpoint, &format!("{addr} {}\n", hex(&token)))
                    .map_err(|e| format!("{}: {e}", endpoint.display()))?;
                Ok(Listener::Tcp(l, token))
            }
        }
    }

    /// Where clients connect, for the log.
    pub fn describe(&self, layout: &Layout) -> String {
        match self {
            #[cfg(unix)]
            Listener::Unix(_) => layout.socket().display().to_string(),
            Listener::Tcp(l, _) => format!(
                "{} (token in {})",
                l.local_addr().map(|a| a.to_string()).unwrap_or_default(),
                layout.endpoint().display()
            ),
        }
    }

    /// The next connection, not yet admitted: pass it to [`Gate::admit`] on its own thread, so a client
    /// that is slow to present its token never holds up the others.
    pub fn accept_raw(&self) -> std::io::Result<Stream> {
        match self {
            #[cfg(unix)]
            Listener::Unix(l) => l.accept().map(|(s, _)| Stream::Unix(s)),
            Listener::Tcp(l, _) => l.accept().map(|(s, _)| Stream::Tcp(s)),
        }
    }

    /// What admits connections of this listener.
    pub fn gate(&self) -> Gate {
        match self {
            #[cfg(unix)]
            Listener::Unix(_) => Gate(None),
            Listener::Tcp(_, t) => Gate(Some(*t)),
        }
    }

    /// The next connection, admitted or refused (`None`).
    pub fn accept(&self) -> std::io::Result<Option<Stream>> {
        let s = self.accept_raw()?;
        Ok(self.gate().admit(s))
    }

    /// Removes what clients connect through (on shutdown).
    pub fn cleanup(layout: &Layout) {
        let _ = std::fs::remove_file(layout.socket());
        let _ = std::fs::remove_file(layout.endpoint());
    }
}

/// Connects to the daemon of `layout` over the transport of [`kind`].
pub fn connect(layout: &Layout) -> std::io::Result<Stream> {
    match kind() {
        #[cfg(unix)]
        Kind::Unix => std::os::unix::net::UnixStream::connect(layout.socket()).map(Stream::Unix),
        #[cfg(not(unix))]
        Kind::Unix => Err(std::io::Error::other(
            "Unix sockets are not available on this platform",
        )),
        Kind::Tcp => {
            let text = std::fs::read_to_string(layout.endpoint())?;
            let (addr, token) = text
                .trim()
                .split_once(' ')
                .ok_or_else(|| std::io::Error::other("malformed daemon endpoint file"))?;
            let addr: std::net::SocketAddr = addr
                .parse()
                .map_err(|_| std::io::Error::other("malformed daemon endpoint address"))?;
            if !addr.ip().is_loopback() {
                return Err(std::io::Error::other(
                    "the daemon endpoint is not on this machine",
                ));
            }
            let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
            s.set_nodelay(true)?;
            s.write_all(format!("{token}\n").as_bytes())?;
            Ok(Stream::Tcp(s))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_connections_need_the_token_from_the_owners_file() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        crate::paths::ensure_private_dir(&layout.run_dir()).unwrap();
        // Bind TCP explicitly, whatever the platform default.
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = l.local_addr().unwrap();
        let token = [7u8; 32];
        write_private(&layout.endpoint(), &format!("{addr} {}\n", hex(&token))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(layout.endpoint()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the token file is the owner's alone");
        }
        let listener = Listener::Tcp(l, token);
        let server = std::thread::spawn(move || {
            let mut accepted = Vec::new();
            for _ in 0..3 {
                accepted.push(listener.accept().unwrap().is_some());
            }
            accepted
        });
        // No token, a wrong token, then the right one through `connect`'s file.
        let mut bad = TcpStream::connect(addr).unwrap();
        bad.write_all(b"\n").unwrap();
        let mut wrong = TcpStream::connect(addr).unwrap();
        wrong
            .write_all(format!("{}\n", hex(&[8u8; 32])).as_bytes())
            .unwrap();
        let text = std::fs::read_to_string(layout.endpoint()).unwrap();
        let (a, t) = text.trim().split_once(' ').unwrap();
        let mut good = TcpStream::connect(a).unwrap();
        good.write_all(format!("{t}\n").as_bytes()).unwrap();
        assert_eq!(server.join().unwrap(), vec![false, false, true]);
        // A refused connection is closed without a byte of reply.
        let mut buf = [0u8; 1];
        bad.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(bad.read(&mut buf).unwrap_or(0), 0);
    }
}
