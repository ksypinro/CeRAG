//! The fleet (BP-26): federation across repositories within the caller's permissions, the package
//! catalogue and version skew, time-bounded fan-out with partial results and failover, the cold tier's
//! first query, a monorepo split across nodes, and load at twice the expected peak over a synthetic
//! fleet of 1,000 repositories.
//!
//! The load tests at full size are `#[ignore]`d; run them in release:
//! `cargo test --release -p cerag-server --test fleet -- --ignored --nocapture`.

mod support;

use cerag_authz::{AuthzStore, Identity, Kind, MemoryStore as Acl, RepoAccess, Resolver, Visibility};
use cerag_cas::{MemoryStore, SegmentKey, SegmentStore};
use cerag_catalog::packages::{self, Source};
use cerag_catalog::{
    Catalog, CatalogStore, GenerationKind, GenerationRecord, LayerState, NewGeneration, Stats,
};
use cerag_server::fleet::cold::{ColdOptions, ColdTier, Latency};
use cerag_server::fleet::fanout::{Federation, FleetError, FleetQuery, FleetScope};
use cerag_server::fleet::hotset::HotSet;
use cerag_server::fleet::node::{
    NodeError, NodeRequest, NodeResponse, NodeTenant, QueryMode, QueryNode, SearchRequest, ShardService,
    UsageKind,
};
use cerag_server::fleet::quota::{QuotaConfig, Quotas};
use cerag_server::fleet::shard::{ShardMap, units};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{git, write};

const TENANT: &str = "acme";

// --- building fleets ---------------------------------------------------------------------------

/// Words synthetic files are made of; each repository uses a slice of them.
const WORDS: &[&str] = &[
    "order",
    "invoice",
    "payment",
    "refund",
    "customer",
    "account",
    "ledger",
    "balance",
    "tax",
    "price",
    "discount",
    "coupon",
    "cart",
    "checkout",
    "shipment",
    "parcel",
    "carrier",
    "route",
    "warehouse",
    "stock",
    "inventory",
    "supplier",
    "contract",
    "tenant",
    "session",
    "token",
    "cache",
    "queue",
    "worker",
    "scheduler",
    "report",
    "metric",
    "alert",
    "audit",
    "policy",
    "role",
    "grant",
    "secret",
    "vault",
    "backup",
];

/// A generation with only a lexical layer, built directly from synthetic files: `files` Python
/// functions spread over 97 directories. Fast enough for fleets of thousands.
fn synthetic(store: &MemoryStore, catalog: &dyn CatalogStore, repo: &str, files: usize) -> GenerationRecord {
    let seed = blake3::hash(repo.as_bytes());
    let pick = |i: usize| WORDS[(seed.as_bytes()[i % 32] as usize + i) % WORDS.len()];
    let mut docs = Vec::with_capacity(files);
    for i in 0..files {
        let (a, b) = (pick(i), pick(i * 7 + 3));
        let name = format!("{a}_{b}_{i}");
        let text = format!(
            "def {name}({a}):\n    \"\"\"Computes the {b} for an {a}.\"\"\"\n    return compute_total({a}) + {i}\n"
        );
        let mut doc = cerag_lexical::lex_doc(&text, None);
        doc.symbols.push(cerag_lexical::SymbolEntry {
            name: name.clone(),
            qualified: format!("m{}.{name}", i % 97),
            kind: cerag_facts::SymbolKind::Function,
            visibility: None,
            line: 1,
            start: 0,
            end: text.len() as u32,
            end_line: 3,
            signature: format!("def {name}({a})"),
            summary: None,
        });
        let meta = cerag_lexical::DocMeta {
            path: format!("src/m{:02}/f{i:07}.py", i % 97),
            blob: blake3::hash(text.as_bytes()).to_hex()[..40].to_string(),
            classes: 0,
            language: Some("python".into()),
            tier: 1,
            lines: 3,
        };
        docs.push((meta, doc));
    }
    docs.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    let mut keys = Vec::new();
    let mut it = docs.into_iter().peekable();
    while it.peek().is_some() {
        let mut b = cerag_lexical::ShardBuilder::default();
        for (m, d) in it.by_ref().take(cerag_lexical::index::SHARD_DOCS) {
            b.add(m, d);
        }
        let shard = b.build();
        let key = SegmentKey::of_content(
            cerag_catalog::ingest::SHARD_DOMAIN,
            &cerag_cas::payload(&shard).unwrap(),
        );
        store.put(&key, &shard).unwrap();
        keys.push(key.to_hex());
    }
    let rec = GenerationRecord::new(NewGeneration {
        repo: repo.into(),
        commit: seed.to_hex()[..40].to_string(),
        parent: None,
        kind: GenerationKind::Base,
        root_manifest: SegmentKey::of_content("synthetic root", repo.as_bytes()),
        layers: BTreeMap::from([("lexical".to_string(), LayerState::Ready)]),
        extractor_set: "synthetic".into(),
        config_hash: "c".into(),
        model_versions: BTreeMap::new(),
        stats: Stats {
            files: files as u64,
            ..Default::default()
        },
        created_at_unix: 1_800_000_000,
    })
    .with_indexes(BTreeMap::from([("lexical".to_string(), keys)]));
    catalog.publish(&rec, "HEAD", None).unwrap();
    rec
}

struct Fleet {
    _dir: tempfile::TempDir,
    nodes: Vec<Arc<QueryNode>>,
    federation: Federation,
}

