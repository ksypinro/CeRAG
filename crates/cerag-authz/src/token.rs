//! Access-token validation for the OAuth 2.1 resource server (TOOL-044, SEC-084).
//!
//! Tokens are JSON Web Tokens (RFC 9068 profile) signed by a configured authorization server. A token
//! is accepted only when:
//! - its header names an asymmetric algorithm this server allows (RS256, PS256, ES256, ES384, EdDSA;
//!   never `none` or an HMAC algorithm, so a public key can never be used as a shared secret);
//! - its signature verifies with a key from *that* issuer's key set, chosen by `kid`;
//! - `iss` equals the configured issuer exactly (credentials are bound to the authorization server
//!   that issued them);
//! - `aud` names this resource (a token minted for another service is refused, which is also why a
//!   token is never forwarded: no other service would accept it, and this server never sends it);
//! - `exp` is in the future and `nbf`/`iat` are not, within a small leeway;
//! - `typ`, when present, is `at+jwt` or `JWT` (ID tokens are refused by audience anyway).
//!
//! Opaque tokens and introspection (RFC 7662) are not supported.

use crate::b64;
use ring::signature::{self, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Why a token was refused. The text is safe to return in `WWW-Authenticate` descriptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// Not three base64url parts of JSON.
    Malformed,
    /// The header's algorithm is not allowed.
    Algorithm(String),
    /// No key in the issuer's set matches.
    UnknownKey,
    /// The signature does not verify.
    Signature,
    /// `iss` is not a configured issuer.
    Issuer,
    /// `aud` does not name this resource.
    Audience,
    /// Expired.
    Expired,
    /// `nbf` or `iat` is in the future.
    NotYetValid,
    /// A required claim is missing.
    MissingClaim(&'static str),
    /// `typ` is not an access-token type.
    Type,
    /// The issuer's keys could not be fetched.
    Keys(String),
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::Malformed => write!(f, "the token is not a signed JWT"),
            TokenError::Algorithm(a) => write!(f, "algorithm `{a}` is not accepted"),
            TokenError::UnknownKey => write!(f, "no key of the issuer matches the token"),
            TokenError::Signature => write!(f, "the signature does not verify"),
            TokenError::Issuer => write!(f, "the issuer is not trusted by this server"),
            TokenError::Audience => write!(f, "the token was not issued for this resource"),
            TokenError::Expired => write!(f, "the token has expired"),
            TokenError::NotYetValid => write!(f, "the token is not valid yet"),
            TokenError::MissingClaim(c) => write!(f, "the token has no `{c}` claim"),
            TokenError::Type => write!(f, "the token is not an access token"),
            TokenError::Keys(e) => write!(f, "the issuer's keys are unavailable: {e}"),
        }
    }
}

impl std::error::Error for TokenError {}

/// One JSON Web Key (RFC 7517). Only public parameters are read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Jwk {
    /// Key type: `RSA`, `EC` or `OKP`.
    pub kty: String,
    /// Key ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kid: Option<String>,
    /// Algorithm the key is for, when stated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    /// Use: `sig` when stated.
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_: Option<String>,
    /// RSA modulus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<String>,
    /// RSA exponent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e: Option<String>,
    /// Curve: `P-256`, `P-384` or `Ed25519`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crv: Option<String>,
    /// EC or OKP x coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<String>,
    /// EC y coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<String>,
}

/// A JSON Web Key Set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Jwks {
    /// Keys.
    pub keys: Vec<Jwk>,
}

/// Algorithms accepted. All asymmetric.
pub const ALGORITHMS: &[&str] = &["RS256", "PS256", "ES256", "ES384", "EdDSA"];

