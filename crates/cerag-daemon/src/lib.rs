//! The local daemon (BP-10, BP-12).
//!
//! One daemon per user serves every repository from one shared index (NFR-060):
//!
//! - [`server`]: the daemon. It listens on a Unix socket in a private directory (on Windows, loopback
//!   TCP with a token: [`transport`]), answers tool calls with one engine per repository, and
//!   supervises the indexer.
//! - [`client`]: the thin client. `cerag mcp` started by each agent forwards over the socket
//!   ([`client::RemoteApi`]), starting the daemon if needed and replacing one from an older binary.
//! - [`indexer`]: a child process at background priority that watches the repositories in use and keeps
//!   their working-tree overlays current ([`overlay`]).
//! - [`governance`]: scheduling priority, battery back-off and the memory cap (NFR-004).
//! - [`transport`]: how clients reach the daemon on each platform (NFR-071, BP-55).
//! - [`update`]: signature checks for the update channel (SEC-044).
//! - [`watch`]: debounced file-system events (BP-10).

pub mod client;
pub mod governance;
pub mod indexer;
pub mod overlay;
pub mod paths;
pub mod protocol;
pub mod server;
pub mod transport;
pub mod update;
pub mod watch;

pub use watch::{Batch, Relevance, WatchOptions, relevance, watch};
