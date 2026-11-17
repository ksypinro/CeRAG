# 0018. Vector store: in-house int8 scan with rescoring, usearch HNSW above 500,000 vectors, pgvector for servers

- **Status:** Accepted for development; re-measured on real embeddings in BP-31
- **Date:** 2026-11-17
- **Decision:** implementation plan BP-30 (dense retrieval, fusion, reranking and query router)
- **Owners:** Retrieval
- **Review date:** BP-31 (a learned embedding model on the pilot repositories), BP-33 (shadow mode)

## Context

Dense retrieval needs a vector index behind one trait (`cerag_vector::VectorStore`). The index must:
- search a set of namespaces, one per repository and space (code, text), so that permission filtering is
  namespace selection before the search (RET-044, the plan's fallback for the main risk);
- apply path, language and class filters inside the search, before the top k;
- never return a vector (SEC-083);
- work embedded for local mode and on the server's Postgres for server mode.

The plan asks for a three-way embedded bake-off (LanceDB, usearch, sqlite-vec) and a two-way server
bake-off (Qdrant, pgvector). Under the development budget only small downloads were approved
(2026-11-17): the `usearch` and `sqlite-vec` crates and the `pgvector/pgvector:pg17` image. LanceDB (a
large Arrow dependency tree) and Qdrant (a separate service) were not downloaded.

## Method

`cerag_vector::bench` and `crates/cerag-server/tests/vector_bakeoff.rs`, release build, Apple M1 not
idle (other builds were running).
- **Corpus:** 100,000 synthetic unit vectors of 384 dimensions in 200 Gaussian clusters, 1,000 held-out
  queries near the corpus, no learned embeddings. Recall is measured against exact search on the same
  vectors, so it measures the index and not the model.
- **Many repositories:** the corpus spread over 1,000 namespaces (100 vectors each). The readable set
  is 50 namespaces (5%), searched together.
- **One repository:** the whole corpus in one namespace, searched whole and with a filter admitting 10%
  and 1% of items, as a path filter would.
- **Metrics:** recall@10 against exact search, p50 and p95 per query in ms, and build time.

## Results

**Many repositories** (1,000 namespaces, recall@10, latency in ms):

| Backend | Build ms | R@10, 1 namespace | R@10, 50 namespaces | p50, 1 ns | p95, 1 ns | p50, 50 ns | p95, 50 ns |
|---|---|---|---|---|---|---|---|
| In-house exact | 195 | 1.000 | 1.000 | 0.03 | 0.03 | 1.32 | 1.43 |
| In-house int8, top 200 rescored | 126 | 1.000 | 1.000 | 0.03 | 0.04 | 1.65 | 1.76 |
| In-house binary, top 200 rescored | 273 | 1.000 | 1.000 | 0.04 | 0.07 | 1.65 | 2.16 |
| In-house exact, 192 of 384 dimensions | 327 | 0.484 | 0.697 | 0.01 | 0.01 | 0.61 | 0.65 |
| usearch HNSW, f32 | 1,454 | 1.000 | 1.000 | 0.02 | 0.03 | 0.98 | 1.33 |
| usearch HNSW, int8 | 1,453 | 0.922 | 0.722 | 0.02 | 0.02 | 0.88 | 1.10 |
| sqlite-vec 0.1.6 (`vec0`, namespace partitions) | 1,759 | 1.000 | 1.000 | 0.54 | 2.45 | 9.18 | 15.32 |
| pgvector 0.8.7 (HNSW, `iterative_scan = relaxed_order`, `ef_search` 64), loaded row by row | 392,618 | 1.000 | 0.970 | 1.30 | 3.98 | 5.02 | 12.06 |

**One repository** (100,000 vectors in one namespace):

| Backend | Build ms | R@10 | p50 | p95 | R@10, 10% filter | p50 | p95 | R@10, 1% filter | p50 | p95 |
|---|---|---|---|---|---|---|---|---|---|---|
| In-house exact | 200 | 1.000 | 24.25 | 26.36 | 1.000 | 6.32 | 7.39 | 1.000 | 2.88 | 3.16 |
| In-house int8, top 200 rescored | 342 | 1.000 | 1.57 | 2.64 | 1.000 | 3.56 | 4.14 | 1.000 | 2.71 | 2.91 |
| In-house binary, top 200 rescored | 346 | 0.904 | 0.99 | 1.68 | 0.999 | 3.07 | 3.40 | 0.938 | 2.68 | 2.89 |
| usearch HNSW, f32 (filtered walk) | 30,018 | 0.989 | 0.41 | 1.06 | 1.000 | 1.36 | 2.25 | 0.969 | 15.91 | 20.13 |
| usearch HNSW, int8 (filtered walk) | 17,569 | 0.861 | 0.26 | 0.57 | 0.920 | 1.08 | 1.57 | 0.906 | 10.97 | 14.80 |
| sqlite-vec (filter by over-fetching) | 2,359 | 1.000 | 38.22 | 41.50 | 1.000 | 89.72 | 175.94 | 1.000 | 295.33 | 310.48 |
| pgvector (filter by over-fetching), loaded row by row | 344,198 | 0.945 | 10.89 | 20.03 | 0.983 | 5.79 | 14.94 | 0.874 | 71.85 | 104.70 |

The in-house build times are after a fix found by this bake-off: adding an id was a linear scan for an
earlier copy, 11.7 s for 100,000 vectors in one namespace; an id map makes it 0.2 s.

## Findings

1. **Namespaces carry the permission filter.** With 1,000 repository namespaces, every backend searched
   the 50 readable ones in at most 15 ms at p95, and the in-house store and usearch in under 2.2 ms.
   Selecting namespaces before the search is the plan's fallback for its main risk; it is fast enough
   to be the design, not the fallback.
2. **A scan beats a graph at repository scale.** One repository's 100,000 vectors scan in 2.6 ms at
   p95 as int8 codes with the top 200 rescored at full precision, with the same recall as exact search.
   HNSW is faster unfiltered (1.1 ms) but costs 30 s to build, so it would cost the first query 30 s when
   built on load, and its recall is 0.989.
3. **Selective filters favour the scan.** A path filter admitting 1% of items makes HNSW's filtered
   walk slower (20 ms) and less complete (0.969) than the scan (2.9 ms, 1.000), which simply skips what
   is not allowed. Stores that filter by over-fetching, as sqlite-vec and pgvector do here through the
   trait's default, are worst: 310 ms and 105 ms, and pgvector's recall falls to 0.874. pgvector can
   filter inside the index walk when the filter is SQL (`iterative_scan`), which needs path and
   language columns in the table: work for the server path.
4. **int8 HNSW loses recall** (0.861 in one namespace, 0.722 across 50) because usearch does not rescore;
   the in-house int8 scan rescores and loses nothing on these vectors. Binary codes lose 10% unfiltered
   with 200 candidates rescored.
5. **Halving the dimensions loses half the recall** (0.484) on these vectors. They are not trained for
   truncation, as Matryoshka models are; RET-037's reduced dimensions are for such models only, and are
   re-measured with them.
6. **sqlite-vec** is exact and simple, but 15 times slower than the in-house scan and slower still with
   filters. Its value would be persistence in one file; vectors already persist in the segment store.
7. **pgvector** works with the server's Postgres, passes the store contract, and holds recall 0.97 across
   50 namespaces. Row-by-row insertion into a live HNSW index took 6 minutes for 100,000 vectors.

## Decision

- **Local and embedded:** the in-house store (`cerag_vector::flat`), scanning int8 codes and rescoring
  the top 200 candidates at full precision, is the default for up to 500,000 vectors in a generation.
  `cerag_tools::dense::Backend::Exact` keeps a full-precision scan available.
- **Above 500,000 vectors:** usearch HNSW (`cerag_vector::hnsw`), with filters applied inside its walk.
- **Servers:** pgvector in the existing Postgres, one table per dimension size, namespace per repository
  and space, HNSW with iterative scans. Qdrant is not adopted without a measurement.
- **Not adopted:** sqlite-vec, which is kept in `cerag-vector` as a measured alternative only; LanceDB,
  which was not measured.
- **Unsafe code.** The workspace forbids `unsafe`. `cerag-vector` denies it instead and allows one block:
  registering sqlite-vec's entry point with SQLite (`sqlite3_auto_extension`). The function pointer is
  the extension's own initialiser with the signature SQLite expects, it is registered once, and nothing
  else in the crate is unsafe. If sqlite-vec is removed, the crate goes back to `forbid`.

## Consequences

- Easier: dense retrieval needs no service and no index build step locally; vectors live in the segment
  store with their generation, so they share its permissions, encryption and retention (SEC-068), and
  the dense index is rebuilt from them on first use.
- Harder: an HNSW graph above 500,000 vectors is built on first load. Persisting it beside the
  generation (usearch can save and memory-map an index) is needed before such generations are common.
- To do:
  - re-run this bake-off on learned embeddings of the pilot repositories (BP-31), where clusters,
    int8 error and truncation behave differently from these synthetic vectors;
  - for servers, store path, language and class with each vector so that filters run inside pgvector's
    walk, and bulk-load with `COPY` before building the index;
  - measure LanceDB and Qdrant if the downloads are approved, against these numbers.