impl Jwk {
    fn fits(&self, alg: &str) -> bool {
        if self.use_.as_deref().is_some_and(|u| u != "sig") {
            return false;
        }
        if self.alg.as_deref().is_some_and(|a| a != alg) {
            return false;
        }
        match alg {
            "RS256" | "PS256" => self.kty == "RSA",
            "ES256" => self.kty == "EC" && self.crv.as_deref() == Some("P-256"),
            "ES384" => self.kty == "EC" && self.crv.as_deref() == Some("P-384"),
            "EdDSA" => self.kty == "OKP" && self.crv.as_deref() == Some("Ed25519"),
            _ => false,
        }
    }

    /// Verifies `sig` over `msg` with this key under `alg`.
    pub fn verify(&self, alg: &str, msg: &[u8], sig: &[u8]) -> bool {
        let d = |v: &Option<String>| v.as_deref().and_then(b64::decode);
        match alg {
            "RS256" | "PS256" => {
                let (Some(n), Some(e)) = (d(&self.n), d(&self.e)) else {
                    return false;
                };
                let params = if alg == "RS256" {
                    &signature::RSA_PKCS1_2048_8192_SHA256
                } else {
                    &signature::RSA_PSS_2048_8192_SHA256
                };
                signature::RsaPublicKeyComponents { n: &n, e: &e }
                    .verify(params, msg, sig)
                    .is_ok()
            }
            "ES256" | "ES384" => {
                let (Some(x), Some(y)) = (d(&self.x), d(&self.y)) else {
                    return false;
                };
                let mut point = vec![4u8];
                point.extend_from_slice(&x);
                point.extend_from_slice(&y);
                let params = if alg == "ES256" {
                    &signature::ECDSA_P256_SHA256_FIXED
                } else {
                    &signature::ECDSA_P384_SHA384_FIXED
                };
                UnparsedPublicKey::new(params, &point).verify(msg, sig).is_ok()
            }
            "EdDSA" => {
                let Some(x) = d(&self.x) else { return false };
                UnparsedPublicKey::new(&signature::ED25519, &x)
                    .verify(msg, sig)
                    .is_ok()
            }
            _ => false,
        }
    }
}

/// Fetches a URL's body (the issuer's metadata and key set). Supplied by the server, which owns HTTP.
pub type Fetch = Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;

/// Where an issuer's keys come from.
pub enum KeySource {
    /// A fixed set (a file, or tests).
    Static(Jwks),
    /// Fetched from `jwks_uri`, re-fetched on an unknown `kid` (at most once a minute) and hourly.
    Remote {
        /// The key-set URL from the issuer's metadata.
        jwks_uri: String,
        /// How to fetch.
        fetch: Fetch,
    },
}

impl std::fmt::Debug for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeySource::Static(k) => write!(f, "Static({} keys)", k.keys.len()),
            KeySource::Remote { jwks_uri, .. } => write!(f, "Remote({jwks_uri})"),
        }
    }
}

/// Discovers an issuer's `jwks_uri` from its RFC 8414 metadata (falling back to OpenID discovery),
/// and checks that the metadata names the same issuer (SEC-084): keys only ever come from the
/// authorization server the token claims.
pub fn discover(issuer: &str, fetch: &Fetch) -> Result<String, String> {
    let base = issuer.trim_end_matches('/');
    let candidates = [
        well_known(issuer, "oauth-authorization-server"),
        format!("{base}/.well-known/openid-configuration"),
    ];
    let mut last = String::new();
    for url in candidates {
        match fetch(&url).and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string())) {
            Ok(meta) => {
                if meta["issuer"].as_str() != Some(issuer) {
                    return Err(format!(
                        "metadata at {url} names issuer {:?}, not {issuer:?}",
                        meta["issuer"].as_str().unwrap_or("")
                    ));
                }
                return meta["jwks_uri"]
                    .as_str()
                    .map(String::from)
                    .ok_or_else(|| format!("metadata at {url} has no jwks_uri"));
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// RFC 8414 §3: the well-known path is inserted between the host and any path component.
fn well_known(issuer: &str, name: &str) -> String {
    let (scheme, rest) = issuer.split_once("://").unwrap_or(("https", issuer));
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        format!("{scheme}://{host}/.well-known/{name}")
    } else {
        format!("{scheme}://{host}/.well-known/{name}/{path}")
    }
}

struct Cached {
    jwks: Jwks,
    fetched: Option<Instant>,
}

/// An issuer's keys, with refresh.
pub struct Keys {
    source: KeySource,
    cached: Mutex<Cached>,
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.fmt(f)
    }
}

