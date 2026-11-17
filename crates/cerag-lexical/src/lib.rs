//! N-gram index, BM25F, symbol automata and lexical ranking (BP-09).
//!
//! - [`tokenize`]: code-aware tokens, subtokens, abbreviations and a light stemmer (RET-012).
//! - [`trigram`]: trigrams of folded bytes and the regex-to-trigram planner (RET-010).
//! - [`index`]: per-file lexical documents and per-generation shards (RET-011, RET-020).
//! - [`search`]: literal, regex, ranked and symbol search with ranking and post-processing
//!   (RET-013, RET-014, RET-021, RET-022, SEC-050).
//!
//! See `docs/search.md`.

pub mod index;
pub mod search;
pub mod tokenize;
pub mod trigram;

pub use index::{
    DocMeta, LEX_VERSION, LexDoc, Shard, ShardBuilder, SymbolEntry, lex_doc, lex_doc_with_header,
};
pub use search::{
    Filters, Hit, Limits, Mode, SearchError, SearchResult, SymbolQuery, TextSource, grep, ranked, symbols,
    symbols_with,
};
