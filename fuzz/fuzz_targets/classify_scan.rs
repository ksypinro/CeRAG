#![no_main]
//! Fuzz target: scanning and rendering any bytes must never panic, rendering must keep line
//! structure, and no detected secret may survive rendering (BP-07, ING-082).

use cerag_classify::class::ClassSet;
use cerag_classify::{ContentView, RenderOptions, decode, scan};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let r = scan(data);
    let (_, text) = decode(data);
    let Some(text) = text else { return };
    if !r.complete {
        return;
    }
    let out = ContentView::new(&text, &r, ClassSet(0)).expect("a complete scan of this text builds a view").render(&RenderOptions::default());
    assert_eq!(out.matches('\n').count(), text.matches('\n').count());
    for f in &r.secrets {
        let v = &text[f.start as usize..f.end as usize];
        if v.len() >= 8 {
            assert!(!out.contains(v));
        }
    }
});
