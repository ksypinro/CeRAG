//! Content-addressed segment store (BP-06, ING-002).
//!
//! Everything derived from code is stored under a key computed from what it was derived from. Writes are
//! idempotent and atomic; reads verify a checksum. Two commits, branches, forks or developers that share a
//! blob share its segments.
//!
//! Object format (ADR 0012): magic `CRSG`, format version (u16 LE), codec (u8), BLAKE3 of the
//! uncompressed payload (32 bytes), uncompressed length (u64 LE), compressed payload.

use serde::{Serialize, de::DeserializeOwned};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const MAGIC: &[u8; 4] = b"CRSG";
const FORMAT_VERSION: u16 = 1;
const CODEC_ZSTD: u8 = 1;
const HEADER_LEN: usize = 4 + 2 + 1 + 32 + 8;
const ZSTD_LEVEL: i32 = 3;

/// A 32-byte content key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct SegmentKey(pub [u8; 32]);

impl SegmentKey {
    /// The key of a per-file segment (ING-002): a function of the blob, how its path is classified,
    /// which extractor produced it and with which configuration. Fields are length-prefixed so no two
    /// different inputs produce the same byte string.
    pub fn derive(
        blob_oid: &str,
        path_class: &str,
        extractor_id: &str,
        extractor_version: u32,
        config_hash: &str,
    ) -> Self {
        let mut h = blake3::Hasher::new_derive_key("cerag segment key v1");
        for field in [
            blob_oid.as_bytes(),
            path_class.as_bytes(),
            extractor_id.as_bytes(),
            config_hash.as_bytes(),
        ] {
            h.update(&(field.len() as u64).to_le_bytes());
            h.update(field);
        }
        h.update(&extractor_version.to_le_bytes());
        Self(*h.finalize().as_bytes())
    }

    /// A key for content-addressed data identified by its own bytes, within a named domain (for
    /// example manifest nodes). Different domains never collide.
    pub fn of_content(domain: &str, bytes: &[u8]) -> Self {
        let mut h = blake3::Hasher::new_derive_key(domain);
        h.update(bytes);
        Self(*h.finalize().as_bytes())
    }

    /// Lowercase hex.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Parses 64 hex characters.
    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
        }
        Some(Self(out))
    }
}

impl fmt::Debug for SegmentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SegmentKey({})", &self.to_hex()[..16])
    }
}

impl fmt::Display for SegmentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// A storage failure.
#[derive(Debug)]
pub enum CasError {
    /// An I/O error.
    Io(String),
    /// The object exists but is damaged: bad magic, unknown version or checksum mismatch.
    Corrupt(String),
    /// The payload could not be encoded or decoded.
    Codec(String),
}

impl fmt::Display for CasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CasError::Io(m) => write!(f, "segment store I/O: {m}"),
            CasError::Corrupt(m) => write!(f, "corrupt segment: {m}"),
            CasError::Codec(m) => write!(f, "segment codec: {m}"),
        }
    }
}

impl std::error::Error for CasError {}

type Result<T> = std::result::Result<T, CasError>;

/// Wraps a payload in the object format.
pub fn seal(payload: &[u8]) -> Result<Vec<u8>> {
    let compressed = zstd::bulk::compress(payload, ZSTD_LEVEL).map_err(|e| CasError::Codec(e.to_string()))?;
    let mut out = Vec::with_capacity(HEADER_LEN + compressed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.push(CODEC_ZSTD);
    out.extend_from_slice(blake3::hash(payload).as_bytes());
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&compressed);
    Ok(out)
}

/// Unwraps and verifies an object.
pub fn open(object: &[u8]) -> Result<Vec<u8>> {
    if object.len() < HEADER_LEN || &object[..4] != MAGIC {
        return Err(CasError::Corrupt("bad magic or truncated header".into()));
    }
    let version = u16::from_le_bytes([object[4], object[5]]);
    if version != FORMAT_VERSION {
        return Err(CasError::Corrupt(format!("unknown format version {version}")));
    }
    if object[6] != CODEC_ZSTD {
        return Err(CasError::Corrupt(format!("unknown codec {}", object[6])));
    }
    let checksum = &object[7..39];
    let len = u64::from_le_bytes(object[39..47].try_into().expect("8 bytes")) as usize;
    let payload =
        zstd::bulk::decompress(&object[HEADER_LEN..], len).map_err(|e| CasError::Corrupt(e.to_string()))?;
    if payload.len() != len || blake3::hash(&payload).as_bytes() != checksum {
        return Err(CasError::Corrupt("checksum mismatch".into()));
    }
    Ok(payload)
}

