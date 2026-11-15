#![no_main]
//! Fuzz target: citations in untrusted model output (BP-20). Parsing and extraction never panic,
//! offsets lie inside the text on character boundaries, and the grounding blocks and quote checks
//! never panic either.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    let _ = cerag_context::cite::parse(s);
    let cites = cerag_context::cite::extract(s);
    for c in &cites {
        assert!(c.offset <= s.len() && s.is_char_boundary(c.offset), "offset outside the text");
        if let (Some(a), Some(b)) = (c.start_line, c.end_line) {
            assert!(a >= 1 && b >= a, "invalid range accepted");
        }
    }
    let blocks = cerag_context::grounding::blocks(s);
    let offsets: Vec<usize> = cites.iter().map(|c| c.offset).collect();
    for q in cerag_context::grounding::quotes(s, &blocks, &offsets) {
        assert!(q.start <= q.end && q.end <= s.len());
        let _ = cerag_context::grounding::check_quote(&s[q.start..q.end], s);
    }
});
