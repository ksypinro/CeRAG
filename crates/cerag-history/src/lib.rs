//! Rename-aware history, syntax-level diffs and co-change mining (BP-16).
//!
//! - [`cochange`]: which files change together, with support and confidence, over a window of
//!   commits, following renames and leaving out bulk commits (GRA-063).
//! - [`syntax`]: a diff between two versions of a file at symbol level: each change classified as
//!   added, removed, signature, body, formatting only, renamed or moved (ING-096).
//! - [`symbols`]: the history of one symbol: the commits whose syntax diff touched it, tracked across
//!   file and symbol renames, ending at the commit that introduced it (GRA-062).
//!
//! History is read through `cerag_git::Repo::changes` (`git log --raw -M`), so renames come from Git's
//! similarity detection (ING-008). Nothing here returns file content: only paths, names and change
//! kinds.

pub mod cochange;
pub mod symbols;
pub mod syntax;

pub use cochange::{CoChange, Coupling, Rename};
pub use symbols::{FileEvent, SymbolEvent, file_history, symbol_history};
pub use syntax::{Change, SymbolChange, diff};
