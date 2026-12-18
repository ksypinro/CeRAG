//! A local cache in front of object storage, for query nodes (BP-22).
//!
//! Objects read from the origin are kept on local disk (NVMe on query nodes) under
//! `<dir>/<hh>/<key>`, each prefixed with the BLAKE3 hash of its bytes. Every cache read is verified
//! against that hash; a damaged entry is dropped and read again from the origin. Writes go to the
//! origin first, then to the cache. The cache holds whatever the origin holds: under
//! [`crate::crypt::EncryptedStore`] that is ciphertext, so cached data stays encrypted at rest.
//!
//! Size is bounded: when the cache holds more than its limit, the least recently read entries (by
//! access time recorded in the file's modification time) are evicted.

use cerag_cas::{CasError, SegmentKey, SegmentStore};

fn ioe(e: std::io::Error) -> CasError {
    CasError::Io(e.to_string())
}
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// Cache counters.
#[derive(Debug, Default)]
pub struct CacheStats {
    /// Reads served from the cache.
    pub hits: AtomicU64,
    /// Reads served from the origin.
    pub misses: AtomicU64,
    /// Cache entries that failed verification and were refetched.
    pub corrupt: AtomicU64,
    /// Entries evicted.
    pub evicted: AtomicU64,
}

/// A store with a verified local cache.
#[derive(Debug)]
pub struct CachedStore<S> {
    origin: S,
    dir: PathBuf,
    limit: u64,
    /// Bytes held, kept in memory so writes do not walk the directory; eviction rescans when the
    /// count passes the limit.
    bytes: std::sync::atomic::AtomicU64,
    /// Counters.
    pub stats: CacheStats,
}