/// `n` in-process nodes over one tenant's objects, each with its own cold tier.
fn fleet(
    catalog: Arc<dyn CatalogStore>,
    origin: Arc<dyn SegmentStore>,
    n: usize,
    replicas: usize,
    resolver: Option<Arc<Resolver>>,
) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let mut nodes = Vec::new();
    let mut services: HashMap<String, Arc<dyn ShardService>> = HashMap::new();
    for i in 0..n {
        let name = format!("q-{i}");
        let node = Arc::new(QueryNode::new(&name));
        let mut opts = ColdOptions::new(dir.path().join(&name));
        opts.memory_bytes = 4 << 30;
        node.add_tenant(
            TENANT,
            NodeTenant {
                catalog: catalog.clone(),
                cold: Arc::new(ColdTier::new(TENANT, origin.clone(), None, opts)),
                resolver: resolver.clone(),
                hot: Arc::new(HotSet::default()),
            },
        );
        services.insert(name, node.clone());
        nodes.push(node);
    }
    let map = ShardMap::new(services.keys().cloned().collect(), replicas);
    let mut federation = Federation::new(TENANT, catalog, map, services);
    federation.resolver = resolver;
    Fleet {
        _dir: dir,
        nodes,
        federation,
    }
}

#[test]
fn redteam_second_tenant_queries_complete_during_quota_pressure() {
    let store = Arc::new(MemoryStore::default());
    let first_catalog = Arc::new(Catalog::in_memory().unwrap());
    let second_catalog = Arc::new(Catalog::in_memory().unwrap());
    let first_repo = "github.com/acme/first";
    let second_repo = "github.com/other/second";
    synthetic(&store, first_catalog.as_ref(), first_repo, 16);
    synthetic(&store, second_catalog.as_ref(), second_repo, 16);
    let mut first = fleet(first_catalog, store.clone(), 1, 1, None);
    let quotas = Arc::new(Quotas::new(QuotaConfig {
        tenant_queries_per_min: 16,
        ..Default::default()
    }));
    first.federation.quotas = Some(quotas.clone());

    let options = ColdOptions::new(first._dir.path().join("other"));
    let node = first.nodes[0].clone();
    node.add_tenant(
        "other",
        NodeTenant {
            catalog: second_catalog.clone(),
            cold: Arc::new(ColdTier::new("other", store, None, options)),
            resolver: None,
            hot: Arc::new(HotSet::default()),
        },
    );
    let services: HashMap<String, Arc<dyn ShardService>> =
        HashMap::from([("q-0".into(), node as Arc<dyn ShardService>)]);
    let mut second = Federation::new(
        "other",
        second_catalog,
        ShardMap::new(vec!["q-0".into()], 1),
        services,
    );
    second.quotas = Some(quotas.clone());
    let query = |repo: &str| FleetQuery {
        caller: None,
        scope: FleetScope::Repos(vec![repo.into()]),
        query: "compute_total".into(),
        mode: QueryMode::Ranked,
        k: 1,
        deadline: Some(Duration::from_secs(1)),
    };

    for _ in 0..16 {
        quotas.query(TENANT, "").unwrap();
    }
    let rounds = 16_usize;
    let gate = std::sync::Barrier::new(2);
    let (refused, mut results) = std::thread::scope(|scope| {
        let load = scope.spawn(|| {
            let request = query(first_repo);
            (0..rounds)
                .filter(|_| {
                    gate.wait();
                    matches!(first.federation.search(&request), Err(FleetError::Quota(_)))
                })
                .count()
        });
        let request = query(second_repo);
        let results = (0..rounds)
            .map(|_| {
                gate.wait();
                let started = Instant::now();
                let answer = second.search(&request);
                (started.elapsed(), answer)
            })
            .collect::<Vec<_>>();
        (load.join().unwrap(), results)
    });
    assert!(refused > 0, "the first tenant never reached a limit");
    results.sort_by_key(|(latency, _)| *latency);
    let p95 = results[(rounds * 95).div_ceil(100) - 1].0;
    for (_, answer) in results {
        let answer = answer.unwrap();
        assert!(!answer.partial);
        assert_eq!(answer.hits[0].repo, second_repo);
    }
    eprintln!("first tenant refusals: {refused}/{rounds}; second tenant p95: {p95:?}");
    assert!(p95 <= Duration::from_secs(1), "T1 tool objective: {p95:?}");
}

fn measure_queries_beside_limit_check(label: &str, check_limit: impl Fn() -> bool + Sync) {
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let store = Arc::new(MemoryStore::default());
    let repo = "github.com/available/query-fixture";
    synthetic(&store, catalog.as_ref(), repo, 16);
    let second = fleet(catalog, store, 1, 1, None);
    let query = FleetQuery {
        caller: None,
        scope: FleetScope::Repos(vec![repo.into()]),
        query: "compute_total".into(),
        mode: QueryMode::Ranked,
        k: 1,
        deadline: Some(Duration::from_secs(1)),
    };
    let rounds = 16_usize;
    let start = std::sync::Barrier::new(2);
    let (limits, mut samples) = std::thread::scope(|scope| {
        let load = scope.spawn(|| {
            (0..rounds)
                .filter(|_| {
                    start.wait();
                    check_limit()
                })
                .count()
        });
        let samples = (0..rounds)
            .map(|_| {
                start.wait();
                let before = Instant::now();
                let answer = second.federation.search(&query);
                (before.elapsed(), answer)
            })
            .collect::<Vec<_>>();
        (load.join().unwrap(), samples)
    });
    assert_eq!(limits, rounds, "{label}: limits triggered");
    samples.sort_by_key(|(duration, _)| *duration);
    let p95 = samples[(rounds * 95).div_ceil(100) - 1].0;
    for (_, answer) in samples {
        let answer = answer.unwrap();
        assert!(!answer.partial);
        assert_eq!(answer.hits[0].repo, repo);
    }
    eprintln!("{label}: {limits}/{rounds} limits triggered, concurrent query p95 {p95:?}");
    assert!(p95 <= Duration::from_secs(1), "{label}: {p95:?}");
}

