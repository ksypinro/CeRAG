//! Self-hosted weights and the air-gapped bundle (BP-29: RET-035, SEC-042, NFR-073).
//!
//! A bundle is a directory with `cerag-model.json` and the files it lists. Loading checks:
//! - **Formats that cannot run code (SEC-042).** Weights are safetensors, GGUF or ONNX; tokenizer and
//!   configuration files are JSON or plain text. Pickle-based formats (`.bin`, `.pt`, `.pth`, `.ckpt`,
//!   `.pkl`) and anything unlisted are refused.
//! - **Pinned by hash.** Every file's BLAKE3 matches the manifest; the model's version is the hash of
//!   the manifest's file list, so a different file is a different model.
//! - **Licence (RET-035).** The licence and whether it allows commercial use are recorded; a
//!   non-commercial model may be evaluated but never made a default.
//!
//! `cerag models bundle DIR` writes the manifest for a directory of weights; `cerag models verify DIR`
//! checks one. A self-hosted server (text-embeddings-inference) is pointed at a verified bundle, on a
//! network with no egress.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// File name of a bundle's manifest.
pub const MANIFEST: &str = "cerag-model.json";

/// One file in a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleFile {
    /// Path relative to the bundle.
    pub path: String,
    /// BLAKE3, hex.
    pub blake3: String,
    /// Bytes.
    pub bytes: u64,
}

/// A bundle's manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    /// Model id (`BAAI/bge-small-en-v1.5`).
    pub model: String,
    /// SPDX licence.
    pub licence: String,
    /// Whether the licence allows commercial use.
    pub commercial_use: bool,
    /// Embedding dimensions.
    pub dimensions: u32,
    /// Files.
    pub files: Vec<BundleFile>,
}

/// Extensions of weight files that cannot execute code when loaded.
pub const SAFE_WEIGHTS: [&str; 3] = ["safetensors", "gguf", "onnx"];
/// Extensions of other files a bundle may hold.
pub const SAFE_OTHER: [&str; 4] = ["json", "txt", "model", "md"];
/// Extensions refused outright: pickle-based formats run code when loaded.
pub const UNSAFE: [&str; 6] = ["bin", "pt", "pth", "ckpt", "pkl", "pickle"];

