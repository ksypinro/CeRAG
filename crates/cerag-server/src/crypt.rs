//! Per-tenant encryption at rest (BP-22, SEC-061).
//!
//! Each tenant has a 256-bit data key. It is stored only wrapped: encrypted with a key-encryption key
//! (KEK) that a key-management service holds, named by the tenant's `kms_key_ref`. Segments are sealed
//! with ChaCha20-Poly1305 under the data key; the associated data binds each ciphertext to its tenant
//! and object key, so a ciphertext copied to another key or tenant fails to open.
//!
//! [`LocalKms`] keeps KEKs in files (owner-only), for development and tests; a hosted KMS implements
//! [`Kms`] the same way. Customer-managed keys are P2.
//!
//! Object format: `CEK1` · key ID (8 bytes, the first bytes of BLAKE3 of the data key) · nonce
//! (12 bytes) · ciphertext with its 16-byte tag.
//!
//! **Rotation.** A tenant's data keys form a ring: the first is current and seals new segments; older
//! ones still open the segments they sealed, chosen by the key ID in each object.
//! - [`rewrap`] re-wraps the ring under a new KEK (KEK rotation; no segment changes).
//! - [`rotate_data_key`] adds a new current data key.
//! - [`EncryptedStore::reencrypt`] rewrites segments sealed under older keys with the current one.
//! - [`retire_keys`] drops older keys that no segment uses any more.

use cerag_cas::{CasError, SegmentKey, SegmentStore};

fn ioe(e: std::io::Error) -> CasError {
    CasError::Io(e.to_string())
}
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAGIC: &[u8; 4] = b"CEK1";

fn corrupt(s: impl Into<String>) -> CasError {
    CasError::Corrupt(s.into())
}

fn random<const N: usize>() -> Result<[u8; N], CasError> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| corrupt(format!("no randomness: {e}")))?;
    Ok(b)
}

fn seal(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, CasError> {
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    let nonce = random::<12>()?;
    let ct = cipher
        .encrypt(&Nonce::from(nonce), Payload { msg: plain, aad })
        .map_err(|_| corrupt("encryption failed"))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn open(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, CasError> {
    if sealed.len() < 12 + 16 {
        return Err(corrupt("ciphertext too short"));
    }
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    let nonce: [u8; 12] = sealed[..12].try_into().map_err(|_| corrupt("bad nonce"))?;
    cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &sealed[12..],
                aad,
            },
        )
        .map_err(|_| corrupt("ciphertext does not authenticate: wrong key, tenant or object, or damaged"))
}

/// A key-management service: wraps and unwraps data keys under a named KEK.
pub trait Kms: Send + Sync {
    /// Encrypts a data key under the KEK `key_ref`, bound to `context`.
    fn wrap(&self, key_ref: &str, context: &[u8], data_key: &[u8; 32]) -> Result<Vec<u8>, CasError>;
    /// Decrypts a wrapped data key.
    fn unwrap(&self, key_ref: &str, context: &[u8], wrapped: &[u8]) -> Result<[u8; 32], CasError>;
}

/// KEKs in files under a directory: `<dir>/<key_ref>.kek`, 32 random bytes, created on first use with
/// owner-only permissions.
#[derive(Debug, Clone)]
pub struct LocalKms {
    dir: PathBuf,
}

impl LocalKms {
    /// A KMS over `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn kek(&self, key_ref: &str) -> Result<[u8; 32], CasError> {
        if key_ref.is_empty()
            || !key_ref
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        {
            return Err(corrupt(format!("invalid KMS key reference `{key_ref}`")));
        }
        let path = self.dir.join(format!("{key_ref}.kek"));
        match std::fs::read(&path) {
            Ok(b) if b.len() == 32 => {
                let mut k = [0u8; 32];
                k.copy_from_slice(&b);
                Ok(k)
            }
            Ok(_) => Err(corrupt(format!("{} is not a 32-byte key", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(&self.dir).map_err(ioe)?;
                let k = random::<32>()?;
                write_private(&path, &k)?;
                Ok(k)
            }
            Err(e) => Err(ioe(e)),
        }
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), CasError> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(ioe)?;
        f.write_all(bytes).map_err(ioe)?;
        f.sync_all().map_err(ioe)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes).map_err(ioe)?;
        Ok(())
    }
}

impl Kms for LocalKms {
    fn wrap(&self, key_ref: &str, context: &[u8], data_key: &[u8; 32]) -> Result<Vec<u8>, CasError> {
        seal(&self.kek(key_ref)?, context, data_key)
    }

