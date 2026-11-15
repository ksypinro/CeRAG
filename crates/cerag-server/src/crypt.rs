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

/// A tenant's data key, unwrapped in memory.
#[derive(Clone)]
pub struct DataKey {
    key: [u8; 32],
    id: [u8; 8],
    tenant: String,
}

impl std::fmt::Debug for DataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DataKey(tenant {}, id {:02x?})", self.tenant, self.id)
    }
}

impl DataKey {
    /// The tenant's data key: unwrapped from `<store>/tenants/<tenant>/keys/data-key`, or created and
    /// stored wrapped on first use.
    pub fn load_or_create(
        kms: &dyn Kms,
        key_ref: &str,
        tenant: &str,
        wrapped_store: &dyn WrappedKeys,
    ) -> Result<Self, CasError> {
        let context = format!("cerag data key v1 · tenant {tenant}");
        let key = match wrapped_store.load(tenant)? {
            Some(w) => kms.unwrap(key_ref, context.as_bytes(), &w)?,
            None => {
                let k = random::<32>()?;
                wrapped_store.save(tenant, &kms.wrap(key_ref, context.as_bytes(), &k)?)?;
                k
            }
        };
        let mut id = [0u8; 8];
        id.copy_from_slice(&blake3::hash(&key).as_bytes()[..8]);
        Ok(Self {
            key,
            id,
            tenant: tenant.to_string(),
        })
    }

    fn aad(&self, object: &SegmentKey) -> Vec<u8> {
        let mut a = Vec::with_capacity(self.tenant.len() + 40);
        a.extend_from_slice(self.tenant.as_bytes());
        a.push(0);
        a.extend_from_slice(&object.0);
        a
    }

    /// Encrypts an object.
    pub fn encrypt(&self, object: &SegmentKey, plain: &[u8]) -> Result<Vec<u8>, CasError> {
        let mut out = Vec::with_capacity(plain.len() + 40);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.id);
        out.extend_from_slice(&seal(&self.key, &self.aad(object), plain)?);
        Ok(out)
    }

    /// Decrypts an object.
    pub fn decrypt(&self, object: &SegmentKey, bytes: &[u8]) -> Result<Vec<u8>, CasError> {
        if bytes.len() < 12 || &bytes[..4] != MAGIC {
            return Err(corrupt("not an encrypted segment"));
        }
        if bytes[4..12] != self.id {
            return Err(corrupt("encrypted under another data key"));
        }
        open(&self.key, &self.aad(object), &bytes[12..])
    }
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
        write_private(&self.0.join(format!("{tenant}.wrapped")), wrapped)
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
        assert_eq!(a.id, a2.id, "the wrapped key is reused");
        let b = DataKey::load_or_create(&kms, "kek-1", "globex", &keys).unwrap();
        assert_ne!(a.id, b.id);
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
}