fn ext(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn hash_file(p: &Path) -> std::io::Result<(String, u64)> {
    let mut h = blake3::Hasher::new();
    let mut f = std::fs::File::open(p)?;
    let n = std::io::copy(&mut f, &mut h)?;
    Ok((h.finalize().to_hex().to_string(), n))
}

impl Bundle {
    /// The model version: the hash of the file list, so any change of weights is a new version.
    pub fn version(&self) -> String {
        let mut h = blake3::Hasher::new_derive_key("cerag model bundle v1");
        for f in &self.files {
            h.update(f.path.as_bytes());
            h.update(b"\0");
            h.update(f.blake3.as_bytes());
            h.update(b"\n");
        }
        h.finalize().to_hex()[..16].to_string()
    }

    /// Writes the manifest for the files of `dir` (recursively). Refuses unsafe or unknown formats and a
    /// directory without weights.
    pub fn create(
        dir: &Path,
        model: &str,
        licence: &str,
        commercial_use: bool,
        dimensions: u32,
    ) -> Result<Self, String> {
        let mut files = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))? {
                let p = e.map_err(|e| e.to_string())?.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let rel = p
                    .strip_prefix(dir)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel == MANIFEST || rel.starts_with('.') {
                    continue;
                }
                check_format(&rel)?;
                let (blake3, bytes) = hash_file(&p).map_err(|e| format!("{rel}: {e}"))?;
                files.push(BundleFile {
                    path: rel,
                    blake3,
                    bytes,
                });
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        if !files
            .iter()
            .any(|f| SAFE_WEIGHTS.contains(&ext(&f.path).as_str()))
        {
            return Err("no weights in a safe format (safetensors, gguf, onnx)".into());
        }
        let b = Self {
            model: model.into(),
            licence: licence.into(),
            commercial_use,
            dimensions,
            files,
        };
        std::fs::write(
            dir.join(MANIFEST),
            serde_json::to_string_pretty(&b).map_err(|e| e.to_string())? + "\n",
        )
        .map_err(|e| e.to_string())?;
        Ok(b)
    }

    /// Reads and verifies a bundle: formats, every hash and size, nothing unlisted.
    pub fn verify(dir: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(dir.join(MANIFEST)).map_err(|e| format!("{MANIFEST}: {e}"))?;
        let b: Self = serde_json::from_str(&text).map_err(|e| format!("{MANIFEST}: {e}"))?;
        for f in &b.files {
            check_format(&f.path)?;
            if f.path.contains("..") || f.path.starts_with('/') {
                return Err(format!("{}: path outside the bundle", f.path));
            }
            let (h, n) = hash_file(&dir.join(&f.path)).map_err(|e| format!("{}: {e}", f.path))?;
            if h != f.blake3 || n != f.bytes {
                return Err(format!("{}: does not match its pinned hash", f.path));
            }
        }
        // Nothing beside the listed files (an unlisted file could be loaded by a server).
        let listed: std::collections::BTreeSet<&str> = b.files.iter().map(|f| f.path.as_str()).collect();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).map_err(|e| e.to_string())? {
                let p = e.map_err(|e| e.to_string())?.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let rel = p
                    .strip_prefix(dir)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel != MANIFEST && !listed.contains(rel.as_str()) {
                    return Err(format!("{rel}: not in the manifest"));
                }
            }
        }
        Ok(b)
    }

    /// Whether the bundle may be a default model (RET-035).
    pub fn may_be_default(&self) -> bool {
        self.commercial_use
    }
}

fn check_format(path: &str) -> Result<(), String> {
    let e = ext(path);
    if UNSAFE.contains(&e.as_str()) {
        return Err(format!(
            "{path}: .{e} files can execute code when loaded (SEC-042)"
        ));
    }
    if !SAFE_WEIGHTS.contains(&e.as_str()) && !SAFE_OTHER.contains(&e.as_str()) {
        return Err(format!("{path}: .{e} is not an allowed format"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundles_pin_hashes_and_refuse_executable_formats() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("model.safetensors"), b"weights").unwrap();
        std::fs::write(d.path().join("tokenizer.json"), b"{}").unwrap();
        let b = Bundle::create(d.path(), "acme/embed", "MIT", true, 384).unwrap();
        assert_eq!(b.files.len(), 2);
        assert!(b.may_be_default());
        let v = Bundle::verify(d.path()).unwrap();
        assert_eq!(v.version(), b.version());
        // A changed weight fails.
        std::fs::write(d.path().join("model.safetensors"), b"weightz").unwrap();
        assert!(Bundle::verify(d.path()).unwrap_err().contains("pinned hash"));
        std::fs::write(d.path().join("model.safetensors"), b"weights").unwrap();
        // An extra file fails.
        std::fs::write(d.path().join("extra.json"), b"{}").unwrap();
        assert!(
            Bundle::verify(d.path())
                .unwrap_err()
                .contains("not in the manifest")
        );
        std::fs::remove_file(d.path().join("extra.json")).unwrap();
        Bundle::verify(d.path()).unwrap();
        // Pickle formats are refused.
        let p = tempfile::tempdir().unwrap();
        std::fs::write(p.path().join("pytorch_model.bin"), b"x").unwrap();
        assert!(
            Bundle::create(p.path(), "m", "MIT", true, 8)
                .unwrap_err()
                .contains("execute code")
        );
        // A non-commercial licence may not be a default.
        let n = tempfile::tempdir().unwrap();
        std::fs::write(n.path().join("w.gguf"), b"x").unwrap();
        assert!(
            !Bundle::create(n.path(), "m", "CC-BY-NC-4.0", false, 8)
                .unwrap()
                .may_be_default()
        );
    }
}
