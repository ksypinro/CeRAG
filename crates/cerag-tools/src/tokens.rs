//! Token estimates for result caps and reporting (TOOL-004, TOOL-012).
//!
//! Exact tokenizers arrive with the model gateway (BP-29, `ModelProvider::count_tokens`). Until then the
//! estimate is a deterministic, deliberately high approximation per model family: ASCII text costs one
//! token per `bytes_per_token` bytes, and every other character costs one token. Caps are enforced on
//! the estimate, so a cap that holds for the estimate holds for the real count in practice.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The model family whose tokenizer the estimate approximates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ModelFamily {
    /// No family declared: the most conservative ratio.
    #[default]
    Generic,
    /// Anthropic Claude models.
    Claude,
    /// OpenAI GPT models.
    Gpt,
    /// Google Gemini models.
    Gemini,
}

impl ModelFamily {
    /// Bytes of ASCII text per token, as a ratio of integers (numerator, denominator).
    fn ascii_ratio(self) -> (u64, u64) {
        match self {
            ModelFamily::Generic => (3, 1),
            ModelFamily::Claude => (7, 2),
            ModelFamily::Gpt | ModelFamily::Gemini => (4, 1),
        }
    }

    /// Lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            ModelFamily::Generic => "generic",
            ModelFamily::Claude => "claude",
            ModelFamily::Gpt => "gpt",
            ModelFamily::Gemini => "gemini",
        }
    }
}

/// Estimated tokens of `text` for `family`.
pub fn estimate(text: &str, family: ModelFamily) -> u64 {
    let (num, den) = family.ascii_ratio();
    let mut ascii = 0u64;
    let mut other = 0u64;
    for c in text.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    (ascii * den).div_ceil(num) + other
}

/// Default cap per call (TOOL-004).
pub const DEFAULT_CAP: u64 = 4_000;
/// Hard maximum per call (TOOL-004, SEC-014).
pub const MAX_CAP: u64 = 20_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_are_deterministic_and_conservative() {
        let code = "fn main() { println!(\"hello\"); }";
        assert_eq!(estimate(code, ModelFamily::Generic), 11);
        assert!(estimate(code, ModelFamily::Claude) <= estimate(code, ModelFamily::Generic));
        assert!(estimate(code, ModelFamily::Gpt) <= estimate(code, ModelFamily::Claude));
        assert_eq!(estimate("", ModelFamily::Generic), 0);
        assert_eq!(estimate("日本", ModelFamily::Gpt), 2);
    }
}
