//! The tokenizer abstraction (CTX-040).
//!
//! The caller declares a model family (the tool layer maps families to its per-family estimators), or
//! supplies a counting callback, for instance a provider's token-counting endpoint. Without either,
//! [`Conservative`] estimates high: one token per three ASCII bytes and per other character, plus a
//! safety margin. Budgets are enforced on whatever the tokenizer reports.

/// Counts tokens.
pub trait Tokenizer {
    /// Tokens of `text`.
    fn count(&self, text: &str) -> u64;
    /// A name for the pack header: `generic`, `claude`, `callback`, ...
    fn name(&self) -> String;
}

/// The conservative estimator with a safety margin, for callers that declare nothing.
#[derive(Debug, Clone, Copy)]
pub struct Conservative {
    /// Extra share added to the estimate.
    pub margin: f64,
}

impl Default for Conservative {
    fn default() -> Self {
        Self { margin: 0.1 }
    }
}

impl Tokenizer for Conservative {
    fn count(&self, text: &str) -> u64 {
        let (mut ascii, mut other) = (0u64, 0u64);
        for c in text.chars() {
            if c.is_ascii() {
                ascii += 1;
            } else {
                other += 1;
            }
        }
        let base = ascii.div_ceil(3) + other;
        base + (base as f64 * self.margin).ceil() as u64
    }

    fn name(&self) -> String {
        "conservative".into()
    }
}

/// A caller-supplied counting function.
pub struct Callback<F: Fn(&str) -> u64> {
    /// The function.
    pub count: F,
    /// Its name.
    pub name: String,
}

impl<F: Fn(&str) -> u64> Tokenizer for Callback<F> {
    fn count(&self, text: &str) -> u64 {
        (self.count)(text)
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}

/// The default effective-context ceiling (CON-070): the smaller of half the advertised window and
/// 120,000 tokens.
pub fn ceiling(window: u64) -> u64 {
    (window / 2).min(120_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conservative_estimates_are_high_and_callbacks_are_used() {
        let t = Conservative::default();
        // 30 ASCII bytes: 10 tokens, plus the 10% margin.
        assert_eq!(t.count(&"a".repeat(30)), 11);
        assert_eq!(t.count("日本"), 3);
        let c = Callback {
            count: |s: &str| s.split_whitespace().count() as u64,
            name: "words".into(),
        };
        assert_eq!(c.count("a b c"), 3);
        assert_eq!(c.name(), "words");
        assert_eq!(ceiling(200_000), 100_000);
        assert_eq!(ceiling(1_000_000), 120_000);
    }
}
