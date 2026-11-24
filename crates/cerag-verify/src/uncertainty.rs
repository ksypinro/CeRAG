//! The uncertainty statement (VER-080 to VER-083; control C-43): what the verification did not
//! establish, derived mechanically where possible, every statement labelled.

use crate::patch::Patch;
use crate::{GateId, GateResult, Status};
use serde::Serialize;

/// How a statement is known (VER-082).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    /// Verified by running it.
    VerifiedByExecution,
    /// Verified by static analysis.
    VerifiedByStaticAnalysis,
    /// Only reviewed (by a model or a person).
    ReviewedOnly,
    /// Not verified.
    NotVerified,
}

/// A statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Statement {
    /// Area (`platforms`, `runtime paths`, `call sites`, …).
    pub area: String,
    /// What.
    pub text: String,
    /// Label.
    pub label: Label,
}

fn st(area: &str, text: impl Into<String>, label: Label) -> Statement {
    Statement {
        area: area.into(),
        text: text.into(),
        label,
    }
}

/// Inputs the statement is derived from.
pub struct Inputs<'a> {
    /// The patch.
    pub patch: &'a Patch,
    /// Gate results.
    pub gates: &'a [GateResult],
    /// Uncovered changed lines (`path:line`), when coverage ran.
    pub uncovered: Option<&'a [String]>,
    /// The operating system and architecture tests ran on.
    pub platform: (&'a str, &'a str),
    /// Possible call sites of changed symbols the patch did not touch (`path:line symbol`).
    pub call_sites: &'a [String],
}

/// Builds the statement.
pub fn statement(i: &Inputs) -> Vec<Statement> {
    let mut out = Vec::new();
    let gate = |g: GateId| i.gates.iter().find(|x| x.gate == g);
    // What was verified, and how.
    for (g, label) in [
        (GateId::G2, Label::VerifiedByExecution),
        (GateId::G4, Label::VerifiedByExecution),
        (GateId::G5, Label::VerifiedByExecution),
        (GateId::G7, Label::VerifiedByStaticAnalysis),
        (GateId::G9, Label::VerifiedByStaticAnalysis),
    ] {
        if let Some(r) = gate(g) {
            let l = match r.status {
                Status::Passed | Status::Warning => label,
                Status::Skipped | Status::NotVerified | Status::Failed => Label::NotVerified,
            };
            out.push(st(
                "gates",
                format!("{:?} {}: {:?} ({})", g, g.name(), r.status, r.summary),
                l,
            ));
        }
    }
    if let Some(r) = gate(GateId::G12) {
        let label = if r.summary.starts_with("no review model") {
            Label::NotVerified
        } else {
            Label::ReviewedOnly
        };
        out.push(st(
            "review",
            format!("independent model review: {}", r.summary),
            label,
        ));
    }
    out.push(st(
        "review",
        "a code owner's review is still required (VER-075)",
        Label::NotVerified,
    ));
    out.push(st(
        "platforms",
        format!(
            "built and tested on {}/{} only; other operating systems and architectures were not",
            i.platform.0, i.platform.1
        ),
        Label::NotVerified,
    ));
    match i.uncovered {
        Some([]) => out.push(st(
            "runtime paths",
            "every changed executable line ran under the tests",
            Label::VerifiedByExecution,
        )),
        Some(u) => out.push(st(
            "runtime paths",
            format!(
                "{} changed line(s) never ran under the tests: {}",
                u.len(),
                u.iter().take(10).cloned().collect::<Vec<_>>().join(", ")
            ),
            Label::NotVerified,
        )),
        None => out.push(st(
            "runtime paths",
            "coverage was not measured: which changed lines ran is unknown",
            Label::NotVerified,
        )),
    }
    let full_test_command_ran = gate(GateId::G4).is_some_and(|result| {
        matches!(result.status, Status::Passed | Status::Warning | Status::Failed)
            && result.details["selection"]["scope"] == "the full test command from the base recipe"
    });
    out.push(if full_test_command_ran {
        st(
            "tests",
            "every test of the base recipe's test command was selected",
            Label::VerifiedByExecution,
        )
    } else {
        st(
            "tests",
            "execution of the full test command was not established",
            Label::NotVerified,
        )
    });
    // Derived from the changed lines.
    let added: Vec<(&str, &str)> = i
        .patch
        .files
        .iter()
        .flat_map(|c| c.added.iter().map(move |(_, l)| (c.path(), l.as_str())))
        .collect();
    let any = |ws: &[&str]| {
        added
            .iter()
            .filter(|(_, l)| ws.iter().any(|w| l.contains(w)))
            .map(|(p, _)| p.to_string())
            .collect::<std::collections::BTreeSet<_>>()
    };
    for (area, ws, text) in [
        (
            "conditional compilation",
            &[
                "#[cfg(",
                "#if ",
                "sys.platform",
                "os.name ==",
                "runtime.GOOS",
                "process.platform",
            ][..],
            "branches for other platforms or build configurations were not compiled or run",
        ),
        (
            "feature flags",
            &["feature_flag", "FEATURE_", "cfg(feature", "flags.", "is_enabled("][..],
            "behaviour behind feature flags not enabled in the tests was not run",
        ),
        (
            "external integrations",
            &[
                "mock.patch",
                "MagicMock",
                "jest.mock(",
                "vi.mock(",
                "httpretty",
                "responses.add(",
                "nock(",
            ][..],
            "external integrations were mocked in the tests",
        ),
        (
            "concurrency",
            &[
                "thread",
                "Thread(",
                "async ",
                "await ",
                "Mutex",
                "Lock(",
                "tokio::spawn",
                "go func",
            ][..],
            "concurrency under load was not tested",
        ),
        (
            "performance",
            &["for ", "while ", ".iter()", "sort("][..],
            "performance was not measured",
        ),
    ] {
        let files = any(ws);
        if !files.is_empty() {
            out.push(st(
                area,
                format!("{text} ({})", files.into_iter().collect::<Vec<_>>().join(", ")),
                Label::NotVerified,
            ));
        }
    }
    let migrations: Vec<&str> = i
        .patch
        .files
        .iter()
        .map(|c| c.path())
        .filter(|p| p.contains("migration") || p.ends_with(".sql"))
        .collect();
    if !migrations.is_empty() {
        out.push(st(
            "data migrations",
            format!(
                "migrations were not run against realistic data ({})",
                migrations.join(", ")
            ),
            Label::NotVerified,
        ));
    }
    let config: Vec<&str> = i
        .patch
        .files
        .iter()
        .map(|c| c.path())
        .filter(|p| {
            [".yaml", ".yml", ".toml", ".ini", ".cfg", ".json", ".env"]
                .iter()
                .any(|e| p.ends_with(e))
        })
        .collect();
    if !config.is_empty() {
        out.push(st(
            "configuration",
            format!(
                "configuration was not verified in its deployed environments ({})",
                config.join(", ")
            ),
            Label::NotVerified,
        ));
    }
    // VER-083: usages found only by text, which the patch did not update.
    if !i.call_sites.is_empty() {
        out.push(st("call sites", format!("possible call sites of changed symbols that the patch did not touch (found by text, as inferred edges): {}", i.call_sites.iter().take(10).cloned().collect::<Vec<_>>().join(", ")), Label::NotVerified));
    }
    out
}

