//! Signed pagination cursors (TOOL-004, SEC-054).
//!
//! A cursor is an explicit handle passed as an ordinary tool argument (TOOL-060), so the server keeps no
//! state between calls. It is bound to the tool, the other arguments, and the generation that produced
//! the first page, and it expires. It is authenticated with a keyed BLAKE3 hash, so a caller cannot
//! forge an offset into another generation or another query.
//!
//! Form: `c-<hex payload>.<hex tag>`, with payload `1|tool|generation|offset|expires|args`.

use std::path::Path;

/// How long a cursor stays valid.
pub const CURSOR_TTL_SECS: u64 = 3_600;

/// Why a cursor was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorError {
    /// Not a cursor this server issued, or altered.
    Invalid,
    /// Past its expiry.
    Expired,
    /// Issued for another tool or other arguments.
    OtherCall,
    /// Issued for another generation: the index changed since the first page.
    OtherGeneration,
}

impl std::fmt::Display for CursorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CursorError::Invalid => {
                "the cursor is not valid; pass a cursor exactly as a previous result returned it"
            }
            CursorError::Expired => "the cursor has expired; repeat the call without a cursor",
            CursorError::OtherCall => {
                "the cursor belongs to a call with other arguments; repeat the original arguments with it"
            }
            CursorError::OtherGeneration => {
                "the index changed since the first page; repeat the call without a cursor"
            }
        })
    }
}

/// What a cursor encodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorState {
    /// Tool name.
    pub tool: String,
    /// Generation of the first page.
    pub generation: String,
    /// Items already returned.
    pub offset: u64,
    /// Expiry, Unix seconds.
    pub expires: u64,
    /// Hash of the other arguments.
    pub args: String,
}

/// The signing key.
#[derive(Clone)]
pub struct CursorKey([u8; 32]);

impl std::fmt::Debug for CursorKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CursorKey(..)")
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

impl CursorKey {
    /// A key from fixed bytes (tests).
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// A new random key.
    pub fn random() -> std::io::Result<Self> {
        let mut k = [0u8; 32];
        getrandom::fill(&mut k).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(Self(k))
    }

    /// Reads the key at `path`, creating it (readable by the owner only) if it does not exist, so
    /// cursors survive a restart of the server.
    pub fn load_or_create(path: &Path) -> std::io::Result<Self> {
        if let Ok(b) = std::fs::read(path)
            && let Ok(k) = <[u8; 32]>::try_from(b.as_slice())
        {
            return Ok(Self(k));
        }
        let key = Self::random()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        write_private(&tmp, &key.0)?;
        std::fs::rename(&tmp, path)?;
        Ok(key)
    }

    fn tag(&self, payload: &str) -> [u8; 16] {
        let h = blake3::keyed_hash(&self.0, payload.as_bytes());
        let mut t = [0u8; 16];
        t.copy_from_slice(&h.as_bytes()[..16]);
        t
    }

    /// A key for another purpose, derived from this one (snapshot tokens, BP-19).
    pub fn derive(&self, context: &str) -> [u8; 32] {
        *blake3::keyed_hash(&self.0, context.as_bytes()).as_bytes()
    }

    /// Issues a cursor.
    pub fn sign(&self, s: &CursorState) -> String {
        let payload = format!(
            "1|{}|{}|{}|{}|{}",
            s.tool, s.generation, s.offset, s.expires, s.args
        );
        format!("c-{}.{}", hex(payload.as_bytes()), hex(&self.tag(&payload)))
    }

    /// Checks a cursor against the call it is used with.
    pub fn verify(
        &self,
        cursor: &str,
        tool: &str,
        args: &str,
        generation: &str,
        now: u64,
    ) -> Result<CursorState, CursorError> {
        let body = cursor.strip_prefix("c-").ok_or(CursorError::Invalid)?;
        let (p, t) = body.split_once('.').ok_or(CursorError::Invalid)?;
        let payload =
            String::from_utf8(unhex(p).ok_or(CursorError::Invalid)?).map_err(|_| CursorError::Invalid)?;
        let tag = unhex(t).ok_or(CursorError::Invalid)?;
        let want = self.tag(&payload);
        // Constant-time comparison of the tag.
        if tag.len() != want.len() || tag.iter().zip(want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
            return Err(CursorError::Invalid);
        }
        let f: Vec<&str> = payload.split('|').collect();
        let [v, tool_, generation_, offset, expires, args_] = f.as_slice() else {
            return Err(CursorError::Invalid);
        };
        if *v != "1" {
            return Err(CursorError::Invalid);
        }
        let state = CursorState {
            tool: tool_.to_string(),
            generation: generation_.to_string(),
            offset: offset.parse().map_err(|_| CursorError::Invalid)?,
            expires: expires.parse().map_err(|_| CursorError::Invalid)?,
            args: args_.to_string(),
        };
        if state.expires < now {
            return Err(CursorError::Expired);
        }
        if state.tool != tool || state.args != args {
            return Err(CursorError::OtherCall);
        }
        if state.generation != generation {
            return Err(CursorError::OtherGeneration);
        }
        Ok(state)
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> CursorState {
        CursorState {
            tool: "search".into(),
            generation: "g-1".into(),
            offset: 20,
            expires: 1_000,
            args: "abc".into(),
        }
    }

    #[test]
    fn round_trip_and_binding() {
        let k = CursorKey::from_bytes([7; 32]);
        let c = k.sign(&state());
        assert_eq!(k.verify(&c, "search", "abc", "g-1", 999).unwrap(), state());
        assert_eq!(
            k.verify(&c, "search", "abc", "g-1", 1_001),
            Err(CursorError::Expired)
        );
        assert_eq!(k.verify(&c, "open", "abc", "g-1", 0), Err(CursorError::OtherCall));
        assert_eq!(
            k.verify(&c, "search", "xyz", "g-1", 0),
            Err(CursorError::OtherCall)
        );
        assert_eq!(
            k.verify(&c, "search", "abc", "g-2", 0),
            Err(CursorError::OtherGeneration)
        );
    }

    #[test]
    fn forged_and_foreign_cursors_are_refused() {
        let k = CursorKey::from_bytes([7; 32]);
        let other = CursorKey::from_bytes([8; 32]);
        let c = other.sign(&state());
        assert_eq!(k.verify(&c, "search", "abc", "g-1", 0), Err(CursorError::Invalid));
        // Change the offset in the payload and keep the tag.
        let good = k.sign(&state());
        let (p, t) = good.trim_start_matches("c-").split_once('.').unwrap();
        let payload = String::from_utf8(unhex(p).unwrap())
            .unwrap()
            .replace("|20|", "|0|");
        let forged = format!("c-{}.{t}", hex(payload.as_bytes()));
        assert_eq!(
            k.verify(&forged, "search", "abc", "g-1", 0),
            Err(CursorError::Invalid)
        );
        for junk in ["", "c-", "c-zz.zz", "c-00.00", "x"] {
            assert_eq!(
                k.verify(junk, "search", "abc", "g-1", 0),
                Err(CursorError::Invalid)
            );
        }
    }

    #[test]
    fn key_file_is_created_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("keys/cursor.key");
        let a = CursorKey::load_or_create(&p).unwrap();
        let b = CursorKey::load_or_create(&p).unwrap();
        assert_eq!(a.0, b.0);
    }
}