impl<S: SegmentStore> CachedStore<S> {
    /// Caches `origin` in `dir`, up to `limit` bytes.
    pub fn new(origin: S, dir: impl Into<PathBuf>, limit: u64) -> Result<Self, CasError> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(ioe)?;
        let me = Self {
            origin,
            dir,
            limit,
            bytes: Default::default(),
            stats: CacheStats::default(),
        };
        let held: u64 = me.entries().iter().map(|e| e.1).sum();
        me.bytes.store(held, Ordering::Relaxed);
        Ok(me)
    }

    /// The origin.
    pub fn origin(&self) -> &S {
        &self.origin
    }

    fn path(&self, key: &SegmentKey) -> PathBuf {
        let h = key.to_hex();
        self.dir.join(&h[..2]).join(h)
    }

    fn read_cached(&self, key: &SegmentKey) -> Option<Vec<u8>> {
        let path = self.path(key);
        let bytes = std::fs::read(&path).ok()?;
        if bytes.len() >= 32 && blake3::hash(&bytes[32..]).as_bytes() == &bytes[..32] {
            // Record the access for eviction.
            let _ = std::fs::File::options()
                .append(true)
                .open(&path)
                .and_then(|f| f.set_modified(SystemTime::now()));
            return Some(bytes[32..].to_vec());
        }
        self.stats.corrupt.fetch_add(1, Ordering::Relaxed);
        self.remove(&path);
        None
    }

    fn write_cached(&self, key: &SegmentKey, bytes: &[u8]) -> Result<(), CasError> {
        let path = self.path(key);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(ioe)?;
        }
        // Unique per write: threads of one process may cache the same object at once (BP-55 found two
        // sharing a name, so one rename failed after the other had moved the file).
        static WRITES: AtomicU64 = AtomicU64::new(0);
        let tmp = path.with_extension(format!(
            "tmp{}-{}",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ));
        let mut out = Vec::with_capacity(bytes.len() + 32);
        out.extend_from_slice(blake3::hash(bytes).as_bytes());
        out.extend_from_slice(bytes);
        let replaced = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        std::fs::write(&tmp, &out).map_err(ioe)?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(ioe(e));
        }
        self.bytes.fetch_add(out.len() as u64, Ordering::Relaxed);
        self.bytes.fetch_sub(
            replaced.min(self.bytes.load(Ordering::Relaxed)),
            Ordering::Relaxed,
        );
        Ok(())
    }

    /// Removes a cache file, keeping the byte count.
    fn remove(&self, path: &std::path::Path) {
        if let Ok(m) = std::fs::metadata(path)
            && std::fs::remove_file(path).is_ok()
        {
            let n = m.len().min(self.bytes.load(Ordering::Relaxed));
            self.bytes.fetch_sub(n, Ordering::Relaxed);
        }
    }

    /// Whether `key` is held on local disk (it may still fail verification when read).
    pub fn is_cached(&self, key: &SegmentKey) -> bool {
        self.path(key).is_file()
    }

    /// Bytes the cache holds.
    pub fn size(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    fn entries(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut v = Vec::new();
        for d in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                // A temporary file is another write in flight, not a cache entry.
                if f.file_name().to_string_lossy().contains(".tmp") {
                    continue;
                }
                if let Ok(m) = f.metadata()
                    && m.is_file()
                {
                    v.push((f.path(), m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
                }
            }
        }
        v
    }

    /// Evicts the least recently used entries until the cache is within its limit.
    pub fn evict(&self) {
        if self.bytes.load(Ordering::Relaxed) <= self.limit {
            return;
        }
        let mut entries = self.entries();
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        self.bytes.store(total, Ordering::Relaxed);
        if total <= self.limit {
            return;
        }
        entries.sort_by_key(|e| e.2);
        for (p, len, _) in entries {
            if total <= self.limit {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total -= len;
                self.bytes
                    .fetch_sub(len.min(self.bytes.load(Ordering::Relaxed)), Ordering::Relaxed);
                self.stats.evicted.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

impl<S: SegmentStore> SegmentStore for CachedStore<S> {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>, CasError> {
        if let Some(b) = self.read_cached(key) {
            self.stats.hits.fetch_add(1, Ordering::Relaxed);
            cerag_telemetry::recorder::count("cache.segments", &[("result", "hit")], 1);
            return Ok(Some(b));
        }
        self.stats.misses.fetch_add(1, Ordering::Relaxed);
        cerag_telemetry::recorder::count("cache.segments", &[("result", "miss")], 1);
        let got = self.origin.get_raw(key)?;
        if let Some(b) = &got {
            // The object is in hand: failing to cache it (a full disk, say) must not fail the read.
            if self.write_cached(key, b).is_err() {
                cerag_telemetry::recorder::count("cache.segments", &[("result", "write_failed")], 1);
            }
            self.evict();
        }
        Ok(got)
    }

    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.origin.put_raw(key, object)?;
        self.write_cached(key, object)?;
        self.evict();
        Ok(())
    }

    fn replace_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.origin.replace_raw(key, object)?;
        self.write_cached(key, object)?;
        self.evict();
        Ok(())
    }

    fn contains(&self, key: &SegmentKey) -> Result<bool, CasError> {
        if self.path(key).is_file() {
            return Ok(true);
        }
        self.origin.contains(key)
    }

    fn list(&self) -> Result<Vec<(SegmentKey, SystemTime)>, CasError> {
        self.origin.list()
    }

    fn size(&self, key: &SegmentKey) -> Result<Option<u64>, CasError> {
        self.origin.size(key)
    }

    fn delete(&self, key: &SegmentKey) -> Result<(), CasError> {
        self.remove(&self.path(key));
        self.origin.delete(key)
    }

    fn flush(&self) -> Result<(), CasError> {
        self.origin.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_cas::MemoryStore;

    #[test]
    fn threads_reading_the_same_uncached_objects_at_once_all_succeed() {
        let dir = tempfile::tempdir().unwrap();
        let origin = MemoryStore::default();
        let keys: Vec<SegmentKey> = (0..32u32)
            .map(|i| {
                let k = SegmentKey::of_content("t", &i.to_le_bytes());
                let mut noise = vec![0u8; 4_000];
                blake3::Hasher::new()
                    .update(&i.to_le_bytes())
                    .finalize_xof()
                    .fill(&mut noise);
                origin.put(&k, &noise).unwrap();
                k
            })
            .collect();
        // A limit below the working set, so eviction runs while others write.
        let c = CachedStore::new(origin, dir.path(), 40_000).unwrap();
        std::thread::scope(|s| {
            for _ in 0..16 {
                s.spawn(|| {
                    for _ in 0..20 {
                        for k in &keys {
                            assert!(c.get_raw(k).unwrap().is_some());
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn reads_are_cached_verified_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let c = CachedStore::new(MemoryStore::default(), dir.path(), 10_000).unwrap();
        let k = SegmentKey::of_content("t", b"x");
        c.put(&k, &vec![7u8; 100]).unwrap();
        // Served from the cache, not the origin.
        c.origin().delete(&k).unwrap();
        assert_eq!(c.get::<Vec<u8>>(&k).unwrap(), Some(vec![7u8; 100]));
        assert_eq!(c.stats.hits.load(Ordering::Relaxed), 1);
        // A damaged cache entry is dropped and refetched from the origin.
        c.origin().put(&k, &vec![7u8; 100]).unwrap();
        let p = c.path(&k);
        let mut b = std::fs::read(&p).unwrap();
        let n = b.len() - 1;
        b[n] ^= 0xff;
        std::fs::write(&p, &b).unwrap();
        assert_eq!(c.get::<Vec<u8>>(&k).unwrap(), Some(vec![7u8; 100]));
        assert_eq!(c.stats.corrupt.load(Ordering::Relaxed), 1);
        assert_eq!(c.stats.misses.load(Ordering::Relaxed), 1);
        // The limit holds (objects are compressed, so the payloads are incompressible bytes).
        for i in 0..50u32 {
            let mut noise = vec![0u8; 1_000];
            blake3::Hasher::new()
                .update(&i.to_le_bytes())
                .finalize_xof()
                .fill(&mut noise);
            c.put(&SegmentKey::of_content("t", &i.to_le_bytes()), &noise)
                .unwrap();
        }
        assert!(c.size() <= 10_000, "{}", c.size());
        assert!(c.stats.evicted.load(Ordering::Relaxed) > 0);
    }
}
