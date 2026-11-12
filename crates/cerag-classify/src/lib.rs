//! File classes, secret ranges and Unicode flags (BP-07).
//!
//! - [`class`]: the class bitset and the per-class policy (ING-010, ING-011).
//! - [`rules`]: `rules/classify/*.yaml`, compiled once.
//! - [`path`]: path classification with `.cerag.yaml`, `.ceragignore` and `.gitattributes`, and the
//!   decision procedure that keeps the rule behind every class (ING-012).
//! - [`scan`]: encoding, header markers, minified code, secrets and Unicode in one pass over the text.
//! - [`view`]: [`ContentView`], the only way content leaves the index plane.
//!
//! See `docs/classification.md`.

pub mod class;
pub mod path;
pub mod rules;
pub mod scan;
pub mod unicode;
pub mod view;

pub use class::{ClassSet, Policy};
pub use path::{Decision, PathClassifier, RepoInputs};
pub use rules::Rules;
pub use scan::{
    Encoding, Limits, SCAN_VERSION, ScanResult, SecretRange, UnicodeFlag, decode, scan, scan_with,
};
pub use unicode::UnicodeKind;
pub use view::{ContentView, RenderOptions, Withheld};

/// Identifies this classifier in generation records: scan version and rules hash.
pub fn extractor_id() -> String {
    format!("classify/{SCAN_VERSION}/{}", Rules::builtin().hash())
}
