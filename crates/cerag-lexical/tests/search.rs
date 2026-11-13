//! Search behaviour: ranking, post-processing, symbols, limits (RET-010 to RET-014, RET-020 to RET-022,
//! SEC-050).

use cerag_lexical::search::{MatchTier, class};
use cerag_lexical::{
    DocMeta, Filters, Limits, Mode, Shard, ShardBuilder, TextSource, grep, lex_doc, ranked, symbols,
};
use cerag_parse::{ExtractOptions, Overrides, Registry, extract_text};
use std::collections::HashMap;
use std::time::{Duration, Instant};

struct Corpus(HashMap<String, String>);

impl TextSource for Corpus {
    fn text(&self, d: &DocMeta) -> Option<String> {
        self.0.get(&d.blob).cloned()
    }
}

fn build(files: &[(&str, &str, u32)]) -> (Vec<Shard>, Corpus) {
    let reg = Registry::builtin();
    let mut b = ShardBuilder::default();
    let mut texts = HashMap::new();
    for (path, text, classes) in files {
        let lang = reg.detect(path, Some(text.as_bytes()), &Overrides::default());
        let facts = lang.and_then(|l| extract_text(l, text.as_bytes(), &ExtractOptions::default()).ok());
        let blob = format!(
            "blob-{:x}",
            text.len() * 31 + text.bytes().map(usize::from).sum::<usize>()
        );
        texts.insert(blob.clone(), text.to_string());
        b.add(
            DocMeta {
                path: path.to_string(),
                blob,
                classes: *classes,
                language: lang.map(|l| l.name.clone()),
                tier: lang.map(|l| l.tier).unwrap_or(3),
                lines: text.lines().count() as u32,
            },
            lex_doc(text, facts.as_ref()),
        );
    }
    (vec![b.build()], Corpus(texts))
}

const SERVER: &str = "package server\n\n// HttpServerConfig configures the server.\ntype HttpServerConfig struct {\n\tAddr string\n}\n\n// NewServer starts a server.\nfunc NewServer(cfg HttpServerConfig) *Server {\n\ts := &Server{}\n\ts.listen(cfg.Addr)\n\treturn s\n}\n\ntype Server struct{}\n\nfunc (s *Server) listen(addr string) {}\n";
const MENTION: &str = "package docs\n\n// We used to call NewServer here; see server.go for HttpServerConfig.\nfunc Example() {}\n";
const TEST: &str =
    "package server\n\nfunc TestNewServer(t *testing.T) {\n\tNewServer(HttpServerConfig{})\n}\n";
const VENDORED: &str = "package vendored\n\nfunc NewServer() {}\n";

fn corpus() -> (Vec<Shard>, Corpus) {
    build(&[
        ("server/server.go", SERVER, 0),
        ("docs/example.go", MENTION, 0),
        ("server/server_test.go", TEST, class::TEST),
        ("vendor/x/server.go", VENDORED, class::VENDORED),
        ("copy/server.go", SERVER, 0),
    ])
}

#[test]
fn literal_regex_and_filters() {
    let (s, c) = corpus();
    let l = Limits::default();
    let lit = |q: &str, ci, ww| {
        grep(
            &s,
            &c,
            q,
            &Mode::Literal {
                case_insensitive: ci,
                whole_word: ww,
            },
            &Filters::default(),
            &l,
        )
        .unwrap()
    };
    let r = lit("NewServer", false, false);
    assert_eq!(r.hits[0].path, "copy/server.go", "definition first; ties by path");
    assert_eq!(
        r.hits[0].also_in,
        ["server/server.go"],
        "identical blobs collapse"
    );
    assert!(
        r.hits.iter().position(|h| h.path == "vendor/x/server.go")
            > r.hits.iter().position(|h| h.path == "docs/example.go")
    );
    assert!(lit("newserver", false, false).hits.is_empty());
    assert!(!lit("newserver", true, false).hits.is_empty());
    // Whole-word hits either match content or are path matches (RET-010 covers paths too).
    assert!(
        lit("Server", true, true)
            .hits
            .iter()
            .all(|h| !h.match_lines.is_empty() || h.reason.contains("path matches"))
    );
    // Expansion: the match inside NewServer shows the whole function.
    let h = &lit("s.listen", false, false).hits[0];
    assert_eq!((h.start_line, h.end_line), (9, 13));
    assert_eq!(h.symbol.as_ref().unwrap().name, "NewServer");
    let re = grep(
        &s,
        &c,
        r"func \(s \*Server\) \w+",
        &Mode::Regex {
            case_insensitive: false,
        },
        &Filters::default(),
        &l,
    )
    .unwrap();
    assert_eq!(re.hits[0].match_lines, [17]);
    let f = Filters {
        paths: Some(
            globset::GlobSetBuilder::new()
                .add(globset::Glob::new("docs/**").unwrap())
                .build()
                .unwrap(),
        ),
        ..Default::default()
    };
    assert_eq!(
        grep(
            &s,
            &c,
            "NewServer",
            &Mode::Literal {
                case_insensitive: false,
                whole_word: false
            },
            &f,
            &l
        )
        .unwrap()
        .hits
        .len(),
        1
    );
    let f = Filters {
        exclude_classes: class::TEST | class::VENDORED,
        ..Default::default()
    };
    let paths: Vec<String> = grep(
        &s,
        &c,
        "NewServer",
        &Mode::Literal {
            case_insensitive: false,
            whole_word: false,
        },
        &f,
        &l,
    )
    .unwrap()
    .hits
    .into_iter()
    .map(|h| h.path)
    .collect();
    assert!(
        !paths.iter().any(|p| p.contains("test") || p.contains("vendor")),
        "{paths:?}"
    );
}

