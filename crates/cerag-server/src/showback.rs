//! Storage attribution (BP-27, NFR-050): what each repository holds in object storage.
//!
//! A repository is charged for the segments its retained generations refer to (the set garbage
//! collection keeps). Segments are content-addressed and shared between repositories (a vendored
//! library, a fork), so a shared segment's bytes are split evenly between the repositories that
//! refer to it. The sum over repositories is the bytes kept. Sizes are the stored (encrypted) sizes,
//! read with one HEAD request per segment.

use cerag_cas::{SegmentKey, SegmentStore};
use cerag_catalog::{CatalogStore, IndexError};
use cerag_telemetry::cost::{Attribution, CostKind, CostMeter, PriceRef};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One repository's storage.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Usage {
    /// Repository.
    pub repo: String,
    /// Bytes attributed: its own segments, plus its share of shared ones.
    pub bytes: f64,
    /// Bytes of segments only it refers to.
    pub own_bytes: u64,
    /// Segments it refers to.
    pub segments: usize,
    /// Of which shared with another repository.
    pub shared: usize,
}

/// Storage per repository, over the generations retention keeps (`keep` per ref, plus pins).
pub fn storage_usage<S: SegmentStore>(
    catalog: &dyn CatalogStore,
    store: &S,
    keep: usize,
) -> Result<Vec<Usage>, IndexError> {
    let mut per_repo: BTreeMap<String, BTreeSet<SegmentKey>> = BTreeMap::new();
    for id in catalog.retained(keep.max(1))? {
        let Some(rec) = catalog.generation(&id)? else {
            continue;
        };
        let set = per_repo.entry(rec.repo.clone()).or_default();
        cerag_catalog::gc::referenced(store, &rec, set)?;
    }
    let mut owners: HashMap<SegmentKey, usize> = HashMap::new();
    for set in per_repo.values() {
        for k in set {
            *owners.entry(*k).or_default() += 1;
        }
    }
    let mut sizes: HashMap<SegmentKey, u64> = HashMap::with_capacity(owners.len());
    for k in owners.keys() {
        sizes.insert(*k, store.size(k)?.unwrap_or(0));
    }
    Ok(per_repo
        .into_iter()
        .map(|(repo, set)| {
            let mut u = Usage {
                repo,
                segments: set.len(),
                ..Default::default()
            };
            for k in &set {
                let (n, size) = (owners[k], sizes[k]);
                u.bytes += size as f64 / n as f64;
                if n == 1 {
                    u.own_bytes += size;
                } else {
                    u.shared += 1;
                }
            }
            u
        })
        .collect())
}

/// Records a period's storage cost per repository: `months` of the bytes held, in gigabyte-months.
pub fn record_storage(meter: &CostMeter, tenant: &str, usage: &[Usage], price: &PriceRef, months: f64) {
    for u in usage {
        meter.record_cost(
            CostKind::StorageGbMonths,
            u.bytes / 1e9 * months,
            price,
            &Attribution {
                tenant: tenant.into(),
                repo: Some(u.repo.clone()),
                task_class: None,
                task_id: None,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_cas::MemoryStore;
    use cerag_catalog::{Catalog, GenerationKind, GenerationRecord, LayerState, NewGeneration};

    fn generation(store: &MemoryStore, catalog: &Catalog, repo: &str, shards: &[(&str, usize)]) {
        let root = cerag_catalog::manifest::build(store, Vec::new()).unwrap();
        let keys: Vec<String> = shards
            .iter()
            .map(|(name, size)| {
                let k = SegmentKey::of_content("t", name.as_bytes());
                store.put_raw(&k, &vec![1u8; *size]).unwrap();
                k.to_hex()
            })
            .collect();
        let rec = GenerationRecord::new(NewGeneration {
            repo: repo.into(),
            commit: format!("{repo}c"),
            parent: None,
            kind: GenerationKind::Base,
            root_manifest: root,
            layers: BTreeMap::from([("lexical".to_string(), LayerState::Ready)]),
            extractor_set: "x".into(),
            config_hash: "c".into(),
            model_versions: BTreeMap::new(),
            stats: Default::default(),
            created_at_unix: 1,
        })
        .with_indexes(BTreeMap::from([("lexical".to_string(), keys)]));
        catalog.publish(&rec, "HEAD", None).unwrap();
    }

    #[test]
    fn shared_segments_are_split_between_their_repositories() {
        let store = MemoryStore::default();
        let catalog = Catalog::in_memory().unwrap();
        generation(&store, &catalog, "a", &[("only-a", 1_000), ("shared", 600)]);
        generation(&store, &catalog, "b", &[("only-b", 400), ("shared", 600)]);
        let u = storage_usage(&catalog, &store, 5).unwrap();
        let root = store
            .size(&cerag_catalog::manifest::build(&store, Vec::new()).unwrap())
            .unwrap()
            .unwrap() as f64;
        // The empty manifest root is shared too.
        assert_eq!(u[0].repo, "a");
        assert!(
            (u[0].bytes - (1_000.0 + 300.0 + root / 2.0)).abs() < 1e-9,
            "{u:?}"
        );
        assert_eq!(u[0].own_bytes, 1_000);
        assert!((u[1].bytes - (400.0 + 300.0 + root / 2.0)).abs() < 1e-9);
        let total: f64 = u.iter().map(|x| x.bytes).sum();
        assert!(
            (total - (2_000.0 + root)).abs() < 1e-9,
            "the shares add up to the bytes kept"
        );
        let meter = CostMeter::new();
        record_storage(
            &meter,
            "acme",
            &u,
            &PriceRef::known("aws/s3/gb-month", 0.023),
            1.0,
        );
        let by_repo = meter.totals(cerag_telemetry::GroupBy::Repo);
        assert!((by_repo["a"].usd - u[0].bytes / 1e9 * 0.023).abs() < 1e-15);
    }
}