#[test]
fn redteam_query_latency_beside_regex_budget_refusals() {
    use cerag_lexical::search::{Filters, Limits, Mode, TextSource, grep};
    struct Empty;
    impl TextSource for Empty {
        fn text(&self, _: &cerag_lexical::DocMeta) -> Option<String> {
            None
        }
    }
    let budget = Limits {
        regex_size: 32,
        ..Default::default()
    };
    let pattern = "word".repeat(64);
    measure_queries_beside_limit_check("regex compilation", || {
        grep(
            &[],
            &Empty,
            &pattern,
            &Mode::Regex {
                case_insensitive: false,
            },
            &Filters::default(),
            &budget,
        )
        .is_err()
    });
}

#[test]
fn redteam_query_latency_beside_blob_read_limit() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-qb", "main"]);
    write(dir.path(), "data.txt", &"fixture line\n".repeat(16_384));
    git(dir.path(), &["add", "data.txt"]);
    git(dir.path(), &["commit", "-qm", "bounded fixture"]);
    let repo = cerag_git::Repo::open(dir.path()).unwrap();
    let entries = repo.ls_tree("HEAD").unwrap();
    let oid = &entries[0].oid;
    assert_eq!(repo.read_blob(oid, 1 << 20).unwrap().len(), 212_992);
    measure_queries_beside_limit_check("blob read cap", || repo.read_blob(oid, 4096).is_err());
}

#[test]
fn redteam_query_latency_beside_parser_depth_limit() {
    use cerag_parse::{ExtractOptions, Registry, extract_text};
    let registry = Registry::builtin();
    let lang = registry.get("python").unwrap();
    let src = format!("value = {}1{}\n", "[".repeat(48), "]".repeat(48));
    let opts = ExtractOptions {
        max_depth: 16,
        ..Default::default()
    };
    measure_queries_beside_limit_check("parser depth cap", || {
        extract_text(lang, src.as_bytes(), &opts).is_ok_and(|facts| facts.parse_status.depth_truncated)
    });
}

#[test]
fn redteam_query_latency_beside_cas_declared_size_refusal() {
    // This uses ordinary text with a too-small declared envelope length.
    let mut object = cerag_cas::seal(b"regular fixture text").unwrap();
    assert_eq!(cerag_cas::open(&object).unwrap(), b"regular fixture text");
    object[39..47].copy_from_slice(&4_u64.to_le_bytes());
    measure_queries_beside_limit_check("CAS declared size", || {
        matches!(cerag_cas::open(&object), Err(cerag_cas::CasError::Corrupt(_)))
    });
}

fn user(login: &str) -> Identity {
    Identity {
        issuer: "https://idp.test".into(),
        subject: login.into(),
        client_id: None,
        kind: Kind::User,
        logins: [("github.com".to_string(), login.to_string())].into(),
        service_repos: vec![],
        scopes: vec![],
    }
}

fn private(acl: &Acl, repo: &str, readers: &[&str]) {
    let (owner, _) = repo.trim_start_matches("github.com/").split_once('/').unwrap();
    acl.put_access(&RepoAccess {
        repo: repo.into(),
        host: "github.com".into(),
        owner: owner.into(),
        visibility: Visibility::Private,
        readers: readers.iter().map(|r| r.to_string()).collect(),
        synced_at: 0,
    })
    .unwrap();
}

// --- federation over real repositories -------------------------------------------------------

