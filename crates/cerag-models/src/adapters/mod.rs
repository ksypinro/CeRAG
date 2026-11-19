//! Provider adapters. Each maps the common interfaces onto one provider's protocol: request shape,
//! authentication header, token accounting, tool-call format.

pub mod anthropic;
pub mod local;
pub mod openai;
pub mod openrouter;
pub mod tei;
pub mod voyage;

/// A token estimate for providers that do not report usage (self-hosted servers): one token per four
/// bytes of text, at least one per input.
pub fn estimate_tokens(texts: &[String]) -> u64 {
    texts.iter().map(|t| (t.len() as u64).div_ceil(4).max(1)).sum()
}
