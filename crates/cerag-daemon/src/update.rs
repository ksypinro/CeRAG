//! Signed updates (SEC-044, NFR-073).
//!
//! A release publishes, for each platform, the `cerag` binary and a minisign signature whose **trusted
//! comment** (signed with the binary) reads `cerag <version> <platform>`. `cerag update` installs a new
//! binary only when:
//!
//! 1. the signature verifies against a public key pinned in this binary ([`RELEASE_KEYS`]);
//! 2. the signed platform is this machine's ([`platform`]), so a binary for another platform cannot be
//!    swapped in;
//! 3. the signed version is newer than this one, unless a downgrade is explicitly allowed, so an old,
//!    validly signed binary cannot be replayed;
//! 4. the new binary runs and reports the signed version.
//!
//! The replacement is atomic (a rename in the same directory) and the previous binary is kept as
//! `cerag.old`. Nothing is downloaded here: the file comes from a release download or an air-gapped
//! bundle, so the same path works offline.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Public keys (minisign, base64) whose signatures `cerag update` accepts. Empty until the release key
/// is created (open decision in `docs/phase-status.yaml`): until then `cerag update` refuses to install.
pub const RELEASE_KEYS: &[&str] = &[];

/// This machine's platform label, as release assets name it: `<arch>-<os>`, for example
/// `aarch64-macos` or `x86_64-linux`.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

/// Why an update was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// No release key is pinned in this build.
    NoKeys,
    /// The signature is malformed or does not verify against any pinned key.
    BadSignature(String),
    /// The trusted comment is not `cerag <version> <platform>`.
    BadComment(String),
    /// Signed for another platform.
    WrongPlatform {
        /// Signed platform.
        signed: String,
        /// This platform.
        here: String,
    },
    /// Not newer than the running version.
    NotNewer {
        /// Signed version.
        signed: String,
        /// Running version.
        current: String,
    },
    /// Installing failed.
    Install(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateError::NoKeys => write!(
                f,
                "this build pins no release signing key, so it cannot verify updates; install the new \
                 version with the release instructions instead"
            ),
            UpdateError::BadSignature(e) => write!(f, "signature rejected: {e}"),
            UpdateError::BadComment(c) => {
                write!(f, "the signed comment `{c}` is not `cerag <version> <platform>`")
            }
            UpdateError::WrongPlatform { signed, here } => {
                write!(f, "the binary is for {signed}, this machine is {here}")
            }
            UpdateError::NotNewer { signed, current } => write!(
                f,
                "version {signed} is not newer than the installed {current} (use --allow-downgrade to \
                 install it anyway)"
            ),
            UpdateError::Install(e) => write!(f, "install failed: {e}"),
        }
    }
}

impl std::error::Error for UpdateError {}

/// A verified update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// Signed version.
    pub version: String,
    /// Signed platform.
    pub platform: String,
}

/// Parses `MAJOR.MINOR.PATCH[-pre]` into a comparable tuple; a pre-release sorts before its release.
fn version_key(v: &str) -> Option<(u64, u64, u64, bool, String)> {
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    let (a, b, c) = (it.next()??, it.next()??, it.next()??);
    if it.next().is_some() {
        return None;
    }
    Some((a, b, c, pre.is_none(), pre.unwrap_or("").to_string()))
}

/// Checks `binary` against `signature` (a minisign `.minisig` file's text) with `keys`.
pub fn verify(
    binary: &[u8],
    signature: &str,
    keys: &[&str],
    here: &str,
    current: &str,
    allow_downgrade: bool,
) -> Result<Verified, UpdateError> {
    if keys.is_empty() {
        return Err(UpdateError::NoKeys);
    }
    let sig = minisign_verify::Signature::decode(signature)
        .map_err(|e| UpdateError::BadSignature(e.to_string()))?;
    let mut last = String::from("no key matched");
    let ok = keys.iter().any(|k| {
        match minisign_verify::PublicKey::from_base64(k).and_then(|pk| pk.verify(binary, &sig, false)) {
            Ok(()) => true,
            Err(e) => {
                last = e.to_string();
                false
            }
        }
    });
    if !ok {
        return Err(UpdateError::BadSignature(last));
    }
    let comment = sig.trusted_comment().trim().to_string();
    let parts: Vec<&str> = comment.split_whitespace().collect();
    let [prog, version, plat] = parts.as_slice() else {
        return Err(UpdateError::BadComment(comment));
    };
    if *prog != "cerag" || version_key(version).is_none() {
        return Err(UpdateError::BadComment(comment));
    }
    if *plat != here {
        return Err(UpdateError::WrongPlatform {
            signed: plat.to_string(),
            here: here.to_string(),
        });
    }
    if !allow_downgrade && version_key(version) <= version_key(current) {
        return Err(UpdateError::NotNewer {
            signed: version.to_string(),
            current: current.to_string(),
        });
    }
    Ok(Verified {
        version: version.to_string(),
        platform: plat.to_string(),
    })
}