/// The canonical (uncompressed) encoding of a value, for hashing.
pub fn payload<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    postcard::to_stdvec(value).map_err(|e| CasError::Codec(e.to_string()))
}

/// Encodes a value as a sealed object.
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    seal(&postcard::to_stdvec(value).map_err(|e| CasError::Codec(e.to_string()))?)
}

/// Decodes a sealed object.
pub fn decode<T: DeserializeOwned>(object: &[u8]) -> Result<T> {
    postcard::from_bytes(&open(object)?).map_err(|e| CasError::Codec(e.to_string()))
}

/// A content-addressed store. Writes are idempotent: writing an existing key is a no-op.
pub trait SegmentStore: Send + Sync {
    /// The raw sealed object, if present.
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>>;
    /// Stores a sealed object.
    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<()>;
    /// Whether the key is present.
    fn contains(&self, key: &SegmentKey) -> Result<bool>;
    /// Every key with the time it was written, for garbage collection.
    fn list(&self) -> Result<Vec<(SegmentKey, SystemTime)>>;
    /// Removes a key. Removing a missing key is not an error.
    fn delete(&self, key: &SegmentKey) -> Result<()>;
    /// The stored size of an object in bytes, if present (storage attribution, BP-27). The default reads
    /// it; stores that can ask cheaply override it.
    fn size(&self, key: &SegmentKey) -> Result<Option<u64>> {
        Ok(self.get_raw(key)?.map(|b| b.len() as u64))
    }
    /// Makes every write so far durable. Call before publishing anything that refers to them.
    fn flush(&self) -> Result<()> {
        Ok(())
    }

    /// Replaces the object under a key whose bytes change while the content they hold does not:
    /// re-encryption under a rotated key (BP-22). Never for new content, which is immutable. The
    /// default deletes, then writes; stores that can replace in one step override it.
    fn replace_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<()> {
        self.delete(key)?;
        self.put_raw(key, object)
    }

    /// Stores a value under `key`.
    fn put<T: Serialize>(&self, key: &SegmentKey, value: &T) -> Result<()>
    where
        Self: Sized,
    {
        if self.contains(key)? {
            return Ok(());
        }
        self.put_raw(key, &encode(value)?)
    }

    /// Reads and verifies a value.
    fn get<T: DeserializeOwned>(&self, key: &SegmentKey) -> Result<Option<T>>
    where
        Self: Sized,
    {
        self.get_raw(key)?.map(|o| decode(&o)).transpose()
    }
}

/// A store in a local directory: `<root>/<2 hex>/<2 hex>/<64 hex>`.
///
/// Durability is batched (BP-12). A write lands in a temporary file in its final directory and is
/// readable at once from this handle; [`SegmentStore::flush`] then syncs every pending file, renames each
/// into place and syncs the directories. An object therefore only appears under its key once its bytes
/// are on disk, so a crash can lose unpublished writes but never leave a torn object under a valid key.
/// One flush per generation replaces one full-disk sync per object, which on macOS (`F_FULLFSYNC`)
/// dominated indexing time.
#[derive(Debug, Clone)]
pub struct LocalStore {
    root: PathBuf,
    pending: std::sync::Arc<Pending>,
}

/// Writes not yet flushed: key to temporary file. Flushed best-effort when the last handle drops.
#[derive(Debug, Default)]
struct Pending(Mutex<std::collections::HashMap<SegmentKey, PathBuf>>);

impl Drop for Pending {
    fn drop(&mut self) {
        let map = std::mem::take(self.0.get_mut().unwrap_or_else(|e| e.into_inner()));
        let _ = flush_entries(map.into_iter().collect());
    }
}