/// A Rust repository; returns its path.
fn crate_repo(root: &Path, name: &str, cargo: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = root.join(name.replace('/', "_"));
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    write(&dir, "Cargo.toml", cargo);
    for (p, body) in files {
        write(&dir, p, body);
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    dir
}

fn consumer(root: &Path, name: &str, version: &str) -> std::path::PathBuf {
    let short = name.rsplit('/').next().unwrap();
    crate_repo(
        root,
        name,
        &format!(
            "[package]\nname = \"{short}\"\nversion = \"0.1.0\"\n\n[dependencies]\nacme-core = \"={version}\"\n"
        ),
        &[(
            "src/lib.rs",
            "use acme_core::pricing::compute_total;\n\npub fn quote(items: &[u64]) -> u64 {\n    compute_total(items)\n}\n",
        )],
    )
}

fn ingest(
    store: &MemoryStore,
    catalog: &dyn CatalogStore,
    dir: &Path,
    name: &str,
    rev: &str,
) -> GenerationRecord {
    let repo = cerag_git::Repo::open(dir).unwrap();
    let r = cerag_catalog::ingest_into(&repo, store, catalog, &support::opts(name, rev)).unwrap();
    r.generation
}

struct Federated {
    _dir: tempfile::TempDir,
    fleet: Fleet,
    catalog: Arc<Catalog>,
    core_v12: GenerationRecord,
}

fn federated() -> Federated {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::default());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    // The producer: acme-core 1.2.0, then 1.4.0; both tagged and indexed.
    let core_dir = crate_repo(
        dir.path(),
        "github.com/acme/core",
        "[package]\nname = \"acme-core\"\nversion = \"1.2.0\"\n",
        &[
            ("src/lib.rs", "pub mod pricing;\n"),
            (
                "src/pricing.rs",
                "/// Sums the items.\npub fn compute_total(items: &[u64]) -> u64 {\n    items.iter().sum()\n}\n",
            ),
        ],
    );
    git(&core_dir, &["tag", "v1.2.0"]);
    let core_v12 = ingest(
        &store,
        catalog.as_ref(),
        &core_dir,
        "github.com/acme/core",
        "HEAD",
    );
    write(
        &core_dir,
        "Cargo.toml",
        "[package]\nname = \"acme-core\"\nversion = \"1.4.0\"\n",
    );
    write(
        &core_dir,
        "src/pricing.rs",
        "/// Sums the items.\npub fn compute_total(items: &[u64]) -> u64 {\n    items.iter().sum()\n}\n\n/// New in 1.4.\npub fn compute_tax(total: u64) -> u64 {\n    total / 5\n}\n",
    );
    git(&core_dir, &["commit", "-qam", "1.4"]);
    git(&core_dir, &["tag", "v1.4.0"]);
    let core_head = ingest(
        &store,
        catalog.as_ref(),
        &core_dir,
        "github.com/acme/core",
        "HEAD",
    );
    let refs = cerag_git::Repo::open(&core_dir).unwrap().refs().unwrap();
    packages::sync(store.as_ref(), catalog.as_ref(), &core_head, &refs, &[]).unwrap();
    // Consumers.
    for (name, v) in [
        ("github.com/acme/shop", "1.2.0"),
        ("github.com/acme/billing", "1.4.0"),
        ("github.com/acme/legacy", "1.3.0"),
        ("github.com/acme/vault", "1.4.0"),
    ] {
        let d = consumer(dir.path(), name, v);
        let g = ingest(&store, catalog.as_ref(), &d, name, "HEAD");
        packages::sync(store.as_ref(), catalog.as_ref(), &g, &[], &[]).unwrap();
    }
    let docs = crate_repo(
        dir.path(),
        "github.com/acme/docs",
        "[package]\nname = \"docs\"\nversion = \"0.1.0\"\n",
        &[("src/lib.rs", "pub fn compute_total_docs() {}\n")],
    );
    ingest(&store, catalog.as_ref(), &docs, "github.com/acme/docs", "HEAD");
    // alice reads everything but the vault; boss reads everything.
    let acl = Arc::new(Acl::default());
    for r in [
        "github.com/acme/core",
        "github.com/acme/shop",
        "github.com/acme/billing",
        "github.com/acme/legacy",
        "github.com/acme/docs",
    ] {
        private(&acl, r, &["alice", "boss"]);
    }
    private(&acl, "github.com/acme/vault", &["boss"]);
    let resolver = Arc::new(Resolver::new(acl, Duration::from_secs(60)));
    let fleet = fleet(catalog.clone(), store, 3, 2, Some(resolver));
    Federated {
        _dir: dir,
        fleet,
        catalog,
        core_v12,
    }
}

#[test]
fn the_package_catalogue_records_manifests_and_tags() {
    let f = federated();
    let mut got: Vec<(String, String, Source)> = f
        .catalog
        .packages("cargo", "acme_core")
        .unwrap()
        .into_iter()
        .map(|p| (p.repo, p.version, p.source))
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("github.com/acme/core".into(), "1.2.0".into(), Source::Tag),
            ("github.com/acme/core".into(), "1.4.0".into(), Source::Manifest),
            ("github.com/acme/core".into(), "1.4.0".into(), Source::Tag),
        ]
    );
    // The 1.2.0 tag's commit is indexed: resolution finds its generation.
    let r = packages::resolve(f.catalog.as_ref(), "cargo", "acme-core", Some("1.2.0"), &|_| true)
        .unwrap()
        .unwrap();
    assert_eq!(r.generation, f.core_v12.id);
    assert!(r.skew.is_none());
}

#[test]
fn reverse_lookup_covers_permitted_repositories_only() {
    let f = federated();
    let fed = &f.fleet.federation;
    let alice = user("alice");
    let u = fed
        .usages(Some(&alice), &FleetScope::Readable, "cargo", "acme-core", None)
        .unwrap();
    assert!(!u.partial, "{:?}", u.timed_out);
    assert_eq!(
        u.repos,
        [
            "github.com/acme/billing",
            "github.com/acme/legacy",
            "github.com/acme/shop"
        ],
        "the vault is not readable by alice, and the producer is not its own consumer"
    );
    let p = u.producer.as_ref().unwrap();
    assert_eq!(
        (p.package.repo.as_str(), p.package.version.as_str()),
        ("github.com/acme/core", "1.4.0")
    );
    // Each use names its repository, commit, file and line.
    let imports: Vec<_> = u.usages.iter().filter(|x| x.kind == UsageKind::Import).collect();
    assert_eq!(imports.len(), 3, "{:?}", u.usages);
    assert!(
        imports
            .iter()
            .all(|i| i.path == "src/lib.rs" && i.line == 1 && i.commit.len() == 40)
    );
    // Consumers behind the producer's newest version are reported (INC-042).
    assert_eq!(
        u.skewed,
        [
            ("github.com/acme/legacy".to_string(), "=1.3.0".to_string()),
            ("github.com/acme/shop".to_string(), "=1.2.0".to_string())
        ]
    );
    // Someone who may read the vault sees it.
    let boss = fed
        .usages(
            Some(&user("boss")),
            &FleetScope::Readable,
            "cargo",
            "acme-core",
            None,
        )
        .unwrap();
    assert!(boss.repos.contains(&"github.com/acme/vault".to_string()));
    // Naming the vault explicitly changes nothing for alice (INC-045).
    let named = fed
        .usages(
            Some(&alice),
            &FleetScope::Repos(vec![
                "github.com/acme/vault".into(),
                "github.com/acme/shop".into(),
            ]),
            "cargo",
            "acme-core",
            None,
        )
        .unwrap();
    assert_eq!(named.repos, ["github.com/acme/shop"]);
    // A symbol narrows to files that mention it.
    let none = fed
        .usages(
            Some(&alice),
            &FleetScope::Readable,
            "cargo",
            "acme-core",
            Some("compute_tax"),
        )
        .unwrap();
    assert!(none.usages.iter().all(|x| x.kind == UsageKind::Dependency));
    let some = fed
        .usages(
            Some(&alice),
            &FleetScope::Readable,
            "cargo",
            "acme-core",
            Some("compute_total"),
        )
        .unwrap();
    assert_eq!(
        some.usages.iter().filter(|x| x.kind == UsageKind::Import).count(),
        3
    );
    // Without a caller, nothing (fail closed).
    let anon = fed
        .usages(None, &FleetScope::Readable, "cargo", "acme-core", None)
        .unwrap();
    assert!(anon.usages.is_empty() && anon.producer.is_none());
}

