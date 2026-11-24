//! The verification report (VER-004, VER-006, VER-026, VER-027): the report object BP-40 consumes,
//! findings as SARIF 2.1.0, test runs as JUnit XML. Signing the report is BP-40's attestation.

use crate::extras::{ApiChange, Duplicate};
use crate::tamper::Level;
use crate::{GateResult, Kind, Verdict};
use cerag_buildenv::tests_output::{Counts, Outcome};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// One recorded run.
#[derive(Debug, Clone, Serialize)]
pub struct RunRecord {
    /// What it was for (`tests`, `build`, `lint`, `tests-retry`).
    pub name: String,
    /// Tree (`base`, `patched`, `replay`, `new-tests-on-base`).
    pub tree: String,
    /// Command.
    pub command: String,
    /// Exit code.
    pub code: Option<i32>,
    /// Whether the runner terminated the command before it finished.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub killed: bool,
    /// Wall-clock time, milliseconds.
    pub wall_ms: u64,
    /// Counts.
    pub counts: Option<Counts>,
    /// Per-test outcomes.
    pub tests: Vec<(String, Outcome)>,
    /// The full log: path and hash.
    pub log: String,
}

/// Collected tests before and after (VER-026).
#[derive(Debug, Clone, Default, Serialize)]
pub struct TestCounts {
    /// On the base.
    pub before: Option<usize>,
    /// With the patch.
    pub after: Option<usize>,
    /// Tests on the base that did not run with the patch.
    pub disappeared: Vec<String>,
}

/// Where tests ran (VER-027) and with what (VER-006).
#[derive(Debug, Clone, Serialize)]
pub struct Environment {
    /// Operating system.
    pub os: String,
    /// Architecture.
    pub arch: String,
    /// Toolchain versions.
    pub runtimes: BTreeMap<String, String>,
    /// The runner.
    pub runner: String,
    /// CERAG's version.
    pub cerag: String,
}

impl Environment {
    /// This machine's.
    pub fn here(runner: String) -> Environment {
        Environment {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            runtimes: cerag_buildenv::host::detect().versions,
            runner,
            cerag: env!("CARGO_PKG_VERSION").into(),
        }
    }
}

/// The report.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// Format version.
    pub version: u32,
    /// Verdict.
    pub verdict: Verdict,
    /// Needs elevated human review (configuration or existing tests changed, warnings).
    pub elevated_review: bool,
    /// Declared kind.
    pub kind: Kind,
    /// Base commit.
    pub base_commit: String,
    /// Hash of the patch.
    pub patch_blake3: String,
    /// The recipe's commands.
    pub recipe: BTreeMap<String, String>,
    /// Where the recipe came from.
    pub recipe_source: String,
    /// Gates.
    pub gates: Vec<GateResult>,
    /// Every run.
    pub runs: Vec<RunRecord>,
    /// Collected tests.
    pub test_counts: TestCounts,
    /// API changes (VER-013).
    pub api: Vec<ApiChange>,
    /// Near-duplicates (VER-014).
    pub duplicates: Vec<Duplicate>,
    /// Environment.
    pub environment: Environment,
    /// Seeds and fixed variables.
    pub seeds: BTreeMap<String, String>,
    /// Total time, milliseconds.
    pub duration_ms: u64,
    /// How security was assessed (VER-104): a functional pass is never a security pass.
    pub security_assessment: String,
    /// The bill-of-materials difference (VER-056).
    pub sbom: crate::deps::SbomDiff,
    /// Coverage, adequacy, behaviour, scope, review and the uncertainty statement (BP-40).
    pub advanced: crate::advanced::Outcome,
}

impl Report {
    /// A one-line summary per gate.
    pub fn summary(&self) -> String {
        let mut s = format!(
            "verdict: {:?}{}\n",
            self.verdict,
            if self.elevated_review {
                " (elevated review)"
            } else {
                ""
            }
        );
        for g in &self.gates {
            s.push_str(&format!(
                "  {:?} {:<22} {:?} ({:?}): {}\n",
                g.gate,
                g.gate.name(),
                g.status,
                g.mode,
                g.summary
            ));
        }
        s
    }

    /// Findings as SARIF 2.1.0.
    pub fn sarif(&self) -> Value {
        let mut results = Vec::new();
        let mut rules: BTreeMap<String, Value> = BTreeMap::new();
        for g in &self.gates {
            for f in &g.findings {
                rules.entry(f.rule.clone()).or_insert_with(
                    || json!({ "id": f.rule, "properties": { "gate": format!("{:?}", g.gate) } }),
                );
                let level = match f.level {
                    Level::Error => "error",
                    Level::Warning => "warning",
                    Level::Note => "note",
                };
                let mut r = json!({ "ruleId": f.rule, "level": level, "message": { "text": f.message } });
                if !f.path.is_empty() && !f.path.starts_with('(') {
                    let mut loc = json!({ "physicalLocation": { "artifactLocation": { "uri": f.path } } });
                    if let Some(l) = f.line {
                        loc["physicalLocation"]["region"] = json!({ "startLine": l.max(1) });
                    }
                    r["locations"] = json!([loc]);
                }
                if f.before.is_some() || f.after.is_some() {
                    r["properties"] = json!({ "before": f.before, "after": f.after });
                }
                results.push(r);
            }
        }
        json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [{
                "tool": { "driver": { "name": "cerag-verify", "version": self.environment.cerag, "rules": rules.into_values().collect::<Vec<_>>() } },
                "versionControlProvenance": [{ "revisionId": self.base_commit }],
                "results": results,
            }]
        })
    }

    /// Test runs as JUnit XML, one suite per run.
    pub fn junit(&self) -> String {
        let esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
        };
        let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n");
        for r in self.runs.iter().filter(|r| !r.tests.is_empty()) {
            let fails = r.tests.iter().filter(|(_, o)| *o == Outcome::Failed).count();
            let skips = r.tests.iter().filter(|(_, o)| *o == Outcome::Skipped).count();
            x.push_str(&format!("  <testsuite name=\"{}:{}\" tests=\"{}\" failures=\"{fails}\" skipped=\"{skips}\" time=\"{:.3}\">\n", esc(&r.name), esc(&r.tree), r.tests.len(), r.wall_ms as f64 / 1000.0));
            for (id, o) in &r.tests {
                x.push_str(&format!(
                    "    <testcase name=\"{}\" classname=\"{}\"",
                    esc(id),
                    esc(&r.tree)
                ));
                match o {
                    Outcome::Passed => x.push_str("/>\n"),
                    Outcome::Failed => x.push_str(&format!(
                        "><failure message=\"failed\">see {}</failure></testcase>\n",
                        esc(&r.log)
                    )),
                    Outcome::Skipped => x.push_str("><skipped/></testcase>\n"),
                }
            }
            x.push_str("  </testsuite>\n");
        }
        x.push_str("</testsuites>\n");
        x
    }
}
