//! Author pseudonymisation (ING-047, SEC-067).
//!
//! With a tenant key, every author login, name or e-mail address becomes `user-<10 base32 chars>`, an
//! HMAC-SHA256 of the normalised identity. The same person always gets the same pseudonym, so
//! ownership questions ("who changed this most?") still work, and a query that names a real login is
//! mapped through the same function. Without the key the mapping cannot be reversed or recomputed.

use ring::hmac;

/// Maps author identities to stable pseudonyms.
pub struct Pseudonymiser {
    key: hmac::Key,
}

impl std::fmt::Debug for Pseudonymiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pseudonymiser")
    }
}

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

impl Pseudonymiser {
    /// A pseudonymiser with the tenant's secret (at least 16 bytes).
    pub fn new(secret: &[u8]) -> Result<Self, String> {
        if secret.len() < 16 {
            return Err("the pseudonymisation key must be at least 16 bytes".into());
        }
        Ok(Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, secret),
        })
    }

    /// The pseudonym of an author. E-mail addresses use their local part only when it is a GitHub
    /// `noreply` address; otherwise the whole address, lower-cased.
    pub fn name(&self, who: &str) -> String {
        let who = who.trim();
        if who.is_empty() || who.starts_with("user-") && who.len() == 15 {
            return who.to_string();
        }
        let norm = normalise(who);
        let tag = hmac::sign(&self.key, norm.as_bytes());
        let b = tag.as_ref();
        let mut bits: u64 = 0;
        for x in &b[..8] {
            bits = (bits << 8) | u64::from(*x);
        }
        let mut out = String::from("user-");
        for i in 0..10 {
            out.push(BASE32[((bits >> (59 - 5 * i)) & 31) as usize] as char);
        }
        out
    }

    /// Pseudonymises `Name <email>` forms and bare logins alike.
    pub fn author(&self, who: &str) -> String {
        match (who.find('<'), who.rfind('>')) {
            (Some(a), Some(b)) if a < b => self.name(&who[a + 1..b]),
            _ => self.name(who),
        }
    }
}

fn normalise(who: &str) -> String {
    let w = who.to_lowercase();
    // `12345+octo@users.noreply.github.com` is the login `octo`.
    if let Some(local) = w.strip_suffix("@users.noreply.github.com") {
        return local.rsplit('+').next().unwrap_or(local).to_string();
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_distinct_and_keyed() {
        let p = Pseudonymiser::new(b"0123456789abcdef-tenant-a").unwrap();
        let q = Pseudonymiser::new(b"0123456789abcdef-tenant-b").unwrap();
        let a = p.name("Octo");
        assert_eq!(a, p.name("octo"));
        assert_eq!(a.len(), 15);
        assert!(a.starts_with("user-"));
        assert_ne!(a, p.name("dev"));
        assert_ne!(a, q.name("octo"), "another tenant's key gives another pseudonym");
        assert_eq!(p.author("Octo Cat <12345+octo@users.noreply.github.com>"), a);
        assert_eq!(p.name(&a), a, "already pseudonymous");
        assert!(Pseudonymiser::new(b"short").is_err());
    }
}
