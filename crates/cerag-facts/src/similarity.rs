//! Near-duplicate fingerprints (ING-052, BP-19).
//!
//! A fingerprint is a MinHash over the 5-shingles of a definition's normalised tokens: comments are
//! dropped, every string literal is one token, every number is one token, identifiers, keywords and
//! punctuation are kept, and whitespace is ignored. 128 hash functions give 128 minima, of which the
//! low 8 bits are kept (b-bit MinHash), so a fingerprint is 128 bytes.
//!
//! Two fingerprints estimate the Jaccard similarity of the shingle sets: the share of equal bytes,
//! corrected for the chance that two 8-bit values agree by accident. Locality-sensitive hashing over
//! 32 bands of 4 bytes finds the pairs worth comparing.

use crate::{FactSegment, Range, SymbolKind};
use serde::{Deserialize, Serialize};

/// Hash functions per fingerprint.
pub const PERMUTATIONS: usize = 128;
/// Tokens per shingle.
pub const SHINGLE: usize = 5;
/// Bands for locality-sensitive hashing.
pub const BANDS: usize = 32;
/// Bytes per band.
pub const ROWS: usize = PERMUTATIONS / BANDS;
/// Definitions with fewer normalised tokens get no fingerprint: short code is similar by nature.
pub const MIN_TOKENS: usize = 40;
/// Definitions spanning fewer lines get no fingerprint.
pub const MIN_LINES: u32 = 4;
/// Most fingerprinted definitions per file.
const MAX_PER_FILE: usize = 2_000;
/// Files larger than this get no fingerprints.
const MAX_BYTES: usize = 2 << 20;

/// The fingerprint of a definition or a whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    /// The symbol, by outline index; `None` for the whole file.
    pub symbol: Option<u32>,
    /// Normalised tokens.
    pub tokens: u32,
    /// The low byte of each of the [`PERMUTATIONS`] minima.
    pub minhash: Vec<u8>,
}

/// Kinds of definitions that get a fingerprint: units of code a copy would duplicate.
pub fn fingerprinted(kind: SymbolKind) -> bool {
    use SymbolKind::*;
    matches!(
        kind,
        Class | Interface | Trait | Struct | Enum | Function | Method | Constructor | Macro | Test
    )
}

fn fmix(mut h: u64) -> u64 {
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^ (h >> 33)
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The normalised tokens of `bytes`: (byte offset, token hash), in order. `comments` are skipped and
/// each of `strings` is one token. Both are sorted by start.
pub fn tokens(bytes: &[u8], comments: &[Range], strings: &[Range]) -> Vec<(u32, u64)> {
    let string_token = fnv(b"\"S\"");
    let number_token = fnv(b"0N");
    let mut out = Vec::new();
    let (mut ci, mut si) = (0, 0);
    let mut i = 0usize;
    let n = bytes.len();
    while i < n {
        while ci < comments.len() && (comments[ci].end as usize) <= i {
            ci += 1;
        }
        if ci < comments.len() && (comments[ci].start as usize) <= i {
            i = (comments[ci].end as usize).max(i + 1);
            continue;
        }
        while si < strings.len() && (strings[si].end as usize) <= i {
            si += 1;
        }
        if si < strings.len() && (strings[si].start as usize) <= i {
            out.push((i as u32, string_token));
            i = (strings[si].end as usize).max(i + 1);
            continue;
        }
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 {
            let s = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] >= 0x80) {
                i += 1;
            }
            out.push((s as u32, fnv(&bytes[s..i])));
        } else if b.is_ascii_digit() {
            let s = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            out.push((s as u32, number_token));
        } else {
            out.push((i as u32, fnv(&[b])));
            i += 1;
        }
    }
    out
}

fn seeds() -> &'static [u64; PERMUTATIONS] {
    static SEEDS: std::sync::OnceLock<[u64; PERMUTATIONS]> = std::sync::OnceLock::new();
    SEEDS.get_or_init(|| {
        let mut s = [0u64; PERMUTATIONS];
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for v in &mut s {
            x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
            *v = fmix(x);
        }
        s
    })
}

/// The MinHash of a token sequence's shingles, or `None` below [`MIN_TOKENS`].
pub fn minhash(tokens: &[u64]) -> Option<Vec<u8>> {
    if tokens.len() < MIN_TOKENS {
        return None;
    }
    let seeds = seeds();
    let mut mins = [u64::MAX; PERMUTATIONS];
    for w in tokens.windows(SHINGLE) {
        let mut sh: u64 = 0;
        for &t in w {
            sh = fmix(sh ^ t).wrapping_add(0x9e37_79b9_7f4a_7c15);
        }
        for (m, &k) in mins.iter_mut().zip(seeds) {
            let h = fmix(sh ^ k);
            if h < *m {
                *m = h;
            }
        }
    }
    Some(mins.iter().map(|m| *m as u8).collect())
}

