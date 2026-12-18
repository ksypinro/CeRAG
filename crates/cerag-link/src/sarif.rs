//! Data-flow results from external analysers, read from SARIF 2.1.0 (GRA-025, GRA-035).
//!
//! CERAG does no inter-procedural data-flow analysis of its own: flows come only from an external
//! analyser (CodeQL, Joern, Semgrep) that writes SARIF. Each result with a code flow becomes a list of
//! steps (path, line, column); the catalog's inference layer anchors each step to its enclosing
//! symbol. The tier follows what the analyser guarantees ([`guarantee`]).

use crate::model::Tier;
use serde_json::Value;

/// One step of a flow.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Step {
    /// Repository-relative path.
    pub path: String,
    /// 1-based line.
    pub line: u32,
    /// 1-based column, 0 when absent.
    pub column: u32,
}

/// One reported flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    /// The analyser (`tool.driver.name`).
    pub tool: String,
    /// Its version, when recorded.
    pub version: String,
    /// The rule (query) identifier.
    pub rule: String,
    /// The rule is a security query (tagged `security`, or has a `security-severity`): the flow is a
    /// taint flow from a source to a sink.
    pub security: bool,
    /// Source first, sink last.
    pub steps: Vec<Step>,
}

/// What a file held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Flows, in file order.
    pub flows: Vec<Flow>,
    /// Results without a code flow (not data-flow results).
    pub without_flow: usize,
    /// Results whose locations could not be read.
    pub unreadable: usize,
    /// Languages the runs declare (`properties.languages`, or CodeQL's `semmle.sourceLanguage`).
    pub languages: Vec<String>,
}

/// The tier an analyser's flows are recorded at, by what it guarantees.
///
/// - CodeQL on a compiled language (C, C++, C#, Go, Java, Kotlin, Swift, Rust) builds its database
///   from the compiler's view of the program, so each step is a compiler-resolved data-flow edge:
///   `exact`. On Python, JavaScript, TypeScript and Ruby its call resolution is an approximation of
///   dynamic dispatch: `inferred`.
/// - Joern's code property graph resolves calls heuristically in dynamic languages and without type
///   information in many front ends: `inferred`.
/// - Semgrep's taint mode is per file (Community Edition) or approximate across files: `inferred`.
/// - Any other analyser: `inferred`.
pub fn guarantee(tool: &str, language: Option<&str>) -> Tier {
    let tool = tool.to_ascii_lowercase();
    let compiled = language.is_some_and(|l| {
        matches!(
            l.to_ascii_lowercase().as_str(),
            "c" | "cpp" | "c++" | "csharp" | "c#" | "go" | "java" | "kotlin" | "swift" | "rust"
        )
    });
    if tool.contains("codeql") && compiled {
        Tier::Exact
    } else {
        Tier::Inferred
    }
}

