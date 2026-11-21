//! Sandbox images (SEC-045): built from pinned bases, with no network, and scanned.
//!
//! - **Pinned bases.** Every `FROM` names its base by digest.
//! - **Builds** run with `--network none` and `--pull=false`. An environment snapshot from BP-35 goes
//!   in as files (`COPY`), so nothing is fetched while building.
//! - **Scanning** uses Trivy's JSON report, summarised per severity, and gated: an image with a
//!   critical vulnerability that has a fixed version is refused.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Bases named by a Containerfile's `FROM` lines that are not pinned by digest.
pub fn unpinned_bases(containerfile: &str) -> Vec<String> {
    containerfile
        .lines()
        .map(str::trim)
        .filter(|l| l.len() > 5 && l[..5].eq_ignore_ascii_case("FROM "))
        .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
        .filter(|base| base != "scratch" && !crate::container::pinned(base))
        .collect()
}

/// Builds an image from a context directory and a Containerfile. Returns the image id.
pub fn build(context: &Path, containerfile: &str, tag: &str) -> Result<String, String> {
    let bad = unpinned_bases(containerfile);
    if !bad.is_empty() {
        return Err(format!("unpinned base image(s): {} (SEC-045)", bad.join(", ")));
    }
    let file = context.join(".cerag-Containerfile");
    std::fs::write(&file, containerfile).map_err(|e| e.to_string())?;
    let o = std::process::Command::new("docker")
        .args([
            "build",
            "--pull=false",
            "--network",
            "none",
            "--quiet",
            "--label",
            "cerag.sandbox=1",
            "-t",
            tag,
            "-f",
        ])
        .arg(&file)
        .arg(context)
        .output()
        .map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&file);
    let o = o?;
    if !o.status.success() {
        return Err(format!(
            "docker build: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// A vulnerability finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Advisory id.
    pub id: String,
    /// Package.
    pub package: String,
    /// Installed version.
    pub installed: String,
    /// Fixed version, when there is one.
    pub fixed: Option<String>,
    /// `CRITICAL`, `HIGH`, `MEDIUM`, `LOW` or `UNKNOWN`.
    pub severity: String,
}

/// A scan's summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scan {
    /// Findings per severity.
    pub by_severity: BTreeMap<String, usize>,
    /// Findings per severity that have a fixed version.
    pub fixable: BTreeMap<String, usize>,
    /// The critical findings.
    pub critical: Vec<Finding>,
}

impl Scan {
    /// The gate: no critical finding with a fix available.
    pub fn passes(&self) -> bool {
        self.fixable.get("CRITICAL").copied().unwrap_or(0) == 0
    }
}

/// Reads a Trivy JSON report.
pub fn parse_trivy(json: &str) -> Result<Scan, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut s = Scan::default();
    for r in v["Results"].as_array().into_iter().flatten() {
        for f in r["Vulnerabilities"].as_array().into_iter().flatten() {
            let sev = f["Severity"].as_str().unwrap_or("UNKNOWN").to_string();
            let fixed = f["FixedVersion"]
                .as_str()
                .filter(|x| !x.is_empty())
                .map(str::to_string);
            *s.by_severity.entry(sev.clone()).or_default() += 1;
            if fixed.is_some() {
                *s.fixable.entry(sev.clone()).or_default() += 1;
            }
            if sev == "CRITICAL" {
                s.critical.push(Finding {
                    id: f["VulnerabilityID"].as_str().unwrap_or("").into(),
                    package: f["PkgName"].as_str().unwrap_or("").into(),
                    installed: f["InstalledVersion"].as_str().unwrap_or("").into(),
                    fixed,
                    severity: sev,
                });
            }
        }
    }
    Ok(s)
}

/// Scans a local image with Trivy. `offline` uses the vulnerability database already on disk.
pub fn scan(image: &str, offline: bool) -> Result<Scan, String> {
    let mut c = std::process::Command::new("trivy");
    c.args(["image", "--quiet", "--format", "json", "--scanners", "vuln"]);
    if offline {
        c.args(["--skip-db-update", "--offline-scan"]);
    }
    let o = c.arg(image).output().map_err(|e| format!("trivy: {e}"))?;
    if !o.status.success() {
        return Err(format!("trivy: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    parse_trivy(&String::from_utf8_lossy(&o.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bases_must_be_pinned() {
        let f = "FROM node@sha256:d6aa754f16b3197301076f047b5def2f02ea1dbbc2ca920407d46d7ec7f87b20 AS base\nRUN true\nfrom python:3.13-slim\nFROM scratch\n";
        assert_eq!(unpinned_bases(f), ["python:3.13-slim"]);
    }

    #[test]
    fn reports_are_summarised_and_gated() {
        let json = r#"{"Results":[{"Vulnerabilities":[
            {"VulnerabilityID":"CVE-1","PkgName":"zlib","InstalledVersion":"1","FixedVersion":"2","Severity":"CRITICAL"},
            {"VulnerabilityID":"CVE-2","PkgName":"libc","InstalledVersion":"1","FixedVersion":"","Severity":"CRITICAL"},
            {"VulnerabilityID":"CVE-3","PkgName":"x","InstalledVersion":"1","Severity":"LOW"}]},{"Vulnerabilities":null}]}"#;
        let s = parse_trivy(json).unwrap();
        assert_eq!(s.by_severity["CRITICAL"], 2);
        assert_eq!(s.fixable["CRITICAL"], 1);
        assert_eq!(s.critical.len(), 2);
        assert!(!s.passes(), "a fixable critical fails the gate");
        let ok = parse_trivy(r#"{"Results":[{"Vulnerabilities":[{"VulnerabilityID":"CVE-2","PkgName":"libc","Severity":"CRITICAL"}]}]}"#).unwrap();
        assert!(ok.passes(), "an unfixed critical is reported, not gated");
    }
}
