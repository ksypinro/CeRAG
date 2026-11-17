//! The vector-store bake-off (BP-30, docs/adr/0018): every backend on the same clustered corpus,
//! spread over repository namespaces, with recall against exact search, filtered-search latency (the
//! caller's readable namespaces) and build time.
//!
//! pgvector runs when `CERAG_TEST_PGVECTOR` names a Postgres with the extension, for example
//! `host=127.0.0.1 port=5434 user=cerag password=cerag dbname=cerag sslmode=disable`. The full-size
//! bake-off is ignored; run it in release:
//! `cargo test --release -p cerag-server --test vector_bakeoff -- --ignored --nocapture`.

use cerag_server::pgvector::PgVector;
use cerag_vector::VectorStore;
use cerag_vector::bench::{Corpus, Measured, measure, measure_where};
use cerag_vector::flat::{Flat, Mode};
use cerag_vector::hnsw::Hnsw;
use cerag_vector::sqlite::SqliteVec;

fn pg(dims: usize, prefix: &str) -> Option<PgVector> {
    let url = std::env::var("CERAG_TEST_PGVECTOR").ok()?;
    let s = PgVector::connect(&url, dims, prefix).expect("pgvector");
    s.destroy().unwrap();
    Some(PgVector::connect(&url, dims, prefix).unwrap())
}

#[test]
fn pgvector_finds_the_true_neighbours_within_selected_namespaces() {
    let Some(s) = pg(32, "test_small_") else {
        eprintln!("CERAG_TEST_PGVECTOR is not set; skipping");
        return;
    };
    let c = Corpus::clustered(2_000, 32, 10, 10, 5);
    let m = measure(&s, &c, 10, 3).unwrap();
    assert_eq!(m.items, 2_000);
    assert!(m.recall_one >= 0.95 && m.recall_filtered >= 0.95, "{m:?}");
    // A namespace outside the selection is never returned.
    let (ns, _, v) = &c.items[0];
    let others: Vec<String> = c.namespaces().into_iter().filter(|n| n != ns).take(2).collect();
    assert!(
        s.search(&others, v, 20)
            .unwrap()
            .iter()
            .all(|n| &n.namespace != ns)
    );
    s.drop_namespace(ns).unwrap();
    assert!(s.search(std::slice::from_ref(ns), v, 5).unwrap().is_empty());
    eprintln!("pgvector {}", s.version().unwrap());
    s.destroy().unwrap();
}

fn row(m: &Measured) {
    eprintln!(
        "{:<20} {:>8} {:>9} {:>8.3} {:>8.3} {:>7.2} {:>7.2} {:>7.2} {:>7.2}",
        m.backend,
        m.items,
        m.build_ms,
        m.recall_one,
        m.recall_filtered,
        m.one_ms.0,
        m.one_ms.1,
        m.filtered_ms.0,
        m.filtered_ms.1
    );
}

/// 100,000 vectors of 384 dimensions in 1,000 repository namespaces; 1,000 queries; the readable set
/// is 50 namespaces (5%).
#[test]
#[ignore = "bake-off: run in release"]
fn bakeoff() {
    let (n, dims, namespaces, readable) = (100_000, 384, 1_000, 50);
    let c = Corpus::clustered(n, dims, 200, namespaces, 11);
    eprintln!(
        "{:<20} {:>8} {:>9} {:>8} {:>8} {:>7} {:>7} {:>7} {:>7}",
        "BACKEND", "ITEMS", "BUILD MS", "R@10 1NS", "R@10 50", "1NS P50", "1NS P95", "50 P50", "50 P95"
    );
    let mut stores: Vec<Box<dyn VectorStore>> = vec![
        Box::new(Flat::new(Mode::Exact, None, 200)),
        Box::new(Flat::new(Mode::Int8, None, 200)),
        Box::new(Flat::new(Mode::Binary, None, 200)),
        Box::new(Flat::new(Mode::Exact, Some(192), 200)),
        Box::new(Hnsw::new(dims, false)),
        Box::new(Hnsw::new(dims, true)),
        Box::new(SqliteVec::open(None, dims).unwrap()),
    ];
    if let Some(p) = pg(dims, "bakeoff_") {
        stores.push(Box::new(p));
    }
    for s in &stores {
        let m = measure(s.as_ref(), &c, 10, readable).unwrap();
        row(&m);
    }
}

/// One large repository: 100,000 vectors of 384 dimensions in one namespace, searched whole and with a
/// path filter that admits 10% and 1% of the items (applied inside the search, RET-044).
#[test]
#[ignore = "bake-off: run in release"]
fn bakeoff_one_repository() {
    let (n, dims) = (100_000, 384);
    let c = Corpus::clustered(n, dims, 200, 1, 13);
    eprintln!(
        "{:<20} {:>9} {:>8} {:>7} {:>7} {:>8} {:>7} {:>7} {:>8} {:>7} {:>7}",
        "BACKEND", "BUILD MS", "R@10", "P50", "P95", "R@10 10%", "P50", "P95", "R@10 1%", "P50", "P95"
    );
    let mut stores: Vec<(&str, Box<dyn VectorStore>)> = vec![
        ("flat-exact", Box::new(Flat::new(Mode::Exact, None, 200))),
        ("flat-int8", Box::new(Flat::new(Mode::Int8, None, 200))),
        ("flat-binary", Box::new(Flat::new(Mode::Binary, None, 200))),
        ("hnsw-f32", Box::new(Hnsw::new(dims, false))),
        ("hnsw-int8", Box::new(Hnsw::new(dims, true))),
        ("sqlite-vec", Box::new(SqliteVec::open(None, dims).unwrap())),
    ];
    if let Some(p) = pg(dims, "bakeoff_one_") {
        stores.push(("pgvector", Box::new(p)));
    }
    let every = |m: u64| move |id: &str| id.trim_start_matches("item").parse::<u64>().unwrap_or(1) % m == 0;
    for (name, s) in &stores {
        let m = measure(s.as_ref(), &c, 10, 1).unwrap();
        let (r10, t10) = measure_where(s.as_ref(), &c, 10, &every(10)).unwrap();
        let (r1, t1) = measure_where(s.as_ref(), &c, 10, &every(100)).unwrap();
        eprintln!(
            "{:<20} {:>9} {:>8.3} {:>7.2} {:>7.2} {:>8.3} {:>7.2} {:>7.2} {:>8.3} {:>7.2} {:>7.2}",
            name, m.build_ms, m.recall_one, m.one_ms.0, m.one_ms.1, r10, t10.0, t10.1, r1, t1.0, t1.1
        );
    }
}