/// Installs a verified binary at `dest`: writes it beside `dest`, checks it reports the signed version,
/// keeps the old binary as `<dest>.old`, and renames the new one into place.
pub fn install(binary: &[u8], verified: &Verified, dest: &Path) -> Result<PathBuf, UpdateError> {
    let err = |e: std::io::Error| UpdateError::Install(e.to_string());
    let dir = dest
        .parent()
        .ok_or_else(|| UpdateError::Install("destination has no directory".into()))?;
    let name = dest
        .file_name()
        .ok_or_else(|| UpdateError::Install("destination has no file name".into()))?
        .to_string_lossy()
        .into_owned();
    let staged = dir.join(format!(".{name}.new"));
    std::fs::write(&staged, binary).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).map_err(err)?;
    }
    let out = Command::new(&staged).arg("--version").output();
    let expected = format!("cerag {}", verified.version);
    match out {
        Ok(o) if String::from_utf8_lossy(&o.stdout).trim() == expected => {}
        Ok(o) => {
            let _ = std::fs::remove_file(&staged);
            return Err(UpdateError::Install(format!(
                "the new binary reports `{}`, expected `{expected}`",
                String::from_utf8_lossy(&o.stdout).trim()
            )));
        }
        Err(e) => {
            let _ = std::fs::remove_file(&staged);
            return Err(UpdateError::Install(format!("the new binary does not run: {e}")));
        }
    }
    let old = dir.join(format!("{name}.old"));
    if dest.exists() {
        // Windows cannot replace a running executable, but it can rename one: move it aside first.
        #[cfg(windows)]
        {
            let _ = std::fs::remove_file(&old);
            std::fs::rename(dest, &old).map_err(err)?;
        }
        #[cfg(not(windows))]
        std::fs::copy(dest, &old).map_err(err)?;
    }
    std::fs::rename(&staged, dest).map_err(err)?;
    Ok(old)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keypair() -> (String, minisign::SecretKey) {
        let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        (kp.pk.to_base64(), kp.sk)
    }

    fn sign(sk: &minisign::SecretKey, data: &[u8], comment: &str) -> String {
        minisign::sign(None, sk, std::io::Cursor::new(data), Some(comment), Some("test"))
            .unwrap()
            .into_string()
    }

    #[test]
    fn only_signed_newer_binaries_for_this_platform_verify() {
        let (pk, sk) = keypair();
        let (other_pk, other_sk) = keypair();
        let bin = b"new binary".to_vec();
        let good = sign(&sk, &bin, "cerag 0.2.0 aarch64-macos");
        let keys = [pk.as_str()];
        let v = verify(&bin, &good, &keys, "aarch64-macos", "0.1.0", false).unwrap();
        assert_eq!(v.version, "0.2.0");
        // Any pinned key may sign.
        assert!(
            verify(
                &bin,
                &good,
                &[other_pk.as_str(), pk.as_str()],
                "aarch64-macos",
                "0.1.0",
                false
            )
            .is_ok()
        );
        // No pinned key.
        assert_eq!(
            verify(&bin, &good, &[], "aarch64-macos", "0.1.0", false),
            Err(UpdateError::NoKeys)
        );
        // Tampered binary, or signed by an unpinned key.
        assert!(matches!(
            verify(b"evil", &good, &keys, "aarch64-macos", "0.1.0", false),
            Err(UpdateError::BadSignature(_))
        ));
        let foreign = sign(&other_sk, &bin, "cerag 0.2.0 aarch64-macos");
        assert!(matches!(
            verify(&bin, &foreign, &keys, "aarch64-macos", "0.1.0", false),
            Err(UpdateError::BadSignature(_))
        ));
        // The trusted comment is signed: editing it breaks the signature.
        let edited = good.replace("cerag 0.2.0 aarch64-macos", "cerag 9.9.9 aarch64-macos");
        assert!(matches!(
            verify(&bin, &edited, &keys, "aarch64-macos", "0.1.0", false),
            Err(UpdateError::BadSignature(_))
        ));
        // Another platform.
        assert!(matches!(
            verify(&bin, &good, &keys, "x86_64-linux", "0.1.0", false),
            Err(UpdateError::WrongPlatform { .. })
        ));
        // Replay of an older or equal version.
        assert!(matches!(
            verify(&bin, &good, &keys, "aarch64-macos", "0.2.0", false),
            Err(UpdateError::NotNewer { .. })
        ));
        assert!(verify(&bin, &good, &keys, "aarch64-macos", "0.3.0", true).is_ok());
        // A comment that is not ours.
        let odd = sign(&sk, &bin, "timestamp:1 file:cerag");
        assert!(matches!(
            verify(&bin, &odd, &keys, "aarch64-macos", "0.1.0", false),
            Err(UpdateError::BadComment(_))
        ));
        assert!(matches!(
            verify(&bin, "not a signature", &keys, "aarch64-macos", "0.1.0", false),
            Err(UpdateError::BadSignature(_))
        ));
    }

    #[test]
    fn versions_order() {
        assert!(version_key("0.10.0") > version_key("0.9.9"));
        assert!(version_key("1.0.0") > version_key("1.0.0-rc.1"));
        assert!(version_key("1.0").is_none());
    }

    #[test]
    fn install_checks_the_new_binary_and_keeps_the_old() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("cerag");
        std::fs::write(&dest, "#!/bin/sh\necho cerag 0.1.0\n").unwrap();
        let v = Verified {
            version: "0.2.0".into(),
            platform: platform(),
        };
        // A binary that reports the wrong version is not installed.
        let wrong = b"#!/bin/sh\necho cerag 0.0.1\n";
        assert!(matches!(install(wrong, &v, &dest), Err(UpdateError::Install(_))));
        assert!(std::fs::read_to_string(&dest).unwrap().contains("0.1.0"));
        let right = b"#!/bin/sh\necho cerag 0.2.0\n";
        let old = install(right, &v, &dest).unwrap();
        assert!(std::fs::read_to_string(&dest).unwrap().contains("0.2.0"));
        assert!(std::fs::read_to_string(old).unwrap().contains("0.1.0"));
    }
}