#[test]
fn each_node_checks_access_itself() {
    let f = federated();
    let vault = f
        .catalog
        .resolve("github.com/acme/vault", "HEAD")
        .unwrap()
        .unwrap();
    let g = f.catalog.generation(&vault.generation).unwrap().unwrap();
    let unit = units(&g).remove(0);
    let req = |who: &str, unit| {
        NodeRequest::Search(SearchRequest {
            tenant: TENANT.into(),
            caller: Some(user(who)),
            units: vec![unit],
            query: "compute_total".into(),
            mode: QueryMode::Ranked,
            k: 10,
            under: None,
        })
    };
    let node = &f.fleet.nodes[0];
    // A forged plan (asking a node for a shard the caller may not read) is refused as not found.
    assert_eq!(
        node.call(&req("alice", unit.clone()), Duration::from_secs(5))
            .unwrap_err(),
        NodeError::NotFound
    );
    assert_eq!(node.stats.denied.load(Ordering::Relaxed), 1);
    assert!(matches!(
        node.call(&req("boss", unit.clone()), Duration::from_secs(5))
            .unwrap(),
        NodeResponse::Hits { .. }
    ));
    // A unit that does not belong to the repository it names is refused too.
    let mut lie = unit;
    lie.repo = "github.com/acme/shop".into();
    assert_eq!(
        node.call(&req("alice", lie), Duration::from_secs(5)).unwrap_err(),
        NodeError::NotFound
    );
}

