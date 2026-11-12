//! Benchmark harness example: flag lookups and canonical index configuration.
#![allow(missing_docs)] // criterion's macros generate undocumented functions

use cerag_core::flags::FlagSet;
use criterion::{Criterion, criterion_group, criterion_main};
use std::hint::black_box;

fn bench_flags(c: &mut Criterion) {
    let mut set = FlagSet::new();
    set.set("retrieval.dense", true).unwrap();
    c.bench_function("flags/is_enabled", |b| {
        b.iter(|| set.is_enabled(black_box("retrieval.dense")))
    });
    c.bench_function("flags/index_canonical", |b| {
        b.iter(|| black_box(&set).index_canonical())
    });
}

criterion_group!(benches, bench_flags);
criterion_main!(benches);
