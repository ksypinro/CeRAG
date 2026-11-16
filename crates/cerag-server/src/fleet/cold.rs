//! The cold tier (BP-26, INC-081, INC-090, NFR-093): generations served straight from object storage
//! through local disk and memory.
//!
//! Each (tenant, repository) has a **namespace**: a directory of its own on the node's NVMe, a
//! verified [`CachedStore`] over the tenant's objects. A first query on a cold namespace reads the
//! segments it needs from object storage into that directory, and decoded shards are kept in memory.
//! Three levels, each a fallback for the one above:
//!
//! | Level | Holds | Bounded by |
//! |---|---|---|
//! | Memory | decoded shards and link tables | `memory_bytes`, least recently used first, cold repositories before hot ones |
//! | Disk (NVMe) | sealed segments, per namespace | `namespace_bytes` each; `disk_bytes` overall, whole namespaces evicted, cold before hot |
//! | Object storage | everything | — |
//!
//! Encryption sits above the disk cache, so cached segments stay encrypted at rest (SEC-061).
//! Hot repositories ([`super::hotset`]) are evicted last and can be pre-warmed.

use crate::cache::CachedStore;
use crate::crypt::{DataKey, EncryptedStore};
use cerag_cas::{CasError, SegmentKey, SegmentStore};
use cerag_catalog::GenerationRecord;
use serde::de::DeserializeOwned;
use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A shared store as a [`SegmentStore`].
#[derive(Clone)]
pub struct Shared(pub Arc<dyn SegmentStore>);

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

impl SegmentStore for Shared {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>, CasError> {
        self.0.get_raw(key)
    }
    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.0.put_raw(key, object)
    }
    fn contains(&self, key: &SegmentKey) -> Result<bool, CasError> {
        self.0.contains(key)
    }
    fn list(&self) -> Result<Vec<(SegmentKey, std::time::SystemTime)>, CasError> {
        self.0.list()
    }
    fn delete(&self, key: &SegmentKey) -> Result<(), CasError> {
        self.0.delete(key)
    }
    fn flush(&self) -> Result<(), CasError> {
        self.0.flush()
    }
}

/// Where a read was served from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Decoded, in memory.
    Memory,
    /// The namespace's directory on local disk.
    Disk,
    /// Object storage.
    Origin,
}

/// Sizes.
#[derive(Debug, Clone)]
pub struct ColdOptions {
    /// Root directory on local disk: namespaces live in `<dir>/<tenant>/<hash of repository>`.
    pub dir: PathBuf,
    /// All namespaces together.
    pub disk_bytes: u64,
    /// One namespace.
    pub namespace_bytes: u64,
    /// Decoded objects in memory (estimated).
    pub memory_bytes: u64,
    /// Parallel reads when pre-warming.
    pub prewarm_threads: usize,
}

impl ColdOptions {
    /// Defaults under `dir`: 100 GiB of disk, 20 GiB per namespace, 8 GiB of memory.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            disk_bytes: 100 << 30,
            namespace_bytes: 20 << 30,
            memory_bytes: 8 << 30,
            prewarm_threads: 8,
        }
    }
}

/// Counters.
#[derive(Debug, Default)]
pub struct TierStats {
    /// Reads served from memory.
    pub memory: AtomicU64,
    /// Reads served from disk.
    pub disk: AtomicU64,
    /// Reads from object storage.
    pub origin: AtomicU64,
    /// Bytes read from object storage.
    pub origin_bytes: AtomicU64,
    /// Namespaces evicted from disk.
    pub evicted_namespaces: AtomicU64,
    /// Objects evicted from memory.
    pub evicted_objects: AtomicU64,
}

struct Namespace {
    dir: PathBuf,
    cache: Arc<CachedStore<Shared>>,
    store: Arc<dyn SegmentStore>,
    last_used: AtomicU64,
    hot: AtomicBool,
}

struct Entry {
    value: Arc<dyn Any + Send + Sync>,
    bytes: u64,
    tick: u64,
    repo: String,
}

#[derive(Default)]
struct Memory {
    entries: HashMap<SegmentKey, Entry>,
    bytes: u64,
}

/// One namespace as reported.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NamespaceInfo {
    /// Repository.
    pub repo: String,
    /// Bytes on disk.
    pub bytes: u64,
    /// In the hot set.
    pub hot: bool,
}

/// What pre-warming did.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Prewarmed {
    /// Segments now on disk.
    pub segments: usize,
    /// Of which read from object storage now.
    pub fetched: usize,
    /// Time taken, milliseconds.
    pub ms: u64,
}

