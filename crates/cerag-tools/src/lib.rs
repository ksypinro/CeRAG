//! Agent-facing read tools and the result envelope (BP-11).
//!
//! - [`envelope`]: the result envelope, labelled data blocks and actionable errors (TOOL-004 to
//!   TOOL-014).
//! - [`engine`]: scope resolution, freshness and degradation (TOOL-030 to TOOL-033, TOOL-041).
//! - [`view`]: an indexed generation or a live scan of the working tree, read the same way.
//! - [`router`]: router v0 (TOOL-050 to TOOL-053).
//! - [`tools`]: `repo_map`, `tree`, `search`, `outline`, `open`, `symbol`, `history`, `index_status`;
//!   their pinned definitions and dispatch (TOOL-001, TOOL-020, TOOL-066).
//! - [`cursor`]: signed, expiring pagination cursors (SEC-054).
//! - [`render`]: the compact text rendering (TOOL-011).
//! - [`text`], [`tokens`], [`schema`]: display-safe strings, token estimates, input validation.
//!
//! Every tool is read-only and idempotent. None fetches a URL or reaches the network (SEC-006): the
//! only external process is the hardened `git` binary on a local repository.
//!
//! See `docs/tools.md`.

pub mod capture;
pub mod codemode;
pub mod common;
pub mod context_files;
pub mod cursor;
pub mod dense;
pub mod engine;
pub mod envelope;
pub mod explain;
pub mod learned;
pub mod locate;
pub mod notes;
pub mod prune;
pub mod render;
pub mod router;
pub mod schema;
pub mod text;
pub mod tokens;
pub mod tools;
pub mod view;

pub use engine::{CallContext, Clock, Engine, RepoTarget, RetrievalLayers, Trigger};
pub use envelope::{Envelope, ErrorCode, ToolError};
pub use tools::{Profile, TOOLS_VERSION, call, definitions, manifest, manifest_hash};