    fn unwrap(&self, key_ref: &str, context: &[u8], wrapped: &[u8]) -> Result<[u8; 32], CasError> {
        let plain = open(&self.kek(key_ref)?, context, wrapped)?;
        plain
            .try_into()
            .map_err(|_| corrupt("a wrapped data key must be 32 bytes"))
    }
}

/// The ID of a data key: the first 8 bytes of its BLAKE3 hash.
pub type KeyId = [u8; 8];

fn key_id(key: &[u8; 32]) -> KeyId {
    let mut id = [0u8; 8];
    id.copy_from_slice(&blake3::hash(key).as_bytes()[..8]);
    id
}

/// The key ID an encrypted object was sealed under.
pub fn sealed_with(bytes: &[u8]) -> Option<KeyId> {
    (bytes.len() >= 12 && &bytes[..4] == MAGIC).then(|| bytes[4..12].try_into().ok())?
}

/// A tenant's data keys, unwrapped in memory: the first is current.
#[derive(Clone)]
pub struct DataKey {
    keys: Vec<([u8; 32], KeyId)>,
    tenant: String,
}

impl std::fmt::Debug for DataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "DataKey(tenant {}, current {:02x?}, {} older)",
            self.tenant,
            self.id(),
            self.keys.len() - 1
        )
    }
}

/// The stored ring: wrapped keys, current first.
#[derive(serde::Serialize, serde::Deserialize)]
struct Ring {
    version: u32,
    keys: Vec<String>,
}

const RING_MAGIC: &[u8] = b"CERAG-KEYRING\n";

fn hexs(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Result<Vec<u8>, CasError> {
    if !s.len().is_multiple_of(2) {
        return Err(corrupt("bad hex in key ring"));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| corrupt("bad hex in key ring")))
        .collect()
}

fn context(tenant: &str) -> String {
    format!("cerag data key v1 · tenant {tenant}")
}

/// The tenant's wrapped keys, current first. A single wrapped key (the first format) is a ring of one.
fn load_ring(store: &dyn WrappedKeys, tenant: &str) -> Result<Option<Vec<Vec<u8>>>, CasError> {
    let Some(bytes) = store.load(tenant)? else {
        return Ok(None);
    };
    match bytes.strip_prefix(RING_MAGIC) {
        Some(json) => {
            let ring: Ring = serde_json::from_slice(json).map_err(|e| corrupt(format!("key ring: {e}")))?;
            if ring.keys.is_empty() {
                return Err(corrupt("empty key ring"));
            }
            Ok(Some(
                ring.keys.iter().map(|k| unhex(k)).collect::<Result<_, _>>()?,
            ))
        }
        None => Ok(Some(vec![bytes])),
    }
}

fn save_ring(store: &dyn WrappedKeys, tenant: &str, wrapped: &[Vec<u8>]) -> Result<(), CasError> {
    let ring = Ring {
        version: 1,
        keys: wrapped.iter().map(|w| hexs(w)).collect(),
    };
    let mut out = RING_MAGIC.to_vec();
    out.extend(serde_json::to_vec(&ring).map_err(|e| corrupt(e.to_string()))?);
    store.save(tenant, &out)
}

fn unwrap_all(
    kms: &dyn Kms,
    key_ref: &str,
    tenant: &str,
    wrapped: &[Vec<u8>],
) -> Result<Vec<[u8; 32]>, CasError> {
    wrapped
        .iter()
        .map(|w| kms.unwrap(key_ref, context(tenant).as_bytes(), w))
        .collect()
}

impl DataKey {
    /// The tenant's data keys, unwrapped with the KEK `key_ref`; on first use, a new key is created
    /// and stored wrapped.
    pub fn load_or_create(
        kms: &dyn Kms,
        key_ref: &str,
        tenant: &str,
        wrapped_store: &dyn WrappedKeys,
    ) -> Result<Self, CasError> {
        let keys = match load_ring(wrapped_store, tenant)? {
            Some(w) => unwrap_all(kms, key_ref, tenant, &w)?,
            None => {
                let k = random::<32>()?;
                save_ring(
                    wrapped_store,
                    tenant,
                    &[kms.wrap(key_ref, context(tenant).as_bytes(), &k)?],
                )?;
                vec![k]
            }
        };
        Ok(Self {
            keys: keys.into_iter().map(|k| (k, key_id(&k))).collect(),
            tenant: tenant.to_string(),
        })
    }

    /// The current key's ID.
    pub fn id(&self) -> KeyId {
        self.keys[0].1
    }

    /// Every key's ID, current first.
    pub fn ids(&self) -> Vec<KeyId> {
        self.keys.iter().map(|k| k.1).collect()
    }

