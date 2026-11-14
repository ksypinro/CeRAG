//! The daemon's wire protocol: one JSON object per line over a Unix socket.
//!
//! A connection carries requests one after another; each gets one reply line. Lines over
//! [`MAX_FRAME`] are refused. [`Request::Hello`] reports the daemon's version and tool-manifest hash;
//! a client from a different build replaces the daemon rather than talk to it, so an agent never sees
//! tools that differ from its binary's pinned manifest (TOOL-066).

use cerag_api::Response;
use cerag_tools::tokens::ModelFamily;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Protocol version. Changes with any incompatible change to these types.
pub const PROTOCOL: u32 = 1;

/// Largest accepted line: 16 MiB.
pub const MAX_FRAME: u64 = 16 << 20;

/// A request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Version handshake.
    Hello,
    /// Run a tool against a repository.
    Call {
        /// Working-tree root.
        repo: PathBuf,
        /// Catalogue name, if not `local:<root>`.
        name: Option<String>,
        /// `core` or `full`.
        profile: String,
        /// Tool name.
        tool: String,
        /// Tool arguments.
        args: Value,
        /// Tokenizer family for estimates.
        #[serde(default)]
        family: ModelFamily,
        /// W3C trace context.
        traceparent: Option<String>,
    },
    /// Keep a repository's overlay current without a call.
    Watch {
        /// Working-tree root.
        repo: PathBuf,
        /// Catalogue name, if not `local:<root>`.
        name: Option<String>,
    },
    /// Daemon state.
    Status,
    /// Stop the daemon.
    Shutdown,
    /// Write the flight recorder's recent history to a directory (BP-57).
    DebugBundle {
        /// Directory to write.
        out: PathBuf,
    },
}

/// Version information.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Protocol version.
    pub protocol: u32,
    /// `cerag` version.
    pub version: String,
    /// Tool contract version.
    pub tools_version: String,
    /// Hash of the pinned tool manifest.
    pub manifest_hash: String,
    /// Process ID.
    pub pid: u32,
}

impl Hello {
    /// This build's values.
    pub fn current() -> Self {
        Self {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").into(),
            tools_version: cerag_tools::TOOLS_VERSION.into(),
            manifest_hash: cerag_tools::manifest_hash(),
            pid: std::process::id(),
        }
    }

    /// Whether a daemon reporting `self` serves exactly this build's tools.
    pub fn compatible(&self) -> bool {
        let me = Self::current();
        self.protocol == me.protocol && self.version == me.version && self.manifest_hash == me.manifest_hash
    }
}

/// One watched repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    /// Working-tree root.
    pub root: PathBuf,
    /// Catalogue name.
    pub name: String,
}

/// Daemon state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// Version information.
    pub hello: Hello,
    /// Seconds since start.
    pub uptime_secs: u64,
    /// Tool calls served.
    pub calls: u64,
    /// Repositories with an engine.
    pub repositories: Vec<Watched>,
    /// Daemon resident memory, bytes.
    pub rss_bytes: Option<u64>,
    /// Indexer process ID.
    pub indexer_pid: Option<u32>,
    /// Indexer resident memory, bytes.
    pub indexer_rss_bytes: Option<u64>,
    /// Indexer restarts since start.
    pub indexer_restarts: u32,
    /// Memory cap, bytes.
    pub memory_cap_bytes: u64,
    /// How the indexer's priority is lowered.
    pub governance: String,
    /// Running on battery power, if known.
    pub on_battery: Option<bool>,
}

/// A reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    /// To [`Request::Hello`].
    Hello(Hello),
    /// To [`Request::Call`].
    Call(Response),
    /// To [`Request::Status`].
    Status(Box<Status>),
    /// Done.
    Ok,
    /// The request failed.
    Error {
        /// What went wrong.
        message: String,
    },
}

/// Writes one frame.
pub fn write_frame<T: Serialize>(w: &mut impl Write, value: &T) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

/// Reads one frame; `None` at end of stream.
pub fn read_frame<T: for<'de> Deserialize<'de>, R: BufRead>(r: &mut R) -> std::io::Result<Option<T>> {
    let mut line = Vec::new();
    let n = std::io::Read::take(&mut *r, MAX_FRAME + 1).read_until(b'\n', &mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if n as u64 > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame larger than 16 MiB",
        ));
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_oversized_frames_are_refused() {
        let req = Request::Call {
            repo: "/r".into(),
            name: None,
            profile: "core".into(),
            tool: "search".into(),
            args: serde_json::json!({"query": "x\ny"}),
            family: ModelFamily::Claude,
            traceparent: None,
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).unwrap();
        write_frame(&mut buf, &Request::Hello).unwrap();
        assert_eq!(
            buf.iter().filter(|b| **b == b'\n').count(),
            2,
            "one line per frame"
        );
        let mut r = std::io::BufReader::new(&buf[..]);
        assert_eq!(read_frame::<Request, _>(&mut r).unwrap(), Some(req));
        assert_eq!(read_frame::<Request, _>(&mut r).unwrap(), Some(Request::Hello));
        assert_eq!(read_frame::<Request, _>(&mut r).unwrap(), None);
        let big = vec![b'a'; (MAX_FRAME + 10) as usize];
        assert!(read_frame::<Request, _>(&mut std::io::BufReader::new(&big[..])).is_err());
        assert!(Hello::current().compatible());
    }
}