const REFETCH_MIN: Duration = Duration::from_secs(60);
const REFRESH: Duration = Duration::from_secs(3600);

impl Keys {
    /// Keys from `source`.
    pub fn new(source: KeySource) -> Self {
        let jwks = match &source {
            KeySource::Static(k) => k.clone(),
            KeySource::Remote { .. } => Jwks::default(),
        };
        Self {
            source,
            cached: Mutex::new(Cached { jwks, fetched: None }),
        }
    }

    fn refresh(&self, c: &mut Cached, force: bool) -> Result<(), TokenError> {
        let KeySource::Remote { jwks_uri, fetch } = &self.source else {
            return Ok(());
        };
        let due = match c.fetched {
            None => true,
            Some(t) if force => t.elapsed() >= REFETCH_MIN,
            Some(t) => t.elapsed() >= REFRESH,
        };
        if !due {
            return Ok(());
        }
        let body = fetch(jwks_uri).map_err(TokenError::Keys)?;
        c.jwks = serde_json::from_slice(&body).map_err(|e| TokenError::Keys(e.to_string()))?;
        c.fetched = Some(Instant::now());
        Ok(())
    }

    fn pick(jwks: &Jwks, kid: Option<&str>, alg: &str) -> Option<Jwk> {
        let fitting: Vec<&Jwk> = jwks.keys.iter().filter(|k| k.fits(alg)).collect();
        match kid {
            Some(kid) => fitting
                .into_iter()
                .find(|k| k.kid.as_deref() == Some(kid))
                .cloned(),
            // Without a `kid`, only an unambiguous key is used.
            None if fitting.len() == 1 => Some(fitting[0].clone()),
            None => None,
        }
    }

    /// The key for a token header, refreshing the set once if the `kid` is unknown.
    pub fn key(&self, kid: Option<&str>, alg: &str) -> Result<Jwk, TokenError> {
        let mut c = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh(&mut c, false)?;
        if let Some(k) = Self::pick(&c.jwks, kid, alg) {
            return Ok(k);
        }
        self.refresh(&mut c, true)?;
        Self::pick(&c.jwks, kid, alg).ok_or(TokenError::UnknownKey)
    }
}

/// The claims this server reads from a validated token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    /// Issuer.
    pub issuer: String,
    /// Subject.
    pub subject: String,
    /// The OAuth client: `client_id`, else `azp`.
    pub client_id: Option<String>,
    /// Granted scopes (`scope`, space-separated, or `scp`).
    pub scopes: Vec<String>,
    /// Expiry (Unix seconds).
    pub expires_at: u64,
    /// Every claim, for identity mapping.
    pub raw: serde_json::Map<String, Value>,
}

/// Validates tokens from one issuer for one resource.
#[derive(Debug)]
pub struct Validator {
    /// The issuer, compared exactly.
    pub issuer: String,
    /// Accepted audiences: this resource's identifiers.
    pub audiences: Vec<String>,
    /// The issuer's keys.
    pub keys: Keys,
    /// Clock skew tolerated, in seconds.
    pub leeway: u64,
}

fn part(s: &str) -> Result<Value, TokenError> {
    let bytes = b64::decode(s).ok_or(TokenError::Malformed)?;
    serde_json::from_slice(&bytes).map_err(|_| TokenError::Malformed)
}

/// Reads the unverified `iss` of a token, to choose its validator. Nothing else is trusted before the
/// signature is checked.
pub fn peek_issuer(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    part(payload).ok()?["iss"].as_str().map(String::from)
}