    fn aad(&self, object: &SegmentKey) -> Vec<u8> {
        let mut a = Vec::with_capacity(self.tenant.len() + 40);
        a.extend_from_slice(self.tenant.as_bytes());
        a.push(0);
        a.extend_from_slice(&object.0);
        a
    }

    /// Encrypts an object under the current key.
    pub fn encrypt(&self, object: &SegmentKey, plain: &[u8]) -> Result<Vec<u8>, CasError> {
        let (key, id) = &self.keys[0];
        let mut out = Vec::with_capacity(plain.len() + 40);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(id);
        out.extend_from_slice(&seal(key, &self.aad(object), plain)?);
        Ok(out)
    }

    /// Decrypts an object sealed under any key in the ring.
    pub fn decrypt(&self, object: &SegmentKey, bytes: &[u8]) -> Result<Vec<u8>, CasError> {
        let id = sealed_with(bytes).ok_or_else(|| corrupt("not an encrypted segment"))?;
        let (key, _) = self
            .keys
            .iter()
            .find(|k| k.1 == id)
            .ok_or_else(|| corrupt("encrypted under another data key"))?;
        open(key, &self.aad(object), &bytes[12..])
    }
}

/// KEK rotation: re-wraps every data key of the tenant from the KEK `old_ref` to `new_ref`. Segments
/// do not change. Afterwards only `new_ref` opens the ring.
pub fn rewrap(
    kms: &dyn Kms,
    old_ref: &str,
    new_ref: &str,
    tenant: &str,
    wrapped_store: &dyn WrappedKeys,
) -> Result<usize, CasError> {
    let wrapped = load_ring(wrapped_store, tenant)?
        .ok_or_else(|| corrupt(format!("tenant {tenant} has no data key")))?;
    let keys = unwrap_all(kms, old_ref, tenant, &wrapped)?;
    let rewrapped = keys
        .iter()
        .map(|k| kms.wrap(new_ref, context(tenant).as_bytes(), k))
        .collect::<Result<Vec<_>, _>>()?;
    save_ring(wrapped_store, tenant, &rewrapped)?;
    Ok(rewrapped.len())
}

/// Data-key rotation: a new current key; older keys stay to open what they sealed.
pub fn rotate_data_key(
    kms: &dyn Kms,
    key_ref: &str,
    tenant: &str,
    wrapped_store: &dyn WrappedKeys,
) -> Result<DataKey, CasError> {
    let mut wrapped = load_ring(wrapped_store, tenant)?
        .ok_or_else(|| corrupt(format!("tenant {tenant} has no data key")))?;
    // Check the KEK opens the ring before changing it.
    unwrap_all(kms, key_ref, tenant, &wrapped)?;
    let k = random::<32>()?;
    wrapped.insert(0, kms.wrap(key_ref, context(tenant).as_bytes(), &k)?);
    save_ring(wrapped_store, tenant, &wrapped)?;
    DataKey::load_or_create(kms, key_ref, tenant, wrapped_store)
}

/// Drops older data keys that seal none of the objects counted in `in_use` (from
/// [`EncryptedStore::key_usage`]). The current key always stays. Returns how many were dropped.
pub fn retire_keys(
    kms: &dyn Kms,
    key_ref: &str,
    tenant: &str,
    wrapped_store: &dyn WrappedKeys,
    in_use: &std::collections::BTreeMap<KeyId, usize>,
) -> Result<usize, CasError> {
    let wrapped = load_ring(wrapped_store, tenant)?
        .ok_or_else(|| corrupt(format!("tenant {tenant} has no data key")))?;
    let keys = unwrap_all(kms, key_ref, tenant, &wrapped)?;
    let kept: Vec<Vec<u8>> = wrapped
        .iter()
        .zip(&keys)
        .enumerate()
        .filter(|(i, (_, k))| *i == 0 || in_use.get(&key_id(k)).is_some_and(|n| *n > 0))
        .map(|(_, (w, _))| w.clone())
        .collect();
    let dropped = wrapped.len() - kept.len();
    if dropped > 0 {
        save_ring(wrapped_store, tenant, &kept)?;
    }
    Ok(dropped)
}

/// Where wrapped data keys are kept.
pub trait WrappedKeys: Send + Sync {
    /// The tenant's wrapped key, if any.
    fn load(&self, tenant: &str) -> Result<Option<Vec<u8>>, CasError>;
    /// Stores the tenant's wrapped key.
    fn save(&self, tenant: &str, wrapped: &[u8]) -> Result<(), CasError>;
}

/// Wrapped keys in files: `<dir>/<tenant>.wrapped`.
#[derive(Debug, Clone)]
pub struct FileKeys(pub PathBuf);

