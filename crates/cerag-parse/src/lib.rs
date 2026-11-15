//! Language registry, tree-sitter host and isolated parser workers (BP-08).
//!
//! - [`registry`]: languages from `languages/<lang>/`, with detection by name, extension, shebang,
//!   modeline and `.gitattributes` overrides (ING-009).
//! - [`extract`]: facts from a tree-sitter parse (ING-020 to ING-023).
//! - [`patterns`]: definitions from line patterns for languages without a grammar (ING-024).
//! - [`embedded`]: Markdown fences, HTML scripts and notebook cells (ING-025).
//! - [`worker`] and [`pool`]: extraction in sandboxed worker processes (SEC-002, SEC-051).
//! - [`grammars`]: linked grammars and their pinned versions (SEC-041).
//!
//! See `docs/parsing.md`.

mod docs;
pub mod embedded;
pub mod extract;
pub mod grammars;
pub mod patterns;
pub mod pool;
pub mod registry;
pub mod worker;

pub use extract::{ExtractError, ExtractOptions};
pub use pool::{Isolation, run};
pub use registry::{Language, Overrides, Registry};
pub use worker::{Job, JobResult, worker_main};

use cerag_facts::FactSegment;

/// Extracts facts from a blob in a registry language. Positions are byte offsets into `bytes`; a
/// leading UTF-8 byte-order mark is skipped, not removed.
pub fn extract_text(
    lang: &Language,
    bytes: &[u8],
    opts: &ExtractOptions,
) -> Result<FactSegment, ExtractError> {
    let mut seg = extract_inner(lang, bytes, opts)?;
    docs::annotate(&mut seg, bytes);
    Ok(seg)
}

/// Facts without the blob-level annotations.
fn extract_inner(lang: &Language, bytes: &[u8], opts: &ExtractOptions) -> Result<FactSegment, ExtractError> {
    let base = if bytes.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    let src = &bytes[base..];
    if lang.grammar.is_some() {
        return extract::extract_tree(lang, bytes, base, src, opts);
    }
    if lang.patterns.is_empty() {
        return Err(ExtractError::Unsupported(lang.name.clone()));
    }
    match std::str::from_utf8(src) {
        Ok(s) => patterns::extract_patterns(lang, bytes, base, s).map_err(ExtractError::Pack),
        Err(_) => {
            let mut seg = extract::empty_segment(
                &lang.name,
                lang.tier,
                &lang.extractor,
                cerag_facts::Precision::Pattern,
                bytes,
            );
            seg.parse_status.incomplete = Some("not UTF-8".into());
            Ok(seg)
        }
    }
}

/// The extractor ID for a file: its language's, or the embedded extractor's for host formats.
pub fn extractor_for(path: &str, lang: Option<&Language>) -> Option<String> {
    match lang {
        Some(l) => Some(l.extractor.clone()),
        None => embedded::Host::of(path).map(|_| embedded::extractor()),
    }
}

/// Checks every language pack: queries compile, node kinds exist, captures use the vocabulary.
pub fn validate_packs() -> Result<(), String> {
    for l in Registry::builtin().languages() {
        if l.grammar.is_some() {
            extract::compiled(l).map_err(|e| e.to_string())?;
        } else {
            patterns::validate(l)?;
        }
    }
    Ok(())
}