/// One tenant's cold tier on a node.
pub struct ColdTier {
    tenant: String,
    origin: Arc<dyn SegmentStore>,
    key: Option<DataKey>,
    opts: ColdOptions,
    namespaces: Mutex<HashMap<String, Arc<Namespace>>>,
    memory: Mutex<Memory>,
    tick: AtomicU64,
    /// Counters.
    pub stats: TierStats,
}

impl std::fmt::Debug for ColdTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColdTier").field("tenant", &self.tenant).finish()
    }
}

fn ns_dir(base: &std::path::Path, tenant: &str, repo: &str) -> PathBuf {
    let h = blake3::hash(repo.as_bytes()).to_hex();
    base.join(tenant).join(&h[..24])
}

impl ColdTier {
    /// A tier over the tenant's objects (`origin`, below encryption). With `key`, segments are
    /// decrypted above the disk cache.
    pub fn new(tenant: &str, origin: Arc<dyn SegmentStore>, key: Option<DataKey>, opts: ColdOptions) -> Self {
        Self {
            tenant: tenant.into(),
            origin,
            key,
            opts,
            namespaces: Mutex::new(HashMap::new()),
            memory: Mutex::new(Memory::default()),
            tick: AtomicU64::new(0),
            stats: TierStats::default(),
        }
    }

    /// The tenant.
    pub fn tenant(&self) -> &str {
        &self.tenant
    }

    fn next_tick(&self) -> u64 {
        self.tick.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn namespace(&self, repo: &str) -> Result<Arc<Namespace>, CasError> {
        let mut m = self.namespaces.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get(repo) {
            n.last_used.store(self.next_tick(), Ordering::Relaxed);
            return Ok(n.clone());
        }
        let dir = ns_dir(&self.opts.dir, &self.tenant, repo);
        let cache = Arc::new(CachedStore::new(
            Shared(self.origin.clone()),
            &dir,
            self.opts.namespace_bytes,
        )?);
        let store: Arc<dyn SegmentStore> = match &self.key {
            Some(k) => Arc::new(EncryptedStore::new(SharedCache(cache.clone()), k.clone())),
            None => Arc::new(SharedCache(cache.clone())),
        };
        let n = Arc::new(Namespace {
            dir,
            cache,
            store,
            last_used: AtomicU64::new(self.next_tick()),
            hot: AtomicBool::new(false),
        });
        m.insert(repo.to_string(), n.clone());
        Ok(n)
    }

    /// The segment store of a repository's namespace (decrypted, cached on disk).
    pub fn store(&self, repo: &str) -> Result<Arc<dyn SegmentStore>, CasError> {
        Ok(self.namespace(repo)?.store.clone())
    }

    /// Marks a repository hot (evicted last) or not.
    pub fn set_hot(&self, repo: &str, hot: bool) -> Result<(), CasError> {
        self.namespace(repo)?.hot.store(hot, Ordering::Relaxed);
        Ok(())
    }

    /// Whether a segment is on this node's disk or in its memory.
    pub fn is_local(&self, repo: &str, key: &SegmentKey) -> bool {
        if self
            .memory
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .contains_key(key)
        {
            return true;
        }
        let m = self.namespaces.lock().unwrap_or_else(|e| e.into_inner());
        m.get(repo).is_some_and(|n| n.cache.is_cached(key))
    }

    /// A decoded object: from memory, else the namespace's disk, else object storage.
    pub fn load<T: DeserializeOwned + Send + Sync + 'static>(
        &self,
        repo: &str,
        key: &SegmentKey,
        prepare: impl FnOnce(T) -> Option<T>,
    ) -> Result<Option<(Arc<T>, Tier)>, CasError> {
        {
            let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let tick = self.next_tick();
            if let Some(e) = mem.entries.get_mut(key)
                && let Ok(v) = e.value.clone().downcast::<T>()
            {
                e.tick = tick;
                self.stats.memory.fetch_add(1, Ordering::Relaxed);
                return Ok(Some((v, Tier::Memory)));
            }
        }
        let ns = self.namespace(repo)?;
        let tier = if ns.cache.is_cached(key) {
            Tier::Disk
        } else {
            Tier::Origin
        };
        let Some(raw) = ns.store.get_raw(key)? else {
            return Ok(None);
        };
        match tier {
            Tier::Origin => {
                self.stats.origin.fetch_add(1, Ordering::Relaxed);
                self.stats
                    .origin_bytes
                    .fetch_add(raw.len() as u64, Ordering::Relaxed);
                self.enforce_disk();
            }
            _ => {
                self.stats.disk.fetch_add(1, Ordering::Relaxed);
            }
        }
        let Some(v) = prepare(cerag_cas::decode::<T>(&raw)?) else {
            return Ok(None);
        };
        let v = Arc::new(v);
        // Decoded structures are larger than their compressed form; 4x is a conservative estimate.
        self.remember(repo, key, v.clone(), raw.len() as u64 * 4);
        Ok(Some((v, tier)))
    }

