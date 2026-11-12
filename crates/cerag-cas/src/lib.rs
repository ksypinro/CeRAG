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
#[derive(Debug, Clone)]
pub struct LocalStore {
    root: PathBuf,
}

impl LocalStore {
    /// Opens (creating if needed) a store at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|e| CasError::Io(e.to_string()))?;
        Ok(Self { root })
    }

    fn path(&self, key: &SegmentKey) -> PathBuf {
        let h = key.to_hex();
        self.root.join(&h[0..2]).join(&h[2..4]).join(h)
    }

    /// The store's root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl SegmentStore for LocalStore {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>> {
        match fs::read(self.path(key)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CasError::Io(e.to_string())),
        }
    }

    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<()> {
        let path = self.path(key);
        if path.exists() {
            return Ok(());
        }
        let dir = path.parent().expect("has parent");
        fs::create_dir_all(dir).map_err(|e| CasError::Io(e.to_string()))?;
        // Write to a unique temporary file in the same directory, flush to disk, then rename: readers see
        // either nothing or the whole object.
        let tmp = dir.join(format!(
            ".tmp-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let write = || -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(object)?;
            f.sync_all()?;
            fs::rename(&tmp, &path)
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            CasError::Io(e.to_string())
        })
    }

    fn contains(&self, key: &SegmentKey) -> Result<bool> {
        Ok(self.path(key).exists())
    }

    fn list(&self) -> Result<Vec<(SegmentKey, SystemTime)>> {
        let mut out = Vec::new();
        let io = |e: std::io::Error| CasError::Io(e.to_string());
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
        Ok(out)
    }

    fn delete(&self, key: &SegmentKey) -> Result<()> {
        match fs::remove_file(self.path(key)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CasError::Io(e.to_string())),
        }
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
    fn local_store_detects_on_disk_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let s = LocalStore::open(dir.path()).unwrap();
        let k = SegmentKey::of_content("test", b"x");
        s.put(&k, &42u64).unwrap();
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