impl Validator {
    /// Validates `token` at Unix time `now`.
    pub fn validate(&self, token: &str, now: u64) -> Result<Claims, TokenError> {
        let mut it = token.split('.');
        let (Some(h), Some(p), Some(s), None) = (it.next(), it.next(), it.next(), it.next()) else {
            return Err(TokenError::Malformed);
        };
        let header = part(h)?;
        let alg = header["alg"].as_str().ok_or(TokenError::Malformed)?;
        if !ALGORITHMS.contains(&alg) {
            return Err(TokenError::Algorithm(alg.to_string()));
        }
        if header.get("crit").is_some() {
            // No critical extensions are understood (RFC 7515 §4.1.11).
            return Err(TokenError::Malformed);
        }
        if let Some(typ) = header["typ"].as_str() {
            let t = typ.to_ascii_lowercase();
            if !matches!(t.as_str(), "at+jwt" | "application/at+jwt" | "jwt") {
                return Err(TokenError::Type);
            }
        }
        let sig = b64::decode(s).ok_or(TokenError::Malformed)?;
        let key = self.keys.key(header["kid"].as_str(), alg)?;
        let signed = &token[..h.len() + 1 + p.len()];
        if !key.verify(alg, signed.as_bytes(), &sig) {
            return Err(TokenError::Signature);
        }
        let Value::Object(claims) = part(p)? else {
            return Err(TokenError::Malformed);
        };
        if claims.get("iss").and_then(Value::as_str) != Some(self.issuer.as_str()) {
            return Err(TokenError::Issuer);
        }
        let aud_ok = match claims.get("aud") {
            Some(Value::String(a)) => self.audiences.iter().any(|x| x == a),
            Some(Value::Array(v)) => v
                .iter()
                .filter_map(Value::as_str)
                .any(|a| self.audiences.iter().any(|x| x == a)),
            _ => false,
        };
        if !aud_ok {
            return Err(TokenError::Audience);
        }
        let exp = claims
            .get("exp")
            .and_then(Value::as_u64)
            .ok_or(TokenError::MissingClaim("exp"))?;
        if exp + self.leeway <= now {
            return Err(TokenError::Expired);
        }
        for c in ["nbf", "iat"] {
            if claims
                .get(c)
                .and_then(Value::as_u64)
                .is_some_and(|t| t > now + self.leeway)
            {
                return Err(TokenError::NotYetValid);
            }
        }
        let subject = claims
            .get("sub")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(TokenError::MissingClaim("sub"))?
            .to_string();
        let client_id = ["client_id", "azp"]
            .iter()
            .find_map(|k| claims.get(*k).and_then(Value::as_str))
            .map(String::from);
        let scopes = match (claims.get("scope"), claims.get("scp")) {
            (Some(Value::String(s)), _) => s.split_whitespace().map(String::from).collect(),
            (_, Some(Value::Array(v))) => v.iter().filter_map(Value::as_str).map(String::from).collect(),
            (_, Some(Value::String(s))) => s.split_whitespace().map(String::from).collect(),
            _ => Vec::new(),
        };
        Ok(Claims {
            issuer: self.issuer.clone(),
            subject,
            client_id,
            scopes,
            expires_at: exp,
            raw: claims,
        })
    }
}

/// Test and development helpers: an ES256 issuer that signs tokens.
pub mod testing {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

    /// A signing key with its public JWK.
    pub struct Signer {
        pair: EcdsaKeyPair,
        /// Key ID.
        pub kid: String,
        rng: SystemRandom,
    }