    /// A lexical shard.
    pub fn shard(
        &self,
        repo: &str,
        key: &SegmentKey,
    ) -> Result<Option<(Arc<cerag_lexical::Shard>, Tier)>, CasError> {
        self.load(repo, key, Some)
    }

    /// A generation's link table, if it has a current one.
    pub fn graph(
        &self,
        repo: &str,
        rec: &GenerationRecord,
    ) -> Result<Option<(Arc<cerag_link::LinkTable>, Tier)>, CasError> {
        let Some(key) = rec
            .indexes
            .get(cerag_catalog::graph::GRAPH_INDEX)
            .and_then(|v| v.first())
            .and_then(|h| SegmentKey::from_hex(h))
        else {
            return Ok(None);
        };
        match self.load(repo, &key, |t: cerag_link::LinkTable| {
            (t.version == cerag_link::table::TABLE_VERSION).then(|| t.with_index())
        }) {
            Err(CasError::Codec(_)) => Ok(None),
            r => r,
        }
    }

    fn remember(&self, repo: &str, key: &SegmentKey, value: Arc<dyn Any + Send + Sync>, bytes: u64) {
        let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        if bytes > self.opts.memory_bytes {
            return;
        }
        let tick = self.next_tick();
        if let Some(old) = mem.entries.insert(
            *key,
            Entry {
                value,
                bytes,
                tick,
                repo: repo.to_string(),
            },
        ) {
            mem.bytes -= old.bytes;
        }
        mem.bytes += bytes;
        if mem.bytes <= self.opts.memory_bytes {
            return;
        }
        let hot: std::collections::HashSet<String> = self
            .namespaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, n)| n.hot.load(Ordering::Relaxed))
            .map(|(r, _)| r.clone())
            .collect();
        // Cold repositories' objects first, then hot ones, least recently used first.
        let mut order: Vec<(bool, u64, SegmentKey)> = mem
            .entries
            .iter()
            .map(|(k, e)| (hot.contains(&e.repo), e.tick, *k))
            .collect();
        order.sort();
        for (_, _, k) in order {
            if mem.bytes <= self.opts.memory_bytes {
                break;
            }
            if let Some(e) = mem.entries.remove(&k) {
                mem.bytes -= e.bytes;
                self.stats.evicted_objects.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Bytes held on disk across namespaces.
    pub fn disk_bytes(&self) -> u64 {
        self.namespaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|n| n.cache.size())
            .sum()
    }

    /// Bytes held in memory (estimated).
    pub fn memory_bytes(&self) -> u64 {
        self.memory.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }

    /// Evicts whole namespaces, cold before hot and least recently used first, until the disk budget
    /// holds.
    pub fn enforce_disk(&self) {
        let mut m = self.namespaces.lock().unwrap_or_else(|e| e.into_inner());
        let mut total: u64 = m.values().map(|n| n.cache.size()).sum();
        if total <= self.opts.disk_bytes {
            return;
        }
        let mut order: Vec<(bool, u64, String)> = m
            .iter()
            .map(|(r, n)| {
                (
                    n.hot.load(Ordering::Relaxed),
                    n.last_used.load(Ordering::Relaxed),
                    r.clone(),
                )
            })
            .collect();
        order.sort();
        let mut dropped = Vec::new();
        // Never the most recently used namespace: it holds the read in progress.
        for (_, _, repo) in order.iter().take(order.len().saturating_sub(1)) {
            if total <= self.opts.disk_bytes {
                break;
            }
            if let Some(n) = m.remove(repo) {
                total -= n.cache.size().min(total);
                let _ = std::fs::remove_dir_all(&n.dir);
                self.stats.evicted_namespaces.fetch_add(1, Ordering::Relaxed);
                dropped.push(repo.clone());
            }
        }
        drop(m);
        if !dropped.is_empty() {
            let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            let gone: Vec<SegmentKey> = mem
                .entries
                .iter()
                .filter(|(_, e)| dropped.contains(&e.repo))
                .map(|(k, _)| *k)
                .collect();
            for k in gone {
                if let Some(e) = mem.entries.remove(&k) {
                    mem.bytes -= e.bytes;
                }
            }
        }
    }

    /// Namespaces held, most recently used first.
    pub fn namespaces(&self) -> Vec<NamespaceInfo> {
        let m = self.namespaces.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<(u64, NamespaceInfo)> = m
            .iter()
            .map(|(r, n)| {
                (
                    n.last_used.load(Ordering::Relaxed),
                    NamespaceInfo {
                        repo: r.clone(),
                        bytes: n.cache.size(),
                        hot: n.hot.load(Ordering::Relaxed),
                    },
                )
            })
            .collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.0));
        v.into_iter().map(|(_, i)| i).collect()
    }

    /// Drops a repository's namespace: its directory and its objects in memory.
    pub fn drop_namespace(&self, repo: &str) {
        let n = self
            .namespaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(repo);
        if let Some(n) = n {
            let _ = std::fs::remove_dir_all(&n.dir);
        }
        let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        let gone: Vec<SegmentKey> = mem
            .entries
            .iter()
            .filter(|(_, e)| e.repo == repo)
            .map(|(k, _)| *k)
            .collect();
        for k in gone {
            if let Some(e) = mem.entries.remove(&k) {
                mem.bytes -= e.bytes;
            }
        }
    }

    /// Clears memory (disk namespaces stay): a node restart, or tests measuring the disk level.
    pub fn clear_memory(&self) {
        let mut mem = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        mem.entries.clear();
        mem.bytes = 0;
    }

    /// Loads a generation's lexical shards and link table onto local disk, in parallel, and into memory
    /// when `memory` (INC-080: before the first query of a pull request or a run).
    pub fn prewarm(&self, rec: &GenerationRecord, memory: bool) -> Result<Prewarmed, CasError> {
        let started = Instant::now();
        let ns = self.namespace(&rec.repo)?;
        let mut keys: Vec<SegmentKey> = rec
            .indexes
            .get("lexical")
            .into_iter()
            .flatten()
            .filter_map(|h| SegmentKey::from_hex(h))
            .collect();
        let graph = rec
            .indexes
            .get(cerag_catalog::graph::GRAPH_INDEX)
            .and_then(|v| v.first())
            .and_then(|h| SegmentKey::from_hex(h));
        keys.extend(graph);
        let fetched = AtomicU64::new(0);
        let failed: Mutex<Option<CasError>> = Mutex::new(None);
        let next = AtomicU64::new(0);
        let threads = self.opts.prewarm_threads.clamp(1, 32).min(keys.len().max(1));
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed) as usize;
                        let Some(k) = keys.get(i) else { break };
                        let r = if memory {
                            if Some(*k) == graph {
                                self.graph(&rec.repo, rec).map(|_| ())
                            } else {
                                self.shard(&rec.repo, k).map(|_| ())
                            }
                        } else if ns.cache.is_cached(k) {
                            Ok(())
                        } else {
                            let r = ns.cache.get_raw(k).map(|_| ());
                            self.stats.origin.fetch_add(1, Ordering::Relaxed);
                            fetched.fetch_add(1, Ordering::Relaxed);
                            r
                        };
                        if let Err(e) = r {
                            *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                            break;
                        }
                    }
                });
            }
        });
        if let Some(e) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Err(e);
        }
        self.enforce_disk();
        Ok(Prewarmed {
            segments: keys.len(),
            fetched: fetched.load(Ordering::Relaxed) as usize,
            ms: started.elapsed().as_millis() as u64,
        })
    }
}