#[test]
fn cross_repository_references_resolve_at_the_consumers_version() {
    let f = federated();
    let fed = &f.fleet.federation;
    let alice = user("alice");
    // shop depends on =1.2.0, which is indexed: no skew, the 1.2.0 generation.
    let r = fed
        .resolve_reference(
            Some(&alice),
            "github.com/acme/shop",
            "cargo",
            "acme-core",
            "compute_total",
        )
        .unwrap()
        .unwrap();
    assert_eq!(r.package.version, "1.2.0");
    assert_eq!(r.generation, f.core_v12.id);
    assert!(r.skew.is_none());
    let d = &r.definitions[0];
    assert_eq!(
        (d.repo.as_str(), d.path.as_str(), d.commit.as_str()),
        (
            "github.com/acme/core",
            "src/pricing.rs",
            f.core_v12.commit.as_str()
        )
    );
    assert_eq!(
        r.symbol, "cargo acme_core 1.2.0 src/pricing.rs/compute_total",
        "{r:?}"
    );
    // legacy depends on =1.3.0, never indexed: the nearest (1.2.0), flagged.
    let r = fed
        .resolve_reference(
            Some(&alice),
            "github.com/acme/legacy",
            "cargo",
            "acme-core",
            "compute_total",
        )
        .unwrap()
        .unwrap();
    assert_eq!(r.package.version, "1.2.0");
    let skew = r.skew.unwrap();
    assert_eq!((skew.wanted.as_str(), skew.used.as_str()), ("=1.3.0", "1.2.0"));
    // compute_tax exists only from 1.4.0: billing finds it, shop does not.
    let billing = fed
        .resolve_reference(
            Some(&alice),
            "github.com/acme/billing",
            "cargo",
            "acme-core",
            "compute_tax",
        )
        .unwrap()
        .unwrap();
    assert_eq!(billing.package.version, "1.4.0");
    assert_eq!(billing.definitions[0].path, "src/pricing.rs");
    let shop = fed
        .resolve_reference(
            Some(&alice),
            "github.com/acme/shop",
            "cargo",
            "acme-core",
            "compute_tax",
        )
        .unwrap()
        .unwrap();
    assert!(
        shop.definitions
            .iter()
            .all(|d| d.symbol.as_deref() != Some("compute_tax"))
    );
    // From an unreadable consumer: nothing.
    assert!(
        fed.resolve_reference(
            Some(&alice),
            "github.com/acme/vault",
            "cargo",
            "acme-core",
            "compute_total"
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn federated_search_names_repository_and_commit_and_stays_in_scope() {
    let f = federated();
    let fed = &f.fleet.federation;
    let q = |who: &str, scope| FleetQuery {
        caller: Some(user(who)),
        scope,
        query: "compute_total".into(),
        mode: QueryMode::Ranked,
        k: 20,
        deadline: None,
    };
    let r = fed.search(&q("alice", FleetScope::Readable)).unwrap();
    assert!(!r.partial);
    let repos: BTreeSet<&str> = r.hits.iter().map(|h| h.repo.as_str()).collect();
    assert!(repos.contains("github.com/acme/core") && repos.contains("github.com/acme/shop"));
    assert!(!repos.contains("github.com/acme/vault"));
    assert!(r.hits.iter().all(|h| h.commit.len() == 40));
    assert!(
        r.hits.windows(2).all(|w| w[0].score >= w[1].score),
        "a global top k"
    );
    let r = fed.search(&q("boss", FleetScope::Readable)).unwrap();
    assert!(r.hits.iter().any(|h| h.repo == "github.com/acme/vault"));
    // Declared scope is honoured: no silent widening (CON-013).
    let r = fed
        .search(&q("boss", FleetScope::Repos(vec!["github.com/acme/docs".into()])))
        .unwrap();
    assert!(r.hits.iter().all(|h| h.repo == "github.com/acme/docs"));
    assert_eq!(r.repos, 1);
}

// --- fan-out: deadlines, partial results, failover --------------------------------------------

struct Slow(Arc<QueryNode>, Duration);
impl ShardService for Slow {
    fn call(&self, req: &NodeRequest, timeout: Duration) -> Result<NodeResponse, NodeError> {
        std::thread::sleep(self.1);
        self.0.call(req, timeout)
    }
}

struct Down;
impl ShardService for Down {
    fn call(&self, _: &NodeRequest, _: Duration) -> Result<NodeResponse, NodeError> {
        Err(NodeError::Failed("connection refused".into()))
    }
}

#[test]
fn fan_out_is_time_bounded_flags_partial_results_and_fails_over() {
    let store = Arc::new(MemoryStore::default());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let repos: Vec<String> = (0..40).map(|i| format!("github.com/acme/r{i:02}")).collect();
    for r in &repos {
        synthetic(&store, catalog.as_ref(), r, 20);
    }
    let mut f = fleet(catalog.clone(), store.clone(), 4, 1, None);
    let q = FleetQuery {
        caller: None,
        scope: FleetScope::Readable,
        query: "invoice payment".into(),
        mode: QueryMode::Ranked,
        k: 10,
        deadline: Some(Duration::from_millis(300)),
    };
    let full = f.federation.search(&q).unwrap();
    assert!(!full.partial && full.shards == 40 && full.hits.len() == 10);
    // One node is slow: its shards are reported, the rest answer within the deadline.
    let slow = f.nodes[1].clone();
    f.federation
        .nodes
        .insert("q-1".into(), Arc::new(Slow(slow, Duration::from_secs(3))));
    let started = Instant::now();
    let r = f.federation.search(&q).unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_millis(1_000), "{took:?}");
    assert!(r.partial);
    let owned_by_slow = repos
        .iter()
        .filter(|r| f.federation.map.owners_of(r)[0] == "q-1")
        .count();
    assert!(owned_by_slow > 0);
    assert_eq!(r.timed_out.len(), owned_by_slow, "{:?}", r.timed_out);
    assert!(r.timed_out.iter().all(|l| l.ends_with("#0/1")));
    assert_eq!(r.hits.len(), 10);
    assert!(
        r.hits
            .iter()
            .all(|h| f.federation.map.owners_of(&h.repo)[0] != "q-1")
    );
    // With replicas, a node that is down is skipped and the answer is complete.
    let mut g = fleet(catalog, store, 4, 2, None);
    g.federation.nodes.insert("q-2".into(), Arc::new(Down));
    let r = g.federation.search(&q).unwrap();
    assert!(!r.partial, "{:?}", r.failed);
    assert_eq!(r.hits, full.hits);
}

// --- the cold tier ---------------------------------------------------------------------------

/// p95 of durations.
fn p95(v: &mut [Duration]) -> Duration {
    v.sort();
    v[((v.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(v.len() - 1)]
}

#[test]
fn a_cold_first_query_on_a_class_s_repository_is_within_two_seconds() {
    // Object storage's latency: 40 ms to first byte, 10 ms per MiB.
    let inner = MemoryStore::default();
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    // Class S: 10,000 files (two shards). The same files under 12 names: each its own namespace.
    let mut names = Vec::new();
    for i in 0..12 {
        let r = format!("github.com/acme/s{i:02}");
        synthetic(&inner, catalog.as_ref(), &r, 10_000);
        names.push(r);
    }
    let origin: Arc<dyn SegmentStore> = Arc::new(Latency {
        inner,
        per_read: Duration::from_millis(40),
        per_mib: Duration::from_millis(10),
    });
    let f = fleet(catalog, origin, 1, 1, None);
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    for r in &names {
        let q = FleetQuery {
            caller: None,
            scope: FleetScope::Repos(vec![r.clone()]),
            query: "refund ledger".into(),
            mode: QueryMode::Ranked,
            k: 10,
            deadline: Some(Duration::from_secs(10)),
        };
        let t = Instant::now();
        let res = f.federation.search(&q).unwrap();
        cold.push(t.elapsed());
        assert!(!res.partial && !res.hits.is_empty());
        let t = Instant::now();
        f.federation.search(&q).unwrap();
        warm.push(t.elapsed());
    }
    let node = &f.nodes[0];
    let tier = &node.tenant(TENANT).unwrap().cold;
    assert_eq!(
        tier.stats.origin.load(Ordering::Relaxed),
        24,
        "two shards per namespace, read once"
    );
    assert_eq!(tier.namespaces().len(), 12);
    let (c, w) = (p95(&mut cold), p95(&mut warm));
    eprintln!("class S: cold first query p95 {c:?}, warm p95 {w:?}");
    assert!(c < Duration::from_secs(2), "cold p95 {c:?}");
    assert!(w < c);
    // The node keeps the objectives apart (NFR-093).
    // One call per first query (both shards in one batch).
    assert_eq!(node.stats.cold.count(), 12);
    assert!(node.stats.warm.count() >= 12);
    // After memory is cleared the namespace's disk answers without object storage.
    tier.clear_memory();
    let before = tier.stats.origin.load(Ordering::Relaxed);
    f.federation
        .search(&FleetQuery {
            caller: None,
            scope: FleetScope::Repos(vec![names[0].clone()]),
            query: "refund".into(),
            mode: QueryMode::Ranked,
            k: 5,
            deadline: None,
        })
        .unwrap();
    assert_eq!(tier.stats.origin.load(Ordering::Relaxed), before);
    assert!(tier.stats.disk.load(Ordering::Relaxed) >= 2);
}

#[test]
fn namespaces_are_evicted_cold_first_and_prewarming_fills_them() {
    let store = MemoryStore::default();
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let recs: Vec<GenerationRecord> = (0..6)
        .map(|i| synthetic(&store, catalog.as_ref(), &format!("github.com/acme/n{i}"), 300))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let origin: Arc<dyn SegmentStore> = Arc::new(store);
    let one = {
        let t = ColdTier::new(
            TENANT,
            origin.clone(),
            None,
            ColdOptions::new(dir.path().join("probe")),
        );
        t.prewarm(&recs[0], false).unwrap();
        t.disk_bytes()
    };
    let mut opts = ColdOptions::new(dir.path().join("tier"));
    // Room for about three namespaces.
    opts.disk_bytes = one * 3 + one / 2;
    let tier = ColdTier::new(TENANT, origin, None, opts);
    tier.set_hot("github.com/acme/n0", true).unwrap();
    for r in &recs {
        let p = tier.prewarm(r, false).unwrap();
        assert_eq!((p.segments, p.fetched), (1, 1));
    }
    let held: BTreeSet<String> = tier.namespaces().into_iter().map(|n| n.repo).collect();
    assert!(
        held.contains("github.com/acme/n0"),
        "the hot repository stays: {held:?}"
    );
    assert!(held.contains("github.com/acme/n5"), "the newest stays: {held:?}");
    assert!(
        !held.contains("github.com/acme/n1"),
        "the oldest cold one goes: {held:?}"
    );
    assert!(tier.disk_bytes() <= one * 3 + one / 2);
    assert!(tier.stats.evicted_namespaces.load(Ordering::Relaxed) >= 2);
    // Pre-warming again finds it on disk.
    assert_eq!(tier.prewarm(&recs[5], false).unwrap().fetched, 0);
}

// --- a monorepo across nodes -----------------------------------------------------------------

#[test]
fn a_monorepo_is_split_across_nodes_and_merged_into_one_top_k() {
    let store = Arc::new(MemoryStore::default());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    // 50,000 files: seven path-range shards.
    let rec = synthetic(&store, catalog.as_ref(), "github.com/acme/mono", 50_000);
    let us = units(&rec);
    assert_eq!(us.len(), 7);
    let f = fleet(catalog, store, 4, 1, None);
    let placed: BTreeSet<&str> = us.iter().map(|u| f.federation.map.owners(u)[0]).collect();
    assert!(placed.len() >= 3, "shards spread over nodes: {placed:?}");
    let r = f
        .federation
        .search(&FleetQuery {
            caller: None,
            scope: FleetScope::Repos(vec!["github.com/acme/mono".into()]),
            query: "compute_total".into(),
            mode: QueryMode::Ranked,
            k: 50,
            deadline: Some(Duration::from_secs(20)),
        })
        .unwrap();
    assert!(!r.partial);
    assert_eq!((r.shards, r.hits.len()), (7, 50));
    assert!(r.hits.windows(2).all(|w| w[0].score >= w[1].score));
    // Every node that holds a shard answered.
    let answered = f
        .nodes
        .iter()
        .filter(|n| n.stats.calls.load(Ordering::Relaxed) > 0)
        .count();
    assert_eq!(answered, placed.len());
}

// --- load ------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Load {
    sent: u64,
    ok: u64,
    partial: u64,
    errors: u64,
    secs: f64,
    by_mode: BTreeMap<&'static str, Vec<Duration>>,
}

/// Open-loop load: `rate` queries per second for `secs`, on `clients` threads, with the mix: 60%
/// ranked and 30% symbol in one repository, 9% ranked over 10 repositories, 1% symbol over every
/// repository. Latency is measured from each query's scheduled time, so queueing counts.
fn drive(fed: &Federation, repos: &[String], rate: f64, secs: f64, clients: usize) -> Load {
    let total = (rate * secs) as u64;
    let next = AtomicU64::new(0);
    let out = Mutex::new(Load::default());
    let start = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..clients {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= total {
                        break;
                    }
                    let due = start + Duration::from_secs_f64(i as f64 / rate);
                    if let Some(wait) = due.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    }
                    let h = blake3::hash(&i.to_le_bytes());
                    let b = h.as_bytes();
                    let r = |k: usize| {
                        repos[(u32::from_le_bytes([b[k], b[k + 1], b[k + 2], 0]) as usize) % repos.len()]
                            .clone()
                    };
                    let word = |k: usize| WORDS[b[k] as usize % WORDS.len()];
                    let (mode_name, mode, scope, query) = match i % 100 {
                        0..60 => (
                            "ranked, 1 repo",
                            QueryMode::Ranked,
                            FleetScope::Repos(vec![r(0)]),
                            format!("{} {}", word(4), word(5)),
                        ),
                        60..90 => (
                            "symbol, 1 repo",
                            QueryMode::Symbol,
                            FleetScope::Repos(vec![r(0)]),
                            format!("{}_{}", word(6), word(7)),
                        ),
                        90..99 => (
                            "ranked, 10 repos",
                            QueryMode::Ranked,
                            FleetScope::Repos((0..10).map(|k| r(k * 2)).collect()),
                            format!("{} {}", word(8), word(9)),
                        ),
                        _ => (
                            "symbol, fleet",
                            QueryMode::Symbol,
                            FleetScope::Readable,
                            format!("{}_{}", word(10), word(11)),
                        ),
                    };
                    let res = fed.search(&FleetQuery {
                        caller: None,
                        scope,
                        query,
                        mode,
                        k: 10,
                        deadline: Some(Duration::from_secs(2)),
                    });
                    let took = due.elapsed();
                    let mut o = out.lock().unwrap();
                    o.sent += 1;
                    match res {
                        Ok(r) if r.partial => o.partial += 1,
                        Ok(_) => o.ok += 1,
                        Err(_) => o.errors += 1,
                    }
                    o.by_mode.entry(mode_name).or_default().push(took);
                }
            });
        }
    });
    let mut o = out.into_inner().unwrap();
    o.secs = start.elapsed().as_secs_f64();
    o
}

