//! Embedding an indexed repository through the gateway (BP-29): a repository marked `none` produces no
//! outbound request in a full run (checked at the stand-in egress proxy, the only place a hosted
//! provider can be reached) while a self-hosted model embeds it; an `embeddings-only` repository is
//! embedded by an approved provider with its secrets redacted and excluded files left out; an unapproved
//! provider is refused; the cache serves an incremental commit; costs are metered per tenant and
//! repository.

use cerag_cas::SegmentStore;
use cerag_catalog::embed::{EmbeddingSet, embed_generation, publish, set_of};
use cerag_catalog::{Index, IngestOptions, ingest};
use cerag_core::config::ExternalProcessing;
use cerag_models::adapters::{local::HashEmbedder, openai::OpenAi, voyage::Voyage};
use cerag_models::gateway::{Approval, Caller, Gateway, MemoryKeys, Register, Secret};
use cerag_models::http::Endpoint;
use cerag_models::mock::MockProvider;
use cerag_models::pipeline::{Options, Stored};
use cerag_models::{DataClass, ModelError, ModelInfo, ModelKind, Quantization, Similarity};
use cerag_telemetry::cost::{CostKind, CostMeter, GroupBy};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SECRET: &str = "AKIAIOSFODNN7EXAMPLE";

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn info(provider: &str) -> ModelInfo {
    ModelInfo {
        provider: provider.into(),
        id: format!("{provider}-embed"),
        version: "2026-11".into(),
        kind: ModelKind::Embedding,
        dimensions: vec![16],
        max_input_tokens: 8_000,
        query_instruction: None,
        document_instruction: None,
        similarity: Similarity::Cosine,
        quantization: vec![Quantization::F32],
        usd_per_mtok_in: Some(0.02),
        usd_per_mtok_out: None,
        data_class: DataClass::EmbeddingsOnly,
    }
}