impl LocalStore {
    /// Opens (creating if needed) a store at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|e| CasError::Io(e.to_string()))?;
        Ok(Self {
            root,
            pending: Default::default(),
        })
    }

    fn path(&self, key: &SegmentKey) -> PathBuf {
        let h = key.to_hex();
        self.root.join(&h[0..2]).join(&h[2..4]).join(h)
    }

    /// The store's root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<SegmentKey, PathBuf>> {
        self.pending.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Number of writes waiting for [`SegmentStore::flush`].
    pub fn pending_writes(&self) -> usize {
        self.pending().len()
    }
}

fn io(e: std::io::Error) -> CasError {
    CasError::Io(e.to_string())
}

/// The final path of a pending temporary file: `.tmp-<hex>-<pid>-<n>` becomes `<hex>`.
fn final_path(tmp: &Path) -> Option<PathBuf> {
    let name = tmp.file_name()?.to_str()?;
    let hex = name.strip_prefix(".tmp-")?.split('-').next()?;
    Some(tmp.with_file_name(hex))
}

/// Syncs, renames into place, then syncs the directories touched. Files are synced in parallel.
fn flush_entries(entries: Vec<(SegmentKey, PathBuf)>) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let chunk = entries.len().div_ceil(threads);
    let results: Vec<std::io::Result<()>> = std::thread::scope(|s| {
        let handles: Vec<_> = entries
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || -> std::io::Result<()> {
                    for (_, tmp) in part {
                        let f = fs::File::open(tmp)?;
                        // A plain fsync: on macOS one F_FULLFSYNC below flushes the drive cache for all.
                        rustix::fs::fsync(&f).map_err(std::io::Error::from)?;
                    }
                    Ok(())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(std::io::Error::other("sync thread panicked")))
            })
            .collect()
    });
    for r in results {
        r.map_err(io)?;
    }
    let mut dirs = std::collections::BTreeSet::new();
    for (_, tmp) in &entries {
        let Some(dest) = final_path(tmp) else {
            continue;
        };
        if dest.exists() {
            let _ = fs::remove_file(tmp);
        } else {
            fs::rename(tmp, &dest).map_err(io)?;
        }
        if let Some(d) = dest.parent() {
            dirs.insert(d.to_path_buf());
        }
    }
    let mut last = None;
    for d in &dirs {
        let f = fs::File::open(d).map_err(io)?;
        rustix::fs::fsync(&f).map_err(|e| io(e.into()))?;
        last = Some(f);
    }
    #[cfg(target_vendor = "apple")]
    if let Some(f) = last {
        rustix::fs::fcntl_fullfsync(&f).map_err(|e| io(e.into()))?;
    }
    #[cfg(not(target_vendor = "apple"))]
    drop(last);
    Ok(())
}