/// Text matches of changed or removed exported symbols in files the patch did not touch.
pub fn call_sites(
    patch: &Patch,
    api: &[crate::extras::ApiChange],
    files: &[(String, String)],
) -> Vec<String> {
    let touched: Vec<&str> = patch.files.iter().map(|c| c.path()).collect();
    let mut out = Vec::new();
    for a in api.iter().filter(|a| a.breaking) {
        for (path, text) in files.iter().filter(|(p, _)| !touched.contains(&p.as_str())) {
            for (i, l) in text.lines().enumerate() {
                if l.contains(&format!("{}(", a.symbol))
                    || l.contains(&format!(".{}", a.symbol))
                    || l.contains(&format!("import {}", a.symbol))
                {
                    out.push(format!("{path}:{} {}", i + 1, a.symbol));
                }
            }
        }
    }
    out.truncate(50);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_are_derived_and_labelled() {
        let p = crate::patch::parse(
            "diff --git a/m.py b/m.py\n--- a/m.py\n+++ b/m.py\n@@ -1 +1,2 @@\n-x\n+if sys.platform == 'win32':\n+    t = threading.Thread(target=f)\n",
        );
        let s = statement(&Inputs {
            patch: &p,
            gates: &[],
            uncovered: Some(&["m.py:2".to_string()]),
            platform: ("macos", "aarch64"),
            call_sites: &["other.py:3 f".to_string()],
        });
        let areas: Vec<&str> = s.iter().map(|x| x.area.as_str()).collect();
        for a in [
            "platforms",
            "runtime paths",
            "conditional compilation",
            "concurrency",
            "call sites",
            "review",
        ] {
            assert!(areas.contains(&a), "{a} in {areas:?}");
        }
        assert!(
            s.iter()
                .filter(|x| x.area != "tests")
                .all(|x| x.label == Label::NotVerified)
        );
        let api = vec![crate::extras::ApiChange {
            path: "m.py".into(),
            symbol: "parse".into(),
            change: "changed".into(),
            breaking: true,
            before: None,
            after: None,
        }];
        let cs = call_sites(
            &p,
            &api,
            &[
                ("app.py".into(), "from m import parse\nx = parse(1)\n".into()),
                ("m.py".into(), "parse(2)".into()),
            ],
        );
        assert_eq!(cs, ["app.py:1 parse", "app.py:2 parse"]);
    }
}