impl WrappedKeys for FileKeys {
    fn load(&self, tenant: &str) -> Result<Option<Vec<u8>>, CasError> {
        match std::fs::read(self.0.join(format!("{tenant}.wrapped"))) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(ioe(e)),
        }
    }

    fn save(&self, tenant: &str, wrapped: &[u8]) -> Result<(), CasError> {
        std::fs::create_dir_all(&self.0).map_err(ioe)?;
        // Written beside the old file and renamed over it, so a crash leaves one or the other.
        let tmp = self.0.join(format!(".{tenant}.wrapped.{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        write_private(&tmp, wrapped)?;
        std::fs::rename(&tmp, self.0.join(format!("{tenant}.wrapped"))).map_err(ioe)
    }
}

/// A segment store that encrypts everything it writes and decrypts what it reads.
pub struct EncryptedStore<S> {
    inner: S,
    key: DataKey,
}

impl<S> std::fmt::Debug for EncryptedStore<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EncryptedStore({:?})", self.key)
    }
}

impl<S: SegmentStore> EncryptedStore<S> {
    /// Encrypts `inner` under `key`.
    pub fn new(inner: S, key: DataKey) -> Self {
        Self { inner, key }
    }

    /// The store underneath (ciphertext).
    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// The store underneath, giving up the keys.
    pub fn into_inner(self) -> S {
        self.inner
    }

    /// The data keys.
    pub fn key(&self) -> &DataKey {
        &self.key
    }

    /// How many objects each data key seals.
    pub fn key_usage(&self) -> Result<std::collections::BTreeMap<KeyId, usize>, CasError> {
        let mut used = std::collections::BTreeMap::new();
        for (k, _) in self.inner.list()? {
            if let Some(id) = self.inner.get_raw(&k)?.as_deref().and_then(sealed_with) {
                *used.entry(id).or_insert(0) += 1;
            }
        }
        Ok(used)
    }

    /// Rewrites every object sealed under an older data key with the current one. Returns (rewritten,
    /// already current).
    pub fn reencrypt(&self) -> Result<(usize, usize), CasError> {
        let current = self.key.id();
        let (mut rewritten, mut current_n) = (0, 0);
        for (k, _) in self.inner.list()? {
            let Some(raw) = self.inner.get_raw(&k)? else {
                continue;
            };
            if sealed_with(&raw) == Some(current) {
                current_n += 1;
                continue;
            }
            let plain = self.key.decrypt(&k, &raw)?;
            self.inner.replace_raw(&k, &self.key.encrypt(&k, &plain)?)?;
            rewritten += 1;
        }
        self.inner.flush()?;
        Ok((rewritten, current_n))
    }
}

impl<S: SegmentStore> SegmentStore for EncryptedStore<S> {
    fn get_raw(&self, key: &SegmentKey) -> Result<Option<Vec<u8>>, CasError> {
        self.inner
            .get_raw(key)?
            .map(|b| self.key.decrypt(key, &b))
            .transpose()
    }