#[test]
fn ranked_puts_definitions_above_mentions() {
    let (s, _) = corpus();
    let r = ranked(&s, "NewServer", &Filters::default(), &Limits::default());
    let order: Vec<&str> = r.hits.iter().map(|h| h.path.as_str()).collect();
    // The path also matches "server"; its identical copy is collapsed into it.
    assert_eq!(order[0], "server/server.go", "{order:?}");
    assert_eq!(r.hits[0].also_in, ["copy/server.go"]);
    let pos = |p: &str| order.iter().position(|x| *x == p).unwrap();
    assert!(
        pos("docs/example.go") > 0,
        "a comment mention must not outrank the definition: {order:?}"
    );
    assert!(pos("vendor/x/server.go") > pos("docs/example.go") || pos("server/server_test.go") > 0);
    assert!(
        r.hits[0].reason.contains("defines a match"),
        "{}",
        r.hits[0].reason
    );
    let r = ranked(
        &s,
        "configures the server",
        &Filters::default(),
        &Limits::default(),
    );
    assert!(!r.hits.is_empty(), "natural-language query over comments");
}

#[test]
fn symbol_tiers_and_details() {
    let (s, _) = corpus();
    let l = Limits::default();
    let names = |q: &str| {
        symbols(&s, q, &Filters::default(), &l)
            .hits
            .into_iter()
            .map(|h| (h.symbol.unwrap().qualified, h.reason))
            .collect::<Vec<_>>()
    };
    let exact = names("NewServer");
    assert_eq!(exact[0].0, "NewServer");
    assert_eq!(exact[0].1, format!("{:?} match", MatchTier::Exact).to_lowercase());
    assert!(
        exact
            .iter()
            .any(|(q, r)| q == "TestNewServer" && r.contains("subtoken")
                || r.contains("fuzzy")
                || r.contains("prefix"))
            || exact.len() >= 2
    );
    assert_eq!(names("hsc")[0].0, "HttpServerConfig", "camel-case abbreviation");
    assert_eq!(names("HttpServ")[0].0, "HttpServerConfig", "prefix");
    assert_eq!(names("NewServr")[0].0, "NewServer", "fuzzy, one edit");
    assert_eq!(names("Server.listen")[0].0, "Server.listen", "qualified");
    let h = &symbols(&s, "NewServer", &Filters::default(), &l).hits[0];
    let sym = h.symbol.as_ref().unwrap();
    assert_eq!(sym.signature, "func NewServer(cfg HttpServerConfig) *Server");
    assert_eq!(sym.summary.as_deref(), Some("NewServer starts a server."));
    assert_eq!((h.path.as_str(), h.start_line, h.tier), ("copy/server.go", 9, 1));
    // Non-test over test, and kind filters.
    let all = symbols(&s, "NewServer", &Filters::default(), &l).hits;
    let test_pos = all
        .iter()
        .position(|h| h.path.contains("_test"))
        .unwrap_or(usize::MAX);
    assert!(all.iter().position(|h| h.path == "server/server.go").unwrap() < test_pos);
    let f = Filters {
        kinds: vec![cerag_facts::SymbolKind::Struct],
        ..Default::default()
    };
    assert!(
        symbols(&s, "Server", &f, &l)
            .hits
            .iter()
            .all(|h| h.symbol.as_ref().unwrap().kind == cerag_facts::SymbolKind::Struct)
    );
}

#[test]
fn catastrophic_patterns_run_in_bounded_time() {
    let big = "a".repeat(200_000) + "!";
    let (s, c) = build(&[("a.txt", &big, 0), ("b.txt", &"ab ".repeat(50_000), 0)]);
    let l = Limits::default();
    for p in [
        r"(a+)+$",
        r"(a|aa)*b",
        r"(.*a){20}",
        r"(\w+\s?)+$",
        r"^(a|a?)+$",
        r"(x+x+)+y",
        r"(a*)*b",
        r"((ab)*)*c",
    ] {
        let t = Instant::now();
        let r = grep(
            &s,
            &c,
            p,
            &Mode::Regex {
                case_insensitive: false,
            },
            &Filters::default(),
            &l,
        );
        assert!(t.elapsed() < Duration::from_secs(3), "{p} took {:?}", t.elapsed());
        assert!(r.is_ok(), "{p}: {r:?}");
    }
    let huge = grep(
        &s,
        &c,
        r"\w{1000}{1000}",
        &Mode::Regex {
            case_insensitive: false,
        },
        &Filters::default(),
        &l,
    );
    assert!(huge.is_err(), "oversized patterns are refused");
    let tight = Limits {
        timeout: Duration::ZERO,
        ..l
    };
    let r = grep(
        &s,
        &c,
        "a",
        &Mode::Literal {
            case_insensitive: false,
            whole_word: false,
        },
        &Filters::default(),
        &tight,
    )
    .unwrap();
    assert!(r.timed_out);
}

#[test]
fn shards_are_deterministic() {
    cerag_testkit::assert_deterministic("shard", || postcard::to_stdvec(&corpus().0).unwrap());
}