/// Estimated Jaccard similarity of two fingerprints' shingle sets.
pub fn similarity(a: &[u8], b: &[u8]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let equal = a.iter().zip(b).filter(|(x, y)| x == y).count() as f64 / a.len() as f64;
    // Two unrelated bytes agree with probability 1/256.
    let chance = 1.0 / 256.0;
    ((equal - chance) / (1.0 - chance)).clamp(0.0, 1.0)
}

/// The band keys of a fingerprint for locality-sensitive hashing: band index and its bytes.
pub fn bands(minhash: &[u8]) -> impl Iterator<Item = u64> + '_ {
    minhash.chunks(ROWS).enumerate().map(|(i, c)| {
        let mut k = (i as u64) << 56;
        for (j, &b) in c.iter().enumerate() {
            k |= (b as u64) << (8 * j);
        }
        fmix(k)
    })
}

/// Fingerprints of a segment's definitions and of the whole file.
pub fn fingerprints(seg: &FactSegment, bytes: &[u8]) -> Vec<Fingerprint> {
    if bytes.len() > MAX_BYTES {
        return Vec::new();
    }
    let toks = tokens(bytes, &seg.comments, &seg.strings);
    let hashes: Vec<u64> = toks.iter().map(|t| t.1).collect();
    let mut out = Vec::new();
    let mut whole = false;
    for s in &seg.outline {
        if out.len() >= MAX_PER_FILE {
            break;
        }
        if !fingerprinted(s.kind) {
            continue;
        }
        let r = s.body_range;
        if seg.line_of(r.end.saturating_sub(1).max(r.start)) + 1 < seg.line_of(r.start) + MIN_LINES {
            continue;
        }
        let a = toks.partition_point(|t| t.0 < r.start);
        let b = toks.partition_point(|t| t.0 < r.end);
        if let Some(m) = minhash(&hashes[a..b]) {
            // A definition with nearly all of the file's tokens stands for the file.
            whole |= (b - a) * 10 >= hashes.len() * 9;
            out.push(Fingerprint {
                symbol: Some(s.id),
                tokens: (b - a) as u32,
                minhash: m,
            });
        }
    }
    if !whole && let Some(m) = minhash(&hashes) {
        out.insert(
            0,
            Fingerprint {
                symbol: None,
                tokens: hashes.len() as u32,
                minhash: m,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(src: &str) -> Vec<u8> {
        let t: Vec<u64> = tokens(src.as_bytes(), &[], &[])
            .into_iter()
            .map(|t| t.1)
            .collect();
        minhash(&t).expect("long enough")
    }

    const A: &str = "fn total(items: &[Item]) -> u64 { let mut sum = 0; for it in items { if it.active { \
        sum += it.price * it.quantity; } else { sum += 0; } } let tax = sum / 10; sum + tax + shipping(items) }";

    #[test]
    fn copies_are_similar_and_unrelated_code_is_not() {
        let a = fp(A);
        // Whitespace and numbers differ.
        let b = fp(&A.replace("10", "12").replace("; ", ";\n    "));
        assert!(similarity(&a, &b) > 0.95, "{}", similarity(&a, &b));
        // One statement changed.
        let c = fp(&A.replace("sum += 0;", "log(it);"));
        let s = similarity(&a, &c);
        assert!(s > 0.6 && s < 0.98, "{s}");
        let d = fp(
            "pub struct Server { addr: String, port: u16, routes: Vec<Route>, handlers: \
            HashMap<String, Handler> } impl Server { pub fn bind(&self) -> io::Result<Listener> { \
            Listener::bind((self.addr.as_str(), self.port)) } }",
        );
        assert!(similarity(&a, &d) < 0.2, "{}", similarity(&a, &d));
    }

    #[test]
    fn comments_are_skipped_and_strings_are_one_token() {
        let src = b"a /* note */ \"text with words\" b";
        let comments = [Range::new(2, 12)];
        let strings = [Range::new(13, 30)];
        let t = tokens(src, &comments, &strings);
        assert_eq!(t.len(), 3, "{t:?}");
        let t2 = tokens(b"a \"other\" b", &[], &[Range::new(2, 9)]);
        assert_eq!(
            t.iter().map(|x| x.1).collect::<Vec<_>>(),
            t2.iter().map(|x| x.1).collect::<Vec<_>>()
        );
    }

    #[test]
    fn short_code_has_no_fingerprint_and_bands_are_stable() {
        assert!(minhash(&[1, 2, 3]).is_none());
        let a = fp(A);
        assert_eq!(bands(&a).count(), BANDS);
        assert_eq!(bands(&a).collect::<Vec<_>>(), bands(&fp(A)).collect::<Vec<_>>());
    }
}