fn report(l: &mut Load) -> BTreeMap<&'static str, (Duration, Duration)> {
    let mut out = BTreeMap::new();
    for (m, v) in l.by_mode.iter_mut() {
        v.sort();
        let q = |p: f64| {
            v[((v.len() as f64 * p).ceil() as usize)
                .saturating_sub(1)
                .min(v.len() - 1)]
        };
        out.insert(*m, (q(0.5), q(0.95)));
    }
    eprintln!(
        "load: {} queries in {:.1} s = {:.0} qps; ok {}, partial {}, errors {}",
        l.sent,
        l.secs,
        l.sent as f64 / l.secs,
        l.ok,
        l.partial,
        l.errors
    );
    for (m, (p50, p95)) in &out {
        eprintln!("  {m:>17}: p50 {p50:?}, p95 {p95:?}");
    }
    out
}

/// A synthetic fleet: `n` repositories of 10 to 200 files each.
fn synthetic_fleet(n: usize) -> (Arc<MemoryStore>, Arc<Catalog>, Vec<String>) {
    let store = Arc::new(MemoryStore::default());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let repos: Vec<String> = (0..n)
        .map(|i| format!("github.com/org{}/repo{i:04}", i % 37))
        .collect();
    for (i, r) in repos.iter().enumerate() {
        synthetic(&store, catalog.as_ref(), r, 10 + (i * 37) % 190);
    }
    (store, catalog, repos)
}

