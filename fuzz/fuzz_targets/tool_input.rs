#![no_main]
//! Fuzz target: untrusted tool input (BP-11). Arbitrary text as call arguments, cursors and search
//! queries: argument validation, cursor verification and the router never panic, and a cursor that was
//! not issued never verifies.

use cerag_tools::cursor::CursorKey;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    // Arguments: validation against every tool's schema.
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
        for d in cerag_tools::definitions(cerag_tools::Profile::Full) {
            let _ = cerag_tools::schema::validate(&d.input, &v);
        }
    }
    // Cursors: forged input never verifies.
    let key = CursorKey::from_bytes([7; 32]);
    assert!(key.verify(s, "search", "a", "g", 0).is_err(), "forged cursor verified");
    // The router: any text classifies, and regex routes compile.
    let plan = cerag_tools::router::route(s);
    for p in plan.paths {
        if let cerag_tools::router::Path::Regex(r) = p {
            let _ = regex::RegexBuilder::new(&r).size_limit(1 << 20).build();
        }
    }
});