impl SegmentStore for LocalStore {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>> {
        let path = match self.pending().get(key) {
            Some(tmp) => tmp.clone(),
            None => self.path(key),
        };
        match fs::read(&path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Flushed by another handle between the lookup and the read.
                match fs::read(self.path(key)) {
                    Ok(b) => Ok(Some(b)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(io(e)),
                }
            }
            Err(e) => Err(io(e)),
        }
    }

    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<()> {
        let path = self.path(key);
        if path.exists() || self.pending().contains_key(key) {
            return Ok(());
        }
        let dir = path.parent().expect("has parent");
        fs::create_dir_all(dir).map_err(io)?;
        // A temporary file in the final directory, unique per write (several handles in one process may
        // write the same key); renamed into place by `flush`.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dir.join(format!(".tmp-{}-{}-{n}", key.to_hex(), std::process::id()));
        let write = || -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(object)
        };
        if let Err(e) = write() {
            let _ = fs::remove_file(&tmp);
            return Err(io(e));
        }
        self.pending().insert(*key, tmp);
        Ok(())
    }

    fn contains(&self, key: &SegmentKey) -> Result<bool> {
        Ok(self.pending().contains_key(key) || self.path(key).exists())
    }

    fn list(&self) -> Result<Vec<(SegmentKey, SystemTime)>> {
        // Pending writes count as written now, so a grace period protects them from collection.
        let mut out: Vec<(SegmentKey, SystemTime)> =
            self.pending().keys().map(|k| (*k, SystemTime::now())).collect();
        for a in fs::read_dir(&self.root).map_err(io)? {
            let a = a.map_err(io)?.path();
            if !a.is_dir() {
                continue;
            }
            for b in fs::read_dir(&a).map_err(io)? {
                let b = b.map_err(io)?.path();
                if !b.is_dir() {
                    continue;
                }
                for f in fs::read_dir(&b).map_err(io)? {
                    let f = f.map_err(io)?;
                    if let Some(key) = f.file_name().to_str().and_then(SegmentKey::from_hex) {
                        let modified = f.metadata().and_then(|m| m.modified()).map_err(io)?;
                        out.push((key, modified));
                    }
                }
            }
        }
        out.sort();
        out.dedup_by_key(|(k, _)| *k);
        Ok(out)
    }

    fn delete(&self, key: &SegmentKey) -> Result<()> {
        if let Some(tmp) = self.pending().remove(key) {
            let _ = fs::remove_file(tmp);
        }
        match fs::remove_file(self.path(key)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }
    }

    fn flush(&self) -> Result<()> {
        let entries: Vec<(SegmentKey, PathBuf)> = self.pending().drain().collect();
        flush_entries(entries)
    }
}

/// An in-memory store for tests.
#[derive(Debug, Default)]
pub struct MemoryStore {
    objects: Mutex<std::collections::BTreeMap<SegmentKey, (Vec<u8>, SystemTime)>>,
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces an object's bytes, for corruption tests.
    pub fn tamper(&self, key: &SegmentKey, bytes: Vec<u8>) {
        if let Some(v) = self
            .objects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(key)
        {
            v.0 = bytes;
        }
    }
}