    fn put_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.inner.put_raw(key, &self.key.encrypt(key, object)?)
    }

    fn replace_raw(&self, key: &SegmentKey, object: &[u8]) -> Result<(), CasError> {
        self.inner.replace_raw(key, &self.key.encrypt(key, object)?)
    }

    fn size(&self, key: &SegmentKey) -> Result<Option<u64>, CasError> {
        // The stored (encrypted) size: what the bucket bills.
        self.inner.size(key)
    }

    fn contains(&self, key: &SegmentKey) -> Result<bool, CasError> {
        self.inner.contains(key)
    }

    fn list(&self) -> Result<Vec<(SegmentKey, SystemTime)>, CasError> {
        self.inner.list()
    }

    fn delete(&self, key: &SegmentKey) -> Result<(), CasError> {
        self.inner.delete(key)
    }

    fn flush(&self) -> Result<(), CasError> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_cas::MemoryStore;

    #[test]
    fn segments_round_trip_and_bind_to_tenant_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let kms = LocalKms::new(dir.path().join("kms"));
        let keys = FileKeys(dir.path().join("keys"));
        let a = DataKey::load_or_create(&kms, "kek-1", "acme", &keys).unwrap();
        let a2 = DataKey::load_or_create(&kms, "kek-1", "acme", &keys).unwrap();
        assert_eq!(a.id(), a2.id(), "the wrapped key is reused");
        let b = DataKey::load_or_create(&kms, "kek-1", "globex", &keys).unwrap();
        assert_ne!(a.id(), b.id());
        let store = EncryptedStore::new(MemoryStore::default(), a.clone());
        let k1 = SegmentKey::of_content("t", b"one");
        let k2 = SegmentKey::of_content("t", b"two");
        store.put(&k1, &"hello".to_string()).unwrap();
        assert_eq!(store.get::<String>(&k1).unwrap().as_deref(), Some("hello"));
        // What lands underneath is ciphertext.
        let raw = store.inner().get_raw(&k1).unwrap().unwrap();
        assert!(raw.starts_with(MAGIC) && !raw.windows(5).any(|w| w == b"hello"));
        // Copied to another key, or read by another tenant: refused.
        assert!(a.decrypt(&k2, &raw).is_err());
        assert!(b.decrypt(&k1, &raw).is_err());
        // A flipped byte: refused.
        let mut bad = raw.clone();
        let n = bad.len() - 1;
        bad[n] ^= 1;
        assert!(a.decrypt(&k1, &bad).is_err());
        // Another KEK cannot unwrap the tenant's key.
        assert!(DataKey::load_or_create(&kms, "kek-2", "acme", &keys).is_err());
        // KEKs are owner-only.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(dir.path().join("kms/kek-1.kek"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(m & 0o777, 0o600);
        }
        assert!(LocalKms::new(dir.path()).wrap("../x", b"", &[0; 32]).is_err());
    }

    #[test]
    fn keys_rotate_without_losing_segments() {
        let dir = tempfile::tempdir().unwrap();
        let kms = LocalKms::new(dir.path().join("kms"));
        let keys = FileKeys(dir.path().join("keys"));
        let k1 = DataKey::load_or_create(&kms, "kek-1", "acme", &keys).unwrap();
        let old: Vec<SegmentKey> = (0..5u8).map(|i| SegmentKey::of_content("t", &[i])).collect();
        let s = EncryptedStore::new(MemoryStore::default(), k1.clone());
        for (i, k) in old.iter().enumerate() {
            s.put(k, &i).unwrap();
        }
        let inner = s.into_inner();
        // KEK rotation: the ring moves to kek-2; kek-1 no longer opens it; segments are untouched.
        assert_eq!(rewrap(&kms, "kek-1", "kek-2", "acme", &keys).unwrap(), 1);
        assert!(DataKey::load_or_create(&kms, "kek-1", "acme", &keys).is_err());
        let same = DataKey::load_or_create(&kms, "kek-2", "acme", &keys).unwrap();
        assert_eq!(same.id(), k1.id());
        // Data-key rotation: a new current key; old segments still open.
        let k2 = rotate_data_key(&kms, "kek-2", "acme", &keys).unwrap();
        assert_ne!(k2.id(), k1.id());
        assert_eq!(k2.ids(), vec![k2.id(), k1.id()]);
        let s = EncryptedStore::new(inner, k2.clone());
        let fresh = SegmentKey::of_content("t", b"new");
        s.put(&fresh, &99usize).unwrap();
        for (i, k) in old.iter().enumerate() {
            assert_eq!(s.get::<usize>(k).unwrap(), Some(i));
        }
        let usage = s.key_usage().unwrap();
        assert_eq!((usage[&k1.id()], usage[&k2.id()]), (5, 1));
        // The old key cannot be retired while it seals segments.
        assert_eq!(retire_keys(&kms, "kek-2", "acme", &keys, &usage).unwrap(), 0);
        // Re-encryption moves everything to the current key; then the old key retires.
        assert_eq!(s.reencrypt().unwrap(), (5, 1));
        let usage = s.key_usage().unwrap();
        assert_eq!(usage.len(), 1);
        assert_eq!(retire_keys(&kms, "kek-2", "acme", &keys, &usage).unwrap(), 1);
        let after = DataKey::load_or_create(&kms, "kek-2", "acme", &keys).unwrap();
        assert_eq!(after.ids(), vec![k2.id()]);
        let s = EncryptedStore::new(s.into_inner(), after);
        for (i, k) in old.iter().enumerate() {
            assert_eq!(s.get::<usize>(k).unwrap(), Some(i));
        }
        assert_eq!(s.get::<usize>(&fresh).unwrap(), Some(99));
        // The first format, a single wrapped key, still loads as a ring of one.
        let legacy = FileKeys(dir.path().join("legacy"));
        let raw = random::<32>().unwrap();
        legacy
            .save(
                "acme",
                &kms.wrap("kek-1", context("acme").as_bytes(), &raw).unwrap(),
            )
            .unwrap();
        let l = DataKey::load_or_create(&kms, "kek-1", "acme", &legacy).unwrap();
        assert_eq!(l.ids(), vec![key_id(&raw)]);
    }
}
