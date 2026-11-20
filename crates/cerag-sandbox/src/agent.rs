//! The guest agent's protocol (BP-37): what runs inside a microVM and answers the host over vsock.
//!
//! One JSON request per line, one JSON reply per line:
//!
//! - `{"op":"exec","argv":[…],"cwd":"rel","timeout_s":N}` → `{"ok":{"code":0,"stdout":"…","stderr":"…"}}`
//! - `{"op":"write","path":"rel","data":[bytes]}` → `{"ok":{}}`
//! - `{"op":"read","path":"rel"}` → `{"ok":{"data":[bytes]}}`
//!
//! The agent treats the host's requests as untrusted input too (vsock abuse): lines over the size
//! cap are refused, unknown operations and fields are refused, paths must stay inside the workspace
//! (no absolute paths, no `..`, no symbolic links on the way), output is capped. [`serve`] works
//! over any stream: vsock in the VM (not built here: no KVM), a Unix socket in tests.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// Largest request line.
pub const MAX_REQUEST: u64 = 8 << 20;
/// Largest output returned per stream.
pub const MAX_OUTPUT: usize = 1 << 20;

/// A request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Runs a command.
    Exec {
        /// Program and arguments.
        argv: Vec<String>,
        /// Working directory, relative to the workspace.
        #[serde(default)]
        cwd: String,
        /// Seconds.
        timeout_s: u64,
    },
    /// Writes a file.
    Write {
        /// Path, relative to the workspace.
        path: String,
        /// Content.
        data: Vec<u8>,
    },
    /// Reads a file.
    Read {
        /// Path, relative to the workspace.
        path: String,
    },
}

/// Resolves a relative path inside `root`, refusing anything that leaves it.
pub fn inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if !p
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!("{rel}: not a relative path inside the workspace"));
    }
    let mut cur = root.to_path_buf();
    for c in p.components() {
        if let Component::Normal(n) = c {
            cur.push(n);
            if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(format!("{rel}: goes through a symbolic link"));
            }
        }
    }
    Ok(cur)
}

fn cap(mut b: Vec<u8>) -> String {
    b.truncate(MAX_OUTPUT);
    String::from_utf8_lossy(&b).to_string()
}

/// Handles one request.
pub fn handle(root: &Path, req: Request) -> Result<serde_json::Value, String> {
    match req {
        Request::Exec { argv, cwd, timeout_s } => {
            if argv.is_empty() {
                return Err("empty argv".into());
            }
            let dir = if cwd.is_empty() {
                root.to_path_buf()
            } else {
                inside(root, &cwd)?
            };
            let mut child = std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .current_dir(dir)
                .env_clear()
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let (mut so, mut se) = (child.stdout.take(), child.stderr.take());
            let t_out = std::thread::spawn(move || {
                let mut b = Vec::new();
                if let Some(s) = so.as_mut() {
                    let _ = s.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut b);
                }
                b
            });
            let t_err = std::thread::spawn(move || {
                let mut b = Vec::new();
                if let Some(s) = se.as_mut() {
                    let _ = s.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut b);
                }
                b
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(timeout_s.clamp(1, 3600));
            let status = loop {
                if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                    break Some(s);
                }
                if std::time::Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            let (o, e) = (t_out.join().unwrap_or_default(), t_err.join().unwrap_or_default());
            Ok(
                serde_json::json!({ "code": status.and_then(|s| s.code()), "timed_out": status.is_none(), "stdout": cap(o), "stderr": cap(e) }),
            )
        }
        Request::Write { path, data } => {
            let p = inside(root, &path)?;
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&p, data).map_err(|e| e.to_string())?;
            Ok(serde_json::json!({}))
        }
        Request::Read { path } => {
            let p = inside(root, &path)?;
            let mut b = Vec::new();
            std::fs::File::open(&p)
                .map_err(|e| e.to_string())?
                .take(MAX_REQUEST)
                .read_to_end(&mut b)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "data": b }))
        }
    }
}

/// Serves requests on a stream until it closes.
pub fn serve<S: Read + Write>(stream: S, root: &Path) -> std::io::Result<()> {
    let mut r = BufReader::new(stream);
    loop {
        let mut line = String::new();
        let n = (&mut r).take(MAX_REQUEST + 1).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        let reply = if n as u64 > MAX_REQUEST || !line.ends_with('\n') {
            serde_json::json!({ "error": "request too large" })
        } else {
            match serde_json::from_str::<Request>(line.trim_end()) {
                Ok(req) => match handle(root, req) {
                    Ok(v) => serde_json::json!({ "ok": v }),
                    Err(e) => serde_json::json!({ "error": e }),
                },
                Err(e) => serde_json::json!({ "error": format!("bad request: {e}") }),
            }
        };
        let w = r.get_mut();
        writeln!(w, "{reply}")?;
        w.flush()?;
        if n as u64 > MAX_REQUEST {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    fn call(s: &mut BufReader<UnixStream>, line: &str) -> serde_json::Value {
        writeln!(s.get_mut(), "{line}").unwrap();
        let mut out = String::new();
        s.read_line(&mut out).unwrap();
        serde_json::from_str(&out).unwrap()
    }

    #[test]
    fn requests_work_and_abuse_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("out")).unwrap();
        let (a, b) = UnixStream::pair().unwrap();
        let r = root.path().to_path_buf();
        let t = std::thread::spawn(move || serve(b, &r));
        let mut s = BufReader::new(a);
        assert_eq!(
            call(&mut s, r#"{"op":"write","path":"x/y.txt","data":[104,105]}"#)["ok"],
            serde_json::json!({})
        );
        assert_eq!(
            call(&mut s, r#"{"op":"read","path":"x/y.txt"}"#)["ok"]["data"],
            serde_json::json!([104, 105])
        );
        let e = call(
            &mut s,
            r#"{"op":"exec","argv":["/bin/sh","-c","cat x/y.txt; echo $HOME"],"timeout_s":5}"#,
        );
        assert_eq!(e["ok"]["stdout"], "hi\n", "no inherited environment: {e}");
        for bad in [
            r#"{"op":"read","path":"/etc/passwd"}"#,
            r#"{"op":"read","path":"../../etc/passwd"}"#,
            r#"{"op":"write","path":"out/pwned","data":[1]}"#,
            r#"{"op":"exec","argv":["/bin/true"],"cwd":"out","timeout_s":1}"#,
            r#"{"op":"spawn_shell"}"#,
            r#"{"op":"read","path":"x","extra":1}"#,
            "not json",
        ] {
            assert!(call(&mut s, bad).get("error").is_some(), "{bad}");
        }
        assert!(!outside.path().join("pwned").exists());
        let slow = call(&mut s, r#"{"op":"exec","argv":["/bin/sleep","5"],"timeout_s":1}"#);
        assert_eq!(slow["ok"]["timed_out"], true);
        drop(s);
        t.join().unwrap().unwrap();
    }

    #[test]
    fn an_oversized_request_is_refused_and_ends_the_session() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = UnixStream::pair().unwrap();
        let r = root.path().to_path_buf();
        let t = std::thread::spawn(move || serve(b, &r));
        let mut w = a.try_clone().unwrap();
        let writer = std::thread::spawn(move || {
            let chunk = vec![b'a'; 1 << 20];
            for _ in 0..9 {
                if w.write_all(&chunk).is_err() {
                    break;
                }
            }
        });
        let mut s = BufReader::new(a);
        let mut out = String::new();
        s.read_line(&mut out).unwrap();
        assert!(out.contains("request too large"), "{out}");
        t.join().unwrap().unwrap();
        let _ = writer.join();
    }
}