impl SegmentStore for MemoryStore {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>> {
        Ok(self
            .objects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .map(|v| v.0.clone()))
    }
    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<()> {
        self.objects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(*key)
            .or_insert_with(|| (object.to_vec(), SystemTime::now()));
        Ok(())
    }
    fn replace_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<()> {
        self.objects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(*key, (object.to_vec(), SystemTime::now()));
        Ok(())
    }
    fn contains(&self, key: &SegmentKey) -> Result<bool> {
        Ok(self
            .objects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(key))
    }
    fn list(&self) -> Result<Vec<(SegmentKey, SystemTime)>> {
        Ok(self
            .objects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (*k, v.1))
            .collect())
    }
    fn delete(&self, key: &SegmentKey) -> Result<()> {
        self.objects.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_stable_and_separate_fields() {
        let a = SegmentKey::derive("abc", "source", "ts-syntax", 1, "cfg");
        assert_eq!(a, SegmentKey::derive("abc", "source", "ts-syntax", 1, "cfg"));
        assert_ne!(a, SegmentKey::derive("abc", "source", "ts-syntax", 2, "cfg"));
        // Field boundaries matter: "ab"+"csource" must differ from "abc"+"source".
        assert_ne!(a, SegmentKey::derive("ab", "csource", "ts-syntax", 1, "cfg"));
        assert_ne!(
            SegmentKey::of_content("d1", b"x"),
            SegmentKey::of_content("d2", b"x")
        );
        assert_eq!(SegmentKey::from_hex(&a.to_hex()), Some(a));
        assert_eq!(SegmentKey::from_hex("zz"), None);
    }

    #[test]
    fn seal_open_round_trip_and_corruption() {
        let obj = seal(b"hello hello hello").unwrap();
        assert_eq!(open(&obj).unwrap(), b"hello hello hello");
        let mut bad = obj.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0xff;
        assert!(matches!(open(&bad), Err(CasError::Corrupt(_))));
        let mut wrong_version = obj.clone();
        wrong_version[4] = 9;
        assert!(matches!(open(&wrong_version), Err(CasError::Corrupt(_))));
        assert!(matches!(open(b"nope"), Err(CasError::Corrupt(_))));
    }

    fn exercise(store: &impl SegmentStore) {
        let k = SegmentKey::of_content("test", b"v");
        assert_eq!(store.get::<Vec<String>>(&k).unwrap(), None);
        store.put(&k, &vec!["a".to_string(), "b".to_string()]).unwrap();
        store.put(&k, &vec!["ignored".to_string()]).unwrap(); // idempotent: first write wins
        assert_eq!(
            store.get::<Vec<String>>(&k).unwrap(),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(store.list().unwrap().len(), 1);
        store.delete(&k).unwrap();
        store.delete(&k).unwrap();
        assert!(!store.contains(&k).unwrap());
    }

    #[test]
    fn local_and_memory_stores_behave_the_same() {
        exercise(&MemoryStore::new());
        let dir = tempfile::tempdir().unwrap();
        exercise(&LocalStore::open(dir.path()).unwrap());
    }

    #[test]
    fn writes_appear_under_their_key_only_after_flush() {
        let dir = tempfile::tempdir().unwrap();
        let s = LocalStore::open(dir.path()).unwrap();
        let k = SegmentKey::of_content("test", b"durable");
        s.put(&k, &7u64).unwrap();
        assert!(!s.path(&k).exists(), "not under its key before flush");
        assert_eq!(s.get::<u64>(&k).unwrap(), Some(7), "readable from this handle");
        assert!(s.contains(&k).unwrap());
        assert_eq!(s.pending_writes(), 1);
        // Another handle does not see unflushed writes.
        let other = LocalStore::open(dir.path()).unwrap();
        assert_eq!(other.get::<u64>(&k).unwrap(), None);
        s.flush().unwrap();
        assert!(s.path(&k).exists());
        assert_eq!(other.get::<u64>(&k).unwrap(), Some(7));
        assert_eq!(s.pending_writes(), 0);
        // No temporary files remain.
        let tmp = walk(dir.path())
            .into_iter()
            .filter(|p| p.contains(".tmp-"))
            .count();
        assert_eq!(tmp, 0);
    }

    #[test]
    fn handles_in_one_process_can_write_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (
            LocalStore::open(dir.path()).unwrap(),
            LocalStore::open(dir.path()).unwrap(),
        );
        let k = SegmentKey::of_content("test", b"shared");
        a.put(&k, &5u32).unwrap();
        b.put(&k, &5u32).unwrap();
        a.flush().unwrap();
        b.flush().unwrap();
        assert_eq!(
            LocalStore::open(dir.path()).unwrap().get::<u32>(&k).unwrap(),
            Some(5)
        );
        let tmp = walk(dir.path())
            .into_iter()
            .filter(|p| p.contains(".tmp-"))
            .count();
        assert_eq!(tmp, 0);
    }

    #[test]
    fn dropping_the_last_handle_flushes() {
        let dir = tempfile::tempdir().unwrap();
        let k = SegmentKey::of_content("test", b"dropped");
        {
            let s = LocalStore::open(dir.path()).unwrap();
            let clone = s.clone();
            clone.put(&k, &1u8).unwrap();
            drop(clone);
            assert_eq!(s.pending_writes(), 1, "clones share pending writes");
        }
        let s = LocalStore::open(dir.path()).unwrap();
        assert_eq!(s.get::<u8>(&k).unwrap(), Some(1));
    }

    fn walk(d: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p.display().to_string());
            }
        }
        out
    }

    #[test]
    fn local_store_detects_on_disk_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let s = LocalStore::open(dir.path()).unwrap();
        let k = SegmentKey::of_content("test", b"x");
        s.put(&k, &42u64).unwrap();
        s.flush().unwrap();
        let p = s.path(&k);
        let mut bytes = fs::read(&p).unwrap();
        let n = bytes.len();
        bytes[n - 1] ^= 1;
        fs::write(&p, bytes).unwrap();
        assert!(matches!(
            s.get::<u64>(&k),
            Err(CasError::Corrupt(_)) | Err(CasError::Codec(_))
        ));
    }
}
