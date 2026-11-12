#![no_main]
//! Fuzz target: flag-name validation and lookup must never panic, and every accepted name must
//! satisfy the documented rule.

use cerag_core::flags::{spec, validate_flag_name};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        if validate_flag_name(s).is_ok() {
            assert!(s.contains('.') && s.is_ascii() && !s.starts_with('.') && !s.ends_with('.'));
        }
        let _ = spec(s);
    }
});