    impl std::fmt::Debug for Signer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "Signer({})", self.kid)
        }
    }

    impl Signer {
        /// A fresh P-256 key.
        pub fn new(kid: &str) -> Self {
            let rng = SystemRandom::new();
            let pkcs8 =
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).expect("key generation");
            let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
                .expect("key");
            Self {
                pair,
                kid: kid.into(),
                rng,
            }
        }

        /// The public key.
        pub fn jwk(&self) -> Jwk {
            let p = self.pair.public_key().as_ref();
            Jwk {
                kty: "EC".into(),
                kid: Some(self.kid.clone()),
                alg: Some("ES256".into()),
                use_: Some("sig".into()),
                crv: Some("P-256".into()),
                x: Some(b64::encode(&p[1..33])),
                y: Some(b64::encode(&p[33..65])),
                ..Default::default()
            }
        }

        /// Signs `claims` with header `typ: at+jwt`.
        pub fn sign(&self, claims: &Value) -> String {
            self.sign_with(
                &serde_json::json!({"alg": "ES256", "typ": "at+jwt", "kid": self.kid}),
                claims,
            )
        }

        /// Signs with an arbitrary header (the algorithm is always ES256).
        pub fn sign_with(&self, header: &Value, claims: &Value) -> String {
            let msg = format!(
                "{}.{}",
                b64::encode(header.to_string().as_bytes()),
                b64::encode(claims.to_string().as_bytes())
            );
            let sig = self.pair.sign(&self.rng, msg.as_bytes()).expect("sign");
            format!("{msg}.{}", b64::encode(sig.as_ref()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Signer;
    use super::*;
    use serde_json::json;

    const ISS: &str = "https://login.example.test";
    const AUD: &str = "https://cerag.example.test/mcp";

    fn validator(s: &Signer) -> Validator {
        Validator {
            issuer: ISS.into(),
            audiences: vec![AUD.into()],
            keys: Keys::new(KeySource::Static(Jwks { keys: vec![s.jwk()] })),
            leeway: 30,
        }
    }

    fn claims(now: u64) -> Value {
        json!({"iss": ISS, "aud": AUD, "sub": "u-1", "exp": now + 300, "iat": now, "scope": "cerag.read", "client_id": "https://app.example.test/client.json"})
    }

    #[test]
    fn a_valid_token_is_accepted() {
        let s = Signer::new("k1");
        let now = 1_800_000_000;
        let c = validator(&s).validate(&s.sign(&claims(now)), now).unwrap();
        assert_eq!(c.subject, "u-1");
        assert_eq!(c.scopes, ["cerag.read"]);
        assert_eq!(
            c.client_id.as_deref(),
            Some("https://app.example.test/client.json")
        );
        assert_eq!(peek_issuer(&s.sign(&claims(now))).as_deref(), Some(ISS));
    }

    #[test]
    fn every_bad_token_is_refused_for_its_reason() {
        let s = Signer::new("k1");
        let v = validator(&s);
        let now = 1_800_000_000;
        let with = |k: &str, val: Value| {
            let mut c = claims(now);
            c[k] = val;
            s.sign(&c)
        };
        assert_eq!(
            v.validate(&with("iss", json!("https://evil.test")), now),
            Err(TokenError::Issuer)
        );
        assert_eq!(
            v.validate(&with("aud", json!("https://other.test")), now),
            Err(TokenError::Audience)
        );
        assert!(v.validate(&with("aud", json!(["x", AUD])), now).is_ok());
        assert_eq!(
            v.validate(&with("exp", json!(now - 31)), now),
            Err(TokenError::Expired)
        );
        assert!(
            v.validate(&with("exp", json!(now - 10)), now).is_ok(),
            "within leeway"
        );
        assert_eq!(
            v.validate(&with("nbf", json!(now + 300)), now),
            Err(TokenError::NotYetValid)
        );
        assert_eq!(
            v.validate(&with("sub", json!("")), now),
            Err(TokenError::MissingClaim("sub"))
        );
        let mut no_exp = claims(now);
        no_exp.as_object_mut().unwrap().remove("exp");
        assert_eq!(
            v.validate(&s.sign(&no_exp), now),
            Err(TokenError::MissingClaim("exp"))
        );
        // Another key's signature.
        let other = Signer::new("k1");
        assert_eq!(
            v.validate(&other.sign(&claims(now)), now),
            Err(TokenError::Signature)
        );
        // Unknown kid.
        let stranger = Signer::new("k2");
        assert_eq!(
            v.validate(&stranger.sign(&claims(now)), now),
            Err(TokenError::UnknownKey)
        );
        // alg none and HMAC are refused before any key is used.
        let tok = s.sign(&claims(now));
        let mut parts: Vec<&str> = tok.split('.').collect();
        let none = b64::encode(br#"{"alg":"none","typ":"JWT"}"#);
        parts[0] = &none;
        assert_eq!(
            v.validate(&format!("{}.{}.", parts[0], parts[1]), now),
            Err(TokenError::Algorithm("none".into()))
        );
        let hs = b64::encode(br#"{"alg":"HS256","kid":"k1"}"#);
        assert_eq!(
            v.validate(&format!("{hs}.{}.{}", parts[1], parts[2]), now),
            Err(TokenError::Algorithm("HS256".into()))
        );
        // ID-token type and critical headers.
        let id = s.sign_with(
            &json!({"alg": "ES256", "kid": "k1", "typ": "id+jwt"}),
            &claims(now),
        );
        assert_eq!(v.validate(&id, now), Err(TokenError::Type));
        let crit = s.sign_with(
            &json!({"alg": "ES256", "kid": "k1", "crit": ["x"], "x": 1}),
            &claims(now),
        );
        assert_eq!(v.validate(&crit, now), Err(TokenError::Malformed));
        // Tampered payload under the original signature.
        let real: Vec<&str> = tok.split('.').collect();
        let admin = with("sub", json!("admin"));
        let tampered = format!("{}.{}.{}", real[0], admin.split('.').nth(1).unwrap(), real[2]);
        assert_eq!(v.validate(&tampered, now), Err(TokenError::Signature));
        assert_eq!(v.validate("a.b", now), Err(TokenError::Malformed));
    }

    #[test]
    fn remote_keys_are_fetched_from_the_issuers_own_metadata() {
        let s = Signer::new("k9");
        let jwks = serde_json::to_vec(&Jwks { keys: vec![s.jwk()] }).unwrap();
        let fetched = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = fetched.clone();
        let fetch: Fetch = Arc::new(move |url: &str| {
            log.lock().unwrap().push(url.to_string());
            match url {
                "https://login.example.test/.well-known/oauth-authorization-server" => Ok(
                    json!({"issuer": ISS, "jwks_uri": "https://login.example.test/keys"})
                        .to_string()
                        .into_bytes(),
                ),
                "https://login.example.test/keys" => Ok(jwks.clone()),
                _ => Err("404".into()),
            }
        });
        let uri = discover(ISS, &fetch).unwrap();
        let v = Validator {
            issuer: ISS.into(),
            audiences: vec![AUD.into()],
            keys: Keys::new(KeySource::Remote {
                jwks_uri: uri,
                fetch: fetch.clone(),
            }),
            leeway: 0,
        };
        let now = 1_800_000_000;
        assert!(v.validate(&s.sign(&claims(now)), now).is_ok());
        assert!(v.validate(&s.sign(&claims(now)), now).is_ok());
        assert_eq!(fetched.lock().unwrap().len(), 2, "metadata once, keys once");
        // Metadata naming another issuer is refused.
        let liar: Fetch = Arc::new(|_| {
            Ok(json!({"issuer": "https://evil.test", "jwks_uri": "x"})
                .to_string()
                .into_bytes())
        });
        assert!(discover(ISS, &liar).is_err());
        assert_eq!(
            well_known("https://idp.test/tenant/a", "oauth-authorization-server"),
            "https://idp.test/.well-known/oauth-authorization-server/tenant/a"
        );
    }
}
