//! Snapshot tokens (CTX-004, CTX-070).
//!
//! A pack carries a signed token naming its snapshot: the generation, the overlay, a digest of every
//! blob the pack used, and for each of up to [`MAX_FILES`] files a 6-byte path hash with a 3-byte blob
//! prefix. A later call in the same session passes the token back; when it resolves to another
//! generation, the response says so and lists the earlier files whose content changed. The token also
//! carries the session's cumulative pack tokens, so each response can report them against the
//! effective-context ceiling without server state.
//!
//! Form: `s1-<base64url payload>.<32 hex tag>`, the tag a keyed BLAKE3 hash of the payload.

/// Files listed per token; beyond them only the digest records the content.
pub const MAX_FILES: usize = 64;

/// What a token records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Generation id.
    pub generation: String,
    /// Overlay workspace, if any.
    pub overlay: Option<String>,
    /// BLAKE3 over the sorted (path, blob) pairs, 16 bytes.
    pub digest: [u8; 16],
    /// Pack tokens retrieved in the session so far, this pack included.
    pub session_tokens: u64,
    /// Packs in the session so far, this one included.
    pub packs: u32,
    /// (path hash, blob prefix) per file, sorted.
    pub files: Vec<([u8; 6], [u8; 3])>,
}

/// The 6-byte hash of a path.
pub fn path_hash(path: &str) -> [u8; 6] {
    let h = blake3::hash(path.as_bytes());
    let mut out = [0u8; 6];
    out.copy_from_slice(&h.as_bytes()[..6]);
    out
}

/// The 3-byte prefix of a hexadecimal blob id (zeros when it is not hex).
pub fn blob_prefix(blob: &str) -> [u8; 3] {
    let mut out = [0u8; 3];
    for (i, o) in out.iter_mut().enumerate() {
        *o = blob
            .get(i * 2..i * 2 + 2)
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .unwrap_or(0);
    }
    out
}

impl Snapshot {
    /// The snapshot of a pack over `files` (path, blob), with the session totals.
    pub fn of(
        generation: String,
        overlay: Option<String>,
        files: &[(String, String)],
        session_tokens: u64,
        packs: u32,
    ) -> Snapshot {
        let mut sorted: Vec<&(String, String)> = files.iter().collect();
        sorted.sort();
        sorted.dedup();
        let mut h = blake3::Hasher::new();
        for (p, b) in &sorted {
            h.update(p.as_bytes());
            h.update(b"\0");
            h.update(b.as_bytes());
            h.update(b"\n");
        }
        let mut digest = [0u8; 16];
        digest.copy_from_slice(&h.finalize().as_bytes()[..16]);
        let mut list: Vec<([u8; 6], [u8; 3])> = sorted
            .iter()
            .map(|(p, b)| (path_hash(p), blob_prefix(b)))
            .collect();
        list.sort();
        list.truncate(MAX_FILES);
        Snapshot {
            generation,
            overlay,
            digest,
            session_tokens,
            packs,
            files: list,
        }
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = vec![1u8];
        let put_str = |out: &mut Vec<u8>, s: &str| {
            let b = s.as_bytes();
            out.push(b.len().min(255) as u8);
            out.extend_from_slice(&b[..b.len().min(255)]);
        };
        put_str(&mut out, &self.generation);
        put_str(&mut out, self.overlay.as_deref().unwrap_or(""));
        out.extend_from_slice(&self.digest);
        out.extend_from_slice(&self.session_tokens.to_le_bytes());
        out.extend_from_slice(&self.packs.to_le_bytes());
        out.push(self.files.len() as u8);
        for (p, b) in &self.files {
            out.extend_from_slice(p);
            out.extend_from_slice(b);
        }
        out
    }

