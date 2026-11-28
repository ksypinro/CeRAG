//! Attestations (VER-090 to VER-092; control C-44): an in-toto Statement v1 about the patch, in a
//! DSSE envelope signed with Ed25519.
//!
//! - **Subject:** the patch, by SHA-256. Any change to the patch changes the digest, so the
//!   attestation no longer verifies for it and the change must be verified again (VER-092).
//! - **Predicate:** the base commit, the verdict, every gate's result, tool versions, the environment,
//!   the generation and run ids, the model identifiers, and the authorship record's digest
//!   (VER-106).
//! - **Signature:** DSSE's pre-authentication encoding of the payload, signed with the verifier's
//!   Ed25519 key (`$CERAG_HOME/keys/attestation.pk8`, created on first use, owner-only). The public
//!   key is written next to it as PEM, so the signature can be checked with OpenSSL alone
//!   (`scripts/verify-attestation.sh`), independently of CERAG.

use crate::authz_b64;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The DSSE payload type.
pub const PAYLOAD_TYPE: &str = "application/vnd.in-toto+json";
/// CERAG's predicate type.
pub const PREDICATE_TYPE: &str = "https://cerag.dev/attestation/verification/v1";

/// SHA-256, lowercase hex.
pub fn sha256(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// DSSE's pre-authentication encoding.
pub fn pae(payload_type: &str, payload: &[u8]) -> Vec<u8> {
    let mut v = format!(
        "DSSEv1 {} {} {} ",
        payload_type.len(),
        payload_type,
        payload.len()
    )
    .into_bytes();
    v.extend_from_slice(payload);
    v
}

/// A DSSE envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Payload type.
    #[serde(rename = "payloadType")]
    pub payload_type: String,
    /// Base64 payload.
    pub payload: String,
    /// Signatures.
    pub signatures: Vec<Sig>,
}

/// One signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sig {
    /// Key id: SHA-256 of the raw public key, first 32 hex digits.
    pub keyid: String,
    /// Base64 signature.
    pub sig: String,
}

/// The verifier's signing key.
pub struct Signer {
    pair: Ed25519KeyPair,
    /// The PEM public key file.
    pub public_pem: PathBuf,
}

impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Signer {{ keyid: {} }}", self.keyid())
    }
}

/// Standard base64 with padding (for DSSE and PEM).
pub fn b64(bytes: &[u8]) -> String {
    let mut s: String = authz_b64::encode(bytes)
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    while !s.len().is_multiple_of(4) {
        s.push('=');
    }
    s
}

/// Decodes standard or URL-safe base64.
pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let u: String = s
        .trim()
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    authz_b64::decode(&u)
}

/// The PEM form of a raw Ed25519 public key (SubjectPublicKeyInfo).
pub fn public_pem(raw: &[u8]) -> String {
    let mut der = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    der.extend_from_slice(raw);
    format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        b64(&der)
    )
}

/// The raw key from a PEM Ed25519 public key.
pub fn raw_from_pem(pem: &str) -> Option<Vec<u8>> {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = unb64(&body)?;
    (der.len() == 44).then(|| der[12..].to_vec())
}

fn install(path: &Path, bytes: &[u8], replace: bool) -> Result<(), String> {
    use ring::rand::SecureRandom;
    use std::fs::{self, OpenOptions};
    use std::io::{ErrorKind, Write};
    use std::os::unix::fs::OpenOptionsExt;

    let mut nonce = [0; 18];
    ring::rand::SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|e| e.to_string())?;
    let staged = path.with_extension(authz_b64::encode(&nonce));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&staged)
        .map_err(|e| e.to_string())?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            if replace {
                fs::rename(&staged, path)
            } else {
                match fs::hard_link(&staged, path) {
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
                    result => result,
                }
            }
        });
    let _ = fs::remove_file(&staged);
    result.map_err(|e| e.to_string())
}

impl Signer {
    /// The key under `dir` (created owner-only on first use).
    pub fn load_or_create(dir: &Path) -> Result<Signer, String> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        let key = dir.join("attestation.pk8");
        if !key.exists() {
            let pk8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .map_err(|e| e.to_string())?;
            install(&key, pk8.as_ref(), false)?;
        }
        let m = std::fs::metadata(&key).map_err(|e| e.to_string())?;
        if m.permissions().mode() & 0o077 != 0 {
            return Err(format!("{}: readable by others; chmod 600 it", key.display()));
        }
        let bytes = std::fs::read(&key).map_err(|e| e.to_string())?;
        let pair = Ed25519KeyPair::from_pkcs8(&bytes).map_err(|e| e.to_string())?;
        let public_pem = dir.join("attestation.pub.pem");
        install(
            &public_pem,
            self::public_pem(pair.public_key().as_ref()).as_bytes(),
            true,
        )?;
        Ok(Signer { pair, public_pem })
    }

    /// The key id.
    pub fn keyid(&self) -> String {
        sha256(self.pair.public_key().as_ref())[..32].to_string()
    }

    /// Signs a statement.
    pub fn sign(&self, statement: &Value) -> Envelope {
        let payload = serde_json::to_vec(statement).unwrap_or_default();
        let sig = self.pair.sign(&pae(PAYLOAD_TYPE, &payload));
        Envelope {
            payload_type: PAYLOAD_TYPE.into(),
            payload: b64(&payload),
            signatures: vec![Sig {
                keyid: self.keyid(),
                sig: b64(sig.as_ref()),
            }],
        }
    }
}

/// Why an attestation does not verify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    /// The envelope or payload is malformed.
    Malformed(String),
    /// No signature verifies with the key.
    Signature,
    /// The patch is not the one attested (VER-092).
    Subject,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Invalid::Malformed(m) => write!(f, "malformed attestation: {m}"),
            Invalid::Signature => write!(f, "no valid signature"),
            Invalid::Subject => write!(f, "the patch differs from the attested one: verify again"),
        }
    }
}