struct Env {
    _dir: tempfile::TempDir,
    src: std::path::PathBuf,
    index: Index,
    mock: MockProvider,
    policy: Arc<Mutex<BTreeMap<String, ExternalProcessing>>>,
    gateway: Gateway,
    meter: Arc<CostMeter>,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(src.join("app")).unwrap();
    std::fs::create_dir_all(src.join("vendor/lib")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    for i in 0..30 {
        std::fs::write(
            src.join(format!("app/m{i:02}.py")),
            format!(
                "def handler_{i}(order):\n    \"\"\"Settles order {i}.\"\"\"\n    return order.total * {i}\n"
            ),
        )
        .unwrap();
    }
    std::fs::write(
        src.join("app/config.py"),
        format!("AWS_KEY = \"{SECRET}\"\n\ndef region():\n    return 'eu'\n"),
    )
    .unwrap();
    std::fs::write(src.join("vendor/lib/thing.py"), "def vendored():\n    return 1\n").unwrap();
    std::fs::write(
        src.join("package-lock.json"),
        "{\"lockfileVersion\": 3, \"packages\": {}}\n",
    )
    .unwrap();
    std::fs::write(src.join("README.md"), "# Shop\n\nSettles orders.\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let index = Index::open(dir.path().join("index")).unwrap();
    let mock = MockProvider::start(16);
    let policy: Arc<Mutex<BTreeMap<String, ExternalProcessing>>> = Arc::default();
    let p = policy.clone();
    let meter = Arc::new(CostMeter::new());
    let keys = MemoryKeys(BTreeMap::from([
        ((String::new(), "openai".to_string()), Secret::new("sk-test")),
        ((String::new(), "voyage".to_string()), Secret::new("pa-test")),
    ]));
    let gateway = Gateway::new(
        // Only openai is approved; voyage has a key but no approval.
        Register::new([Approval {
            provider: "openai".into(),
            data_class: DataClass::EmbeddingsOnly,
            approved_by: "privacy@acme".into(),
            approved_on: "2026-11-01".into(),
        }]),
        Arc::new(keys),
        Arc::new(move |c: &Caller| {
            p.lock()
                .unwrap()
                .get(&c.repo)
                .copied()
                .unwrap_or(ExternalProcessing::None)
        }),
    )
    .with_meter(meter.clone());
    Env {
        _dir: dir,
        src,
        index,
        mock,
        policy,
        gateway,
        meter,
    }
}

impl Env {
    fn ingest(&self, name: &str) -> cerag_catalog::GenerationRecord {
        let repo = cerag_git::Repo::open(&self.src).unwrap();
        ingest(
            &repo,
            &self.index.store,
            &self.index.catalog,
            &IngestOptions {
                repo_name: name.into(),
                rev: "main".into(),
                ref_name: "HEAD".into(),
                config_hash: "c".into(),
                isolation: Default::default(),
            },
        )
        .unwrap()
        .generation
    }

    fn caller(&self, repo: &str) -> Caller {
        Caller {
            tenant: "acme".into(),
            repo: repo.into(),
            task_class: Some("index".into()),
            task_id: None,
        }
    }

    fn hosted(&self, provider: &str) -> Box<dyn cerag_models::EmbeddingProvider> {
        let e = Endpoint::new(&self.mock.url, false, Duration::from_secs(10)).unwrap();
        match provider {
            "openai" => Box::new(OpenAi::new(e, info("openai"))),
            _ => Box::new(Voyage::new(e, info("voyage"))),
        }
    }
}

#[test]
fn a_repository_marked_none_never_reaches_a_hosted_provider() {
    let e = env();
    let rec = e.ingest("local/shop");
    let repo = cerag_git::Repo::open(&e.src).unwrap();
    // `none` (the default): the hosted provider is refused before anything is sent.
    let err = embed_generation(
        &repo,
        &e.index.store,
        &rec,
        &e.gateway,
        e.hosted("openai").as_ref(),
        &e.caller("local/shop"),
        &Options::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("may not receive it"), "{err}");
    assert_eq!(e.mock.count(), 0, "no outbound request at the egress proxy");
    // A self-hosted model embeds the whole repository, still with nothing outbound.
    let local = HashEmbedder::new(64);
    let (set_key, report) = embed_generation(
        &repo,
        &e.index.store,
        &rec,
        &e.gateway,
        &local,
        &e.caller("local/shop"),
        &Options::default(),
    )
    .unwrap();
    assert!(report.embedded >= 32, "{report:?}");
    assert_eq!(e.mock.count(), 0);
    let set: EmbeddingSet = e.index.store.get(&set_key).unwrap().unwrap();
    assert_eq!(set.model, "local/cerag-hash-embed@1");
    assert_eq!(set.vectors.len(), report.cached + report.embedded);
    let first = cerag_cas::SegmentKey::from_hex(&set.vectors[0].key).unwrap();
    let v: Stored = e.index.store.get(&first).unwrap().unwrap();
    assert_eq!(v.to_f32().len(), 64);
    // The packed blocks hold the same vectors in the same order.
    let block: cerag_catalog::embed::VectorBlock = e
        .index
        .store
        .get(&cerag_cas::SegmentKey::from_hex(&set.blocks[0]).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(set.blocks.len(), 1);
    assert_eq!(block.data.len(), set.vectors.len() * 64);
    assert_eq!(&block.data[..64], &v.to_f32()[..]);
    // The set is part of the published generation's identity: embedding the same commit again
    // differently, after a re-index moved the ref back to the base generation, gives a new generation.
    let a = publish(
        &e.index.catalog,
        &rec,
        &set_key,
        "local/cerag-hash-embed@1",
        "HEAD",
    )
    .unwrap();
    let (other, _) = embed_generation(
        &repo,
        &e.index.store,
        &rec,
        &e.gateway,
        &HashEmbedder::new(32),
        &e.caller("local/shop"),
        &Options::default(),
    )
    .unwrap();
    let head = e.index.catalog.resolve(&rec.repo, "HEAD").unwrap().unwrap();
    e.index.catalog.publish(&rec, "HEAD", Some(head.version)).unwrap();
    let b = publish(&e.index.catalog, &rec, &other, "local/cerag-hash-embed@1", "HEAD").unwrap();
    assert_ne!(a.id, b.id);
    let head = e.index.catalog.resolve(&rec.repo, "HEAD").unwrap().unwrap();
    assert_eq!(head.generation, b.id);
    let rec_b = e.index.catalog.generation(&b.id).unwrap().unwrap();
    assert_eq!(
        set_of(&e.index.store, &rec_b).unwrap().unwrap().vectors[0]
            .key
            .len(),
        64
    );
    assert_eq!(rec_b.model_versions["embedding_set"], other.to_hex());
}

#[test]
fn an_embeddings_only_repository_is_embedded_redacted_and_metered() {
    let e = env();
    e.policy
        .lock()
        .unwrap()
        .insert("local/shop".into(), ExternalProcessing::EmbeddingsOnly);
    let rec = e.ingest("local/shop");
    let repo = cerag_git::Repo::open(&e.src).unwrap();
    // Small batches, so several requests go out.
    let opts = Options {
        batch_inputs: 8,
        ..Default::default()
    };
    let (_, report) = embed_generation(
        &repo,
        &e.index.store,
        &rec,
        &e.gateway,
        e.hosted("openai").as_ref(),
        &e.caller("local/shop"),
        &opts,
    )
    .unwrap();
    assert!(
        report.requests >= 4 && e.mock.count() == report.requests,
        "{report:?}"
    );
    // Excluded content was never sent (RET-039), and secrets were redacted (SEC-066).
    assert!(
        report.excluded.get("vendored").copied().unwrap_or(0) >= 1,
        "{report:?}"
    );
    // Lockfiles get no chunks at all (their lexical policy is path-only), so they never reach the run.
    let sent = e.mock.all_bodies();
    assert!(!sent.contains("vendored()"));
    assert!(!sent.contains("lockfileVersion"));
    assert!(
        sent.contains("region()"),
        "the file holding the secret was sent, redacted"
    );
    assert!(!sent.contains(SECRET), "the secret never left");
    assert!(
        sent.contains("path: app/config.py"),
        "headers are part of what is embedded"
    );
    // Metered per tenant and repository.
    let t = e.meter.totals(GroupBy::Repo);
    assert!(t["local/shop"].units[&CostKind::EmbeddingTokens] > 0.0);
    // An unapproved provider is refused, with a key or without.
    let before = e.mock.count();
    let err = embed_generation(
        &repo,
        &e.index.store,
        &rec,
        &e.gateway,
        e.hosted("voyage").as_ref(),
        &e.caller("local/shop"),
        &opts,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            cerag_catalog::embed::EmbedError::Model(ModelError::Refused(_))
        ),
        "{err}"
    );
    assert!(err.to_string().contains("not approved"), "{err}");
    assert_eq!(e.mock.count(), before);
}

#[test]
fn an_incremental_commit_is_served_from_the_cache() {
    let e = env();
    e.policy
        .lock()
        .unwrap()
        .insert("local/shop".into(), ExternalProcessing::EmbeddingsOnly);
    let repo = cerag_git::Repo::open(&e.src).unwrap();
    let model = e.hosted("openai");
    let run = |rec: &cerag_catalog::GenerationRecord| {
        embed_generation(
            &repo,
            &e.index.store,
            rec,
            &e.gateway,
            model.as_ref(),
            &e.caller("local/shop"),
            &Options::default(),
        )
        .unwrap()
        .1
    };
    let first = run(&e.ingest("local/shop"));
    assert_eq!(first.cached, 0);
    // One file changes.
    std::fs::write(
        e.src.join("app/m07.py"),
        "def handler_7(order):\n    \"\"\"Settles order 7, with tax.\"\"\"\n    return order.total * 7 * 1.2\n",
    )
    .unwrap();
    git(&e.src, &["commit", "-qam", "two"]);
    let second = run(&e.ingest("local/shop"));
    assert_eq!(second.embedded, 1, "{second:?}");
    assert!(second.hit_rate() > 0.9, "{}", second.hit_rate());
    // The same commit again sends nothing.
    let before = e.mock.count();
    let third = run(&e.ingest("local/shop"));
    assert_eq!((third.embedded, third.requests), (0, 0));
    assert_eq!(e.mock.count(), before);
}