    fn parse(b: &[u8]) -> Option<Snapshot> {
        let mut i = 0usize;
        let take = |i: &mut usize, n: usize| -> Option<&[u8]> {
            let s = b.get(*i..*i + n)?;
            *i += n;
            Some(s)
        };
        if take(&mut i, 1)? != [1] {
            return None;
        }
        let n = take(&mut i, 1)?[0] as usize;
        let generation = String::from_utf8(take(&mut i, n)?.to_vec()).ok()?;
        let n = take(&mut i, 1)?[0] as usize;
        let overlay = String::from_utf8(take(&mut i, n)?.to_vec()).ok()?;
        let mut digest = [0u8; 16];
        digest.copy_from_slice(take(&mut i, 16)?);
        let session_tokens = u64::from_le_bytes(take(&mut i, 8)?.try_into().ok()?);
        let packs = u32::from_le_bytes(take(&mut i, 4)?.try_into().ok()?);
        let n = take(&mut i, 1)?[0] as usize;
        let mut files = Vec::with_capacity(n);
        for _ in 0..n {
            let mut p = [0u8; 6];
            p.copy_from_slice(take(&mut i, 6)?);
            let mut bl = [0u8; 3];
            bl.copy_from_slice(take(&mut i, 3)?);
            files.push((p, bl));
        }
        (i == b.len()).then_some(Snapshot {
            generation,
            overlay: (!overlay.is_empty()).then_some(overlay),
            digest,
            session_tokens,
            packs,
            files,
        })
    }

    /// The signed token.
    pub fn sign(&self, key: &[u8; 32]) -> String {
        let p = self.payload();
        let tag = blake3::keyed_hash(key, &p);
        format!("s1-{}.{}", b64(&p), &tag.to_hex()[..32])
    }

    /// Checks and decodes a token.
    pub fn verify(token: &str, key: &[u8; 32]) -> Option<Snapshot> {
        let body = token.trim().strip_prefix("s1-")?;
        let (p, tag) = body.rsplit_once('.')?;
        let p = unb64(p)?;
        let want = blake3::keyed_hash(key, &p);
        // Constant-time comparison of the hex tags.
        let want = want.to_hex();
        let a = want[..32].as_bytes();
        let b = tag.as_bytes();
        if a.len() != b.len() || a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) != 0 {
            return None;
        }
        Snapshot::parse(&p)
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 2);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        let chars = c.len() + 1;
        for k in 0..chars {
            out.push(ALPHABET[((n >> (18 - 6 * k)) & 63) as usize] as char);
        }
    }
    out
}

fn unb64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| ALPHABET.iter().position(|&a| a == c).map(|p| p as u32);
    let b = s.as_bytes();
    if b.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() * 3 / 4);
    for c in b.chunks(4) {
        let mut n = 0u32;
        for (k, &ch) in c.iter().enumerate() {
            n |= val(ch)? << (18 - 6 * k);
        }
        for k in 0..c.len() - 1 {
            out.push((n >> (16 - 8 * k)) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip_and_reject_tampering() {
        let key = [7u8; 32];
        let files = vec![
            ("src/a.rs".to_string(), "0123abcd".to_string()),
            ("src/b.rs".to_string(), "ffee0011".to_string()),
        ];
        let s = Snapshot::of("g-1".into(), Some("default".into()), &files, 1234, 2);
        let t = s.sign(&key);
        assert!(t.starts_with("s1-"));
        assert_eq!(Snapshot::verify(&t, &key), Some(s.clone()));
        assert!(Snapshot::verify(&t, &[8u8; 32]).is_none(), "another key");
        let mut bad = t.clone();
        bad.replace_range(5..6, if &t[5..6] == "A" { "B" } else { "A" });
        assert!(Snapshot::verify(&bad, &key).is_none(), "altered payload");
        assert!(Snapshot::verify("s1-zz", &key).is_none());
        assert_eq!(s.files.len(), 2);
        assert_eq!(
            s.files.iter().find(|f| f.0 == path_hash("src/a.rs")).unwrap().1,
            [0x01, 0x23, 0xab]
        );
    }

    #[test]
    fn base64_round_trips_every_length() {
        for n in 0..20u8 {
            let v: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(unb64(&b64(&v)).unwrap(), v);
        }
    }
}