/// Verifies an envelope with a raw public key, and that it attests `patch`. Returns the statement.
pub fn verify(env: &Envelope, public_raw: &[u8], patch: &[u8]) -> Result<Value, Invalid> {
    if env.payload_type != PAYLOAD_TYPE {
        return Err(Invalid::Malformed(format!("payload type {}", env.payload_type)));
    }
    let payload = unb64(&env.payload).ok_or_else(|| Invalid::Malformed("payload is not base64".into()))?;
    let key = UnparsedPublicKey::new(&ED25519, public_raw);
    let msg = pae(&env.payload_type, &payload);
    if !env
        .signatures
        .iter()
        .any(|s| unb64(&s.sig).is_some_and(|sig| key.verify(&msg, &sig).is_ok()))
    {
        return Err(Invalid::Signature);
    }
    let st: Value = serde_json::from_slice(&payload).map_err(|e| Invalid::Malformed(e.to_string()))?;
    let digest = st["subject"][0]["digest"]["sha256"].as_str().unwrap_or("");
    if digest != sha256(patch) {
        return Err(Invalid::Subject);
    }
    Ok(st)
}

/// The in-toto statement for a report.
pub fn statement(
    report: &crate::report::Report,
    report_bytes: &[u8],
    patch: &[u8],
    run_id: &str,
    generation: Option<&str>,
    models: &[String],
    authorship_digest: Option<&str>,
) -> Value {
    json!({
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [{ "name": "patch", "digest": { "sha256": sha256(patch) } }],
        "predicateType": PREDICATE_TYPE,
        "predicate": {
            "base_commit": report.base_commit,
            "verdict": report.verdict,
            "elevated_review": report.elevated_review,
            "gates": report.gates.iter().map(|g| json!({ "gate": g.gate, "status": g.status, "mode": g.mode })).collect::<Vec<_>>(),
            "tool_versions": { "cerag": report.environment.cerag, "runtimes": report.environment.runtimes },
            "environment": { "os": report.environment.os, "arch": report.environment.arch, "runner": report.environment.runner, "seeds": report.seeds },
            "generation_id": generation,
            "run_id": run_id,
            "models": models,
            "authorship_sha256": authorship_digest,
            "report_sha256": sha256(report_bytes),
            "human_review_required": report.advanced.human_review_required,
            "human_security_review_required": report.advanced.human_security_review_required,
            "not_verified": report.advanced.not_verified.iter().filter(|s| s.label == crate::uncertainty::Label::NotVerified).count(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_signers_use_the_same_trusted_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let ids = std::thread::scope(|scope| {
            let signers = (0..8)
                .map(|_| scope.spawn(|| Signer::load_or_create(path).unwrap().keyid()))
                .collect::<Vec<_>>();
            signers
                .into_iter()
                .map(|signer| signer.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(ids.iter().all(|id| id == &ids[0]));
    }

    #[test]
    fn attestations_sign_and_verify_and_any_change_invalidates_them() {
        let dir = tempfile::tempdir().unwrap();
        let s = Signer::load_or_create(dir.path()).unwrap();
        let patch = b"diff --git a/x b/x\n";
        let st = json!({ "_type": "https://in-toto.io/Statement/v1", "subject": [{ "name": "patch", "digest": { "sha256": sha256(patch) } }], "predicateType": PREDICATE_TYPE, "predicate": { "verdict": "pass" } });
        let env = s.sign(&st);
        let raw = raw_from_pem(&std::fs::read_to_string(&s.public_pem).unwrap()).unwrap();
        assert_eq!(verify(&env, &raw, patch).unwrap()["predicate"]["verdict"], "pass");
        assert_eq!(
            verify(&env, &raw, b"diff --git a/x b/y\n"),
            Err(Invalid::Subject),
            "a changed patch needs re-verification"
        );
        let mut forged = env.clone();
        forged.payload = b64(br#"{"subject":[{"digest":{"sha256":"x"}}],"predicate":{"verdict":"pass"}}"#);
        assert_eq!(verify(&forged, &raw, patch), Err(Invalid::Signature));
        let other = Signer::load_or_create(&dir.path().join("other")).unwrap();
        let raw2 = raw_from_pem(&std::fs::read_to_string(&other.public_pem).unwrap()).unwrap();
        assert_eq!(verify(&env, &raw2, patch), Err(Invalid::Signature));
        assert_eq!(
            Signer::load_or_create(dir.path()).unwrap().keyid(),
            s.keyid(),
            "the key is kept"
        );
    }

    #[test]
    fn openssl_verifies_the_signature_independently() {
        if std::process::Command::new("openssl")
            .arg("version")
            .output()
            .map(|o| !String::from_utf8_lossy(&o.stdout).starts_with("OpenSSL 3"))
            .unwrap_or(true)
        {
            eprintln!("skipped: OpenSSL 3 not on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let s = Signer::load_or_create(dir.path()).unwrap();
        let env = s.sign(&json!({ "subject": [], "predicate": {} }));
        let payload = unb64(&env.payload).unwrap();
        std::fs::write(dir.path().join("pae"), pae(PAYLOAD_TYPE, &payload)).unwrap();
        std::fs::write(dir.path().join("sig"), unb64(&env.signatures[0].sig).unwrap()).unwrap();
        let ok = std::process::Command::new("openssl")
            .args(["pkeyutl", "-verify", "-pubin", "-inkey"])
            .arg(&s.public_pem)
            .args(["-rawin", "-in"])
            .arg(dir.path().join("pae"))
            .arg("-sigfile")
            .arg(dir.path().join("sig"))
            .output()
            .unwrap();
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    }
}