/// A shared cached store as a [`SegmentStore`].
#[derive(Clone)]
struct SharedCache(Arc<CachedStore<Shared>>);

impl SegmentStore for SharedCache {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>, CasError> {
        self.0.get_raw(key)
    }
    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.0.put_raw(key, object)
    }
    fn contains(&self, key: &SegmentKey) -> Result<bool, CasError> {
        self.0.contains(key)
    }
    fn list(&self) -> Result<Vec<(SegmentKey, std::time::SystemTime)>, CasError> {
        self.0.list()
    }
    fn delete(&self, key: &SegmentKey) -> Result<(), CasError> {
        self.0.delete(key)
    }
}

/// An object store with added latency per read: a stand-in for object storage's first-byte time in
/// load tests.
pub struct Latency<S> {
    /// The store.
    pub inner: S,
    /// Added to each read.
    pub per_read: Duration,
    /// Added per MiB read.
    pub per_mib: Duration,
}

impl<S: SegmentStore> SegmentStore for Latency<S> {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>, CasError> {
        let r = self.inner.get_raw(key)?;
        let mib = r.as_ref().map_or(0.0, |b| b.len() as f64 / (1 << 20) as f64);
        std::thread::sleep(self.per_read + self.per_mib.mul_f64(mib));
        Ok(r)
    }
    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.inner.put_raw(key, object)
    }
    fn contains(&self, key: &SegmentKey) -> Result<bool, CasError> {
        self.inner.contains(key)
    }
    fn list(&self) -> Result<Vec<(SegmentKey, std::time::SystemTime)>, CasError> {
        self.inner.list()
    }
    fn delete(&self, key: &SegmentKey) -> Result<(), CasError> {
        self.inner.delete(key)
    }
}
