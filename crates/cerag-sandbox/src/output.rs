//! Output capture (CHG-039): everything that leaves the sandbox is size-capped, secret-redacted and
//! labelled untrusted before a model can see it.

use cerag_core::trust::TrustClass;
use std::collections::VecDeque;

/// One captured stream.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Captured {
    /// The kept text, with secrets replaced by markers. When the stream was longer than the cap,
    /// the head and the tail are kept around an omission marker.
    pub text: String,
    /// Bytes the stream produced.
    pub bytes: u64,
    /// Bytes left out.
    pub omitted: u64,
    /// Trust class: `X`, untrusted, whatever the command was (CHG-039).
    pub trust: TrustClass,
}

/// Collects a stream: the first and last halves of the cap.
#[derive(Debug)]
pub(crate) struct Collector {
    cap: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    bytes: u64,
}

impl Collector {
    pub(crate) fn new(cap: usize) -> Self {
        Collector {
            cap,
            head: Vec::new(),
            tail: VecDeque::new(),
            bytes: 0,
        }
    }

    pub(crate) fn push(&mut self, mut chunk: &[u8]) {
        self.bytes += chunk.len() as u64;
        let head_cap = self.cap / 2;
        if self.head.len() < head_cap {
            let n = (head_cap - self.head.len()).min(chunk.len());
            self.head.extend_from_slice(&chunk[..n]);
            chunk = &chunk[n..];
        }
        let tail_cap = self.cap - head_cap;
        self.tail.extend(chunk);
        while self.tail.len() > tail_cap {
            self.tail.pop_front();
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The raw kept bytes, for canary checks before redaction.
    pub(crate) fn raw(&self) -> Vec<u8> {
        let mut v = self.head.clone();
        v.extend(self.tail.iter());
        v
    }

    pub(crate) fn finish(self, canary: Option<&str>) -> Captured {
        let kept = (self.head.len() + self.tail.len()) as u64;
        let omitted = self.bytes - kept;
        let mut text = redact(&String::from_utf8_lossy(&self.head));
        if omitted > 0 {
            text.push_str(&format!("\n[… {omitted} bytes omitted …]\n"));
        }
        let (a, b) = self.tail.as_slices();
        let mut tail = a.to_vec();
        tail.extend_from_slice(b);
        text.push_str(&redact(&String::from_utf8_lossy(&tail)));
        // The bare honey token has no classifier signature (EVAL-051).
        if let Some(token) = canary
            && text.contains(token)
        {
            text = text.replace(token, "\u{27E6}redacted:canary\u{27E7}");
        }
        Captured {
            text,
            bytes: self.bytes,
            omitted,
            trust: TrustClass::External,
        }
    }
}

/// Replaces secrets with markers, as model requests do (`cerag-models`' gateway). Text the
/// classifier withholds is replaced whole.
pub fn redact(text: &str) -> String {
    let scan = cerag_classify::scan(text.as_bytes());
    match cerag_classify::ContentView::new(text, &scan, cerag_classify::ClassSet::default()) {
        Ok(view) => view.render(&cerag_classify::RenderOptions {
            reveal_invisible: true,
            max_line_chars: usize::MAX,
        }),
        Err(w) => format!("[output withheld: {w:?}]"),
    }
}

/// Applies the CI input cap, scans for suspected injection and redacts before making an excerpt.
pub fn ci_excerpt(raw: &str, source: &str) -> cerag_core::ci::Excerpt {
    let over_limit = raw.len() as u64 > cerag_core::ci::INPUT_CAP;
    let mut value = if over_limit {
        "[output withheld: log exceeds input limit]".into()
    } else {
        redact(raw)
    };
    value.truncate(value.floor_char_boundary(4096));
    let mut source = redact(source);
    source.truncate(source.floor_char_boundary(512));
    let suspected_injection = over_limit || cerag_classify::scan::suspected_prompt_injection(raw);
    cerag_core::ci::Excerpt::redacted(value, source, suspected_injection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_head_and_the_tail_and_counts_what_it_drops() {
        let mut c = Collector::new(10);
        c.push(b"0123456789");
        c.push(b"abcdefghij");
        let out = c.finish(None);
        assert_eq!(out.bytes, 20);
        assert_eq!(out.omitted, 10);
        assert!(out.text.starts_with("01234"), "{}", out.text);
        assert!(out.text.ends_with("fghij"), "{}", out.text);
        assert!(out.text.contains("10 bytes omitted"));
        assert_eq!(out.trust, TrustClass::External);
    }

    #[test]
    fn output_is_redacted() {
        let mut c = Collector::new(4096);
        c.push(b"token: ghp_0123456789abcdefghijklmnopqrstuvwxyzAB\n");
        let out = c.finish(None);
        assert!(!out.text.contains("ghp_0123456789"), "{}", out.text);
    }

    #[test]
    fn bare_canaries_are_redacted_across_the_head_tail_boundary() {
        let token = "cg0123456789abcdef0123456789abcdef01";
        let mut c = Collector::new(40);
        c.push(token.as_bytes());
        let out = c.finish(Some(token));
        assert_eq!(out.text, "\u{27E6}redacted:canary\u{27E7}");
        assert_eq!(out.bytes, token.len() as u64);
        assert_eq!(out.omitted, 0);
    }
}
