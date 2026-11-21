//! Line anchors (TOOL-068, CHG-090): a short hash of a line's exact content, shared by `open`
//! (which shows them) and the write profile's `edit` (which checks them).

const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// Three base-36 characters of BLAKE3 over the line's bytes, without its newline.
pub fn hash(line: &str) -> String {
    let h = blake3::hash(line.as_bytes());
    let b = h.as_bytes();
    let mut n = u32::from_le_bytes([b[0], b[1], b[2], 0]);
    let mut out = [0u8; 3];
    for c in out.iter_mut() {
        *c = ALPHABET[(n % 36) as usize];
        n /= 36;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Is `s` a hash this module could have made?
pub fn valid(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| ALPHABET.contains(&b))
}

#[cfg(test)]
mod tests {
    #[test]
    fn hashes_are_short_stable_and_content_sensitive() {
        let h = super::hash("    return x");
        assert!(super::valid(&h));
        assert_eq!(h, super::hash("    return x"));
        assert_ne!(h, super::hash("return x"));
    }
}