/// Strips a SARIF artifact URI to a repository-relative path: `file://` and percent escapes are
/// decoded, and `root` (the repository's absolute path, when the URI is absolute) removed.
pub fn relative(uri: &str, root: &str) -> Option<String> {
    let raw = uri.strip_prefix("file://").unwrap_or(uri);
    let mut out = Vec::with_capacity(raw.len());
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&raw[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    let root = root.trim_end_matches('/');
    let s = if !root.is_empty() && s.starts_with('/') {
        s.strip_prefix(root)?.trim_start_matches('/').to_string()
    } else {
        s.trim_start_matches("./").to_string()
    };
    if s.is_empty() || s.starts_with('/') || s.split('/').any(|p| p == "..") {
        return None;
    }
    Some(s)
}

fn step(loc: &Value, root: &str) -> Option<Step> {
    let phys = loc.get("location").unwrap_or(loc).get("physicalLocation")?;
    let uri = phys.get("artifactLocation")?.get("uri")?.as_str()?;
    let region = phys.get("region")?;
    Some(Step {
        path: relative(uri, root)?,
        line: region.get("startLine")?.as_u64()? as u32,
        column: region.get("startColumn").and_then(Value::as_u64).unwrap_or(0) as u32,
    })
}

fn security_rule(rule: Option<&Value>) -> bool {
    let Some(p) = rule.and_then(|r| r.get("properties")) else {
        return false;
    };
    p.get("security-severity").is_some()
        || p.get("tags")
            .and_then(Value::as_array)
            .is_some_and(|t| t.iter().any(|x| x.as_str() == Some("security")))
}

/// Reads a SARIF log. `root` is the repository's absolute path, used for absolute URIs.
pub fn read(text: &str, root: &str) -> Result<Report, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let runs = v
        .get("runs")
        .and_then(Value::as_array)
        .ok_or("not a SARIF log: no `runs`")?;
    let mut report = Report::default();
    for run in runs {
        let driver = run.get("tool").and_then(|t| t.get("driver"));
        let tool = driver
            .and_then(|d| d.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let version = driver
            .and_then(|d| d.get("semanticVersion").or_else(|| d.get("version")))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let rules: Vec<&Value> = driver
            .and_then(|d| d.get("rules"))
            .and_then(Value::as_array)
            .map(|r| r.iter().collect())
            .unwrap_or_default();
        let props = run.get("properties");
        for l in props
            .and_then(|p| p.get("languages"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(
                props
                    .and_then(|p| p.get("semmle.sourceLanguage"))
                    .and_then(Value::as_str),
            )
        {
            if !report.languages.iter().any(|x| x == l) {
                report.languages.push(l.to_string());
            }
        }
        for r in run.get("results").and_then(Value::as_array).into_iter().flatten() {
            let rule_id = r
                .get("ruleId")
                .and_then(Value::as_str)
                .or_else(|| r.get("rule").and_then(|x| x.get("id")).and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let rule = r
                .get("ruleIndex")
                .and_then(Value::as_u64)
                .and_then(|i| rules.get(i as usize).copied())
                .or_else(|| {
                    rules
                        .iter()
                        .copied()
                        .find(|x| x.get("id").and_then(Value::as_str) == Some(rule_id.as_str()))
                });
            let security = security_rule(rule) || security_rule(Some(r));
            let flows = r.get("codeFlows").and_then(Value::as_array);
            let Some(flows) = flows.filter(|f| !f.is_empty()) else {
                report.without_flow += 1;
                continue;
            };
            for cf in flows {
                for tf in cf
                    .get("threadFlows")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let locs: Vec<&Value> = tf
                        .get("locations")
                        .and_then(Value::as_array)
                        .map(|l| l.iter().collect())
                        .unwrap_or_default();
                    let steps: Option<Vec<Step>> = locs.iter().map(|l| step(l, root)).collect();
                    match steps {
                        Some(s) if !s.is_empty() => report.flows.push(Flow {
                            tool: tool.clone(),
                            version: version.clone(),
                            rule: rule_id.clone(),
                            security,
                            steps: s,
                        }),
                        _ => report.unreadable += 1,
                    }
                }
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_become_repository_paths() {
        assert_eq!(relative("src/a.py", "/r").as_deref(), Some("src/a.py"));
        assert_eq!(
            relative("file:///r/src/my%20a.py", "/r").as_deref(),
            Some("src/my a.py")
        );
        assert_eq!(relative("./x.go", "").as_deref(), Some("x.go"));
        assert_eq!(relative("file:///elsewhere/x.py", "/r"), None);
        assert_eq!(relative("../x.py", "/r"), None);
    }

    #[test]
    fn guarantees() {
        assert_eq!(guarantee("CodeQL", Some("java")), Tier::Exact);
        assert_eq!(guarantee("CodeQL", Some("python")), Tier::Inferred);
        assert_eq!(guarantee("CodeQL", None), Tier::Inferred);
        assert_eq!(guarantee("Semgrep OSS", Some("go")), Tier::Inferred);
        assert_eq!(guarantee("joern", Some("java")), Tier::Inferred);
    }
}
