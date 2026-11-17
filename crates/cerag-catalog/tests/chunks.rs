//! Chunks at ingest (BP-28): every indexable file gets a chunk set, stored once per blob; chunks are
//! situated by their enclosing class and function and the file's imports; the headers feed the BM25F
//! `header` field; documentation is chunked at headings.

use cerag_cas::SegmentStore;
use cerag_catalog::ingest::CHUNKS_SEGMENT;
use cerag_catalog::{Index, IngestOptions, ingest};
use cerag_chunk::{ChunkSet, Header};
use std::path::Path;
use std::process::Command;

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

fn chunks(index: &Index, generation: &str, path: &str) -> ChunkSet {
    let rec = index.file(generation, path).unwrap().unwrap();
    let (_, k) = rec.segments.iter().find(|(n, _)| n == CHUNKS_SEGMENT).unwrap();
    index.store.get(k).unwrap().unwrap()
}

#[test]
fn files_are_chunked_and_situated_at_ingest() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir_all(src.join("app")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    let mut py = String::from(
        "import json\nfrom decimal import Decimal\n\n\nclass PaymentGateway:\n    \"\"\"Talks to the provider.\"\"\"\n\n",
    );
    for i in 0..40 {
        py.push_str(&format!(
            "    def settle_{i}(self, invoice, amount):\n        total = Decimal(amount) * {i}\n        payload = json.dumps({{\"invoice\": invoice, \"total\": str(total)}})\n        return self.client.post(\"/settle/{i}\", payload)\n\n"
        ));
    }
    std::fs::write(src.join("app/gateway.py"), &py).unwrap();
    let mut md = String::from("# Payments\n\nOverview.\n\n");
    for i in 0..30 {
        md.push_str(&format!(
            "## Step {i}\n\n{}\n\n",
            "Describe how settlement works in detail. ".repeat(12)
        ));
    }
    std::fs::write(src.join("README.md"), &md).unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let index = Index::open(tmp.path().join("index")).unwrap();
    let repo = cerag_git::Repo::open(&src).unwrap();
    let r = ingest(
        &repo,
        &index.store,
        &index.catalog,
        &IngestOptions {
            repo_name: "local/pay".into(),
            rev: "main".into(),
            ref_name: "HEAD".into(),
            config_hash: "c".into(),
            isolation: Default::default(),
        },
    )
    .unwrap();
    let g = &r.generation.id;

    let set = chunks(&index, g, "app/gateway.py");
    assert!(set.chunks.len() >= 3, "{}", set.chunks.len());
    assert_eq!(set.language.as_deref(), Some("python"));
    assert_eq!(set.imports, ["json", "decimal"]);
    // Chunks tile the file and stay within the window.
    assert_eq!(set.chunks[0].start, 0);
    assert_eq!(set.chunks.last().unwrap().end as usize, py.len());
    assert!(set.chunks.iter().all(|c| c.tokens <= 800));
    // A chunk inside the class is situated by it.
    let inner = set
        .chunks
        .iter()
        .find(|c| c.enclosing.iter().any(|e| e.starts_with("class PaymentGateway")))
        .expect("a chunk situated by its class");
    let header = Header::of("app/gateway.py", &set, inner).render();
    assert!(
        header.starts_with("path: app/gateway.py\nlanguage: python\nin: class PaymentGateway"),
        "{header}"
    );
    assert!(header.ends_with("imports: json, decimal\n"), "{header}");
    // Chunk IDs hash the blob and the range: the same bytes elsewhere give the same IDs.
    let rec = index.file(g, "app/gateway.py").unwrap().unwrap();
    assert_eq!(
        set.chunks[0].id,
        cerag_chunk::chunk_id(&rec.blob_oid, set.chunks[0].start, set.chunks[0].end)
    );

    // The header field holds the class name once per chunk it situates.
    let shards = index.shards(g).unwrap();
    let posting = shards
        .iter()
        .flat_map(|s| s.term_postings("paymentgateway"))
        .next()
        .expect("the class name is indexed");
    let situated = set
        .chunks
        .iter()
        .filter(|c| c.enclosing.iter().any(|e| e.starts_with("class PaymentGateway")))
        .count();
    assert!(
        situated >= set.chunks.len() / 2,
        "{situated} of {}",
        set.chunks.len()
    );
    assert_eq!(
        posting.1[cerag_lexical::index::F_HEADER] as usize,
        situated,
        "{posting:?}"
    );

    // Documentation is chunked at headings.
    let doc = chunks(&index, g, "README.md");
    assert!(doc.chunks.len() > 2);
    assert!(
        doc.chunks
            .iter()
            .all(|c| c.kind != cerag_facts::ChunkKind::Syntax)
    );
    assert!(
        md[doc.chunks[1].start as usize..].starts_with("## Step"),
        "sections start at headings"
    );
}