#[test]
fn a_synthetic_fleet_serves_a_mixed_load() {
    // A reduced run for every build: 200 repositories, 40 queries per second for 3 seconds.
    let (store, catalog, repos) = synthetic_fleet(200);
    let f = fleet(catalog, store, 1, 1, None);
    let mut l = drive(&f.federation, &repos, 40.0, 3.0, 16);
    report(&mut l);
    assert_eq!(l.errors, 0);
    assert_eq!(l.partial, 0);
    assert_eq!(l.sent, 120);
}

/// BP-26's exit criterion: one node, 1,000 repositories, 200 mixed queries per second (twice a
/// 100-per-second peak) for 20 seconds; objectives per mode (NFR-001).
#[test]
#[ignore = "load test: run in release"]
fn load_one_node_twice_the_peak_over_1000_repositories() {
    twice_peak(20.0);
}

/// BP-50's sustained drill uses the same workload and runs against the same synthetic fleet.
#[test]
#[ignore = "one-hour BP-50 load drill"]
fn sustain_twice_peak_for_one_hour() {
    twice_peak(3_600.0);
}

fn twice_peak(seconds: f64) {
    let t = Instant::now();
    let (store, catalog, repos) = synthetic_fleet(1_000);
    eprintln!("fleet of 1,000 built in {:?}", t.elapsed());
    let f = fleet(catalog, store, 1, 1, None);
    // Warm: the cold first queries are measured separately.
    drive(&f.federation, &repos, 2_000.0, 1.0, 32);
    let mut l = drive(&f.federation, &repos, 200.0, seconds, 64);
    let q = report(&mut l);
    assert_eq!(l.sent, (200.0 * seconds) as u64);
    let qps = l.sent as f64 / l.secs;
    assert!(qps >= 190.0, "{qps}");
    assert_eq!(l.errors + l.partial, 0);
    assert!(q["ranked, 1 repo"].1 <= Duration::from_millis(300));
    assert!(q["symbol, 1 repo"].1 <= Duration::from_millis(100));
    assert!(q["ranked, 10 repos"].1 <= Duration::from_millis(500));
}

/// A class L monorepo (1,000,000 files, 123 shards) across 8 nodes.
#[test]
#[ignore = "load test: run in release"]
fn load_a_class_l_monorepo_across_nodes() {
    let store = Arc::new(MemoryStore::default());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let t = Instant::now();
    let rec = synthetic(&store, catalog.as_ref(), "github.com/acme/mono", 1_000_000);
    eprintln!(
        "1,000,000 files in {} shards built in {:?}",
        units(&rec).len(),
        t.elapsed()
    );
    let f = fleet(catalog, store, 8, 1, None);
    let repos = vec!["github.com/acme/mono".to_string()];
    drive(&f.federation, &repos, 50.0, 2.0, 8);
    let mut l = drive(&f.federation, &repos, 20.0, 10.0, 16);
    report(&mut l);
    assert_eq!(l.errors + l.partial, 0);
}
