//! Parsers for JUnit XML, LCOV, Cobertura, JaCoCo and SARIF.

use super::{Coverage, Diagnostic, INPUT_CAP, Reports, Status, TEST_CAP, TestResult, clean, excerpt};
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::Value;
use std::collections::BTreeSet;

/// Supported report formats.
#[derive(Debug, Clone, Copy)]
pub enum Format {
    /// JUnit test results.
    Junit,
    /// LCOV line coverage.
    Lcov,
    /// Cobertura line coverage.
    Cobertura,
    /// JaCoCo source line coverage.
    Jacoco,
    /// SARIF analysis.
    Sarif,
}

fn path(raw: &str) -> Option<String> {
    let raw = raw.strip_prefix("./").unwrap_or(raw);
    cerag_git::check_path(raw).ok()?;
    if raw.is_empty() || raw.contains(['\\', ':', '\n', '\r']) || clean(raw, 2048) != raw {
        return None;
    }
    Some(raw.into())
}

fn xml(text: &str, format: Format) -> Result<Document<'_>, String> {
    // JaCoCo's writer emits this fixed external DTD declaration. Remove the declaration
    // while leaving DTD processing and entity resolution disabled.
    const JACOCO_DTD: &str = r#"<!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd">"#;
    let text = text.trim_start_matches('\u{feff}');
    let text = if matches!(format, Format::Jacoco) {
        let body = text
            .strip_prefix("<?xml ")
            .and_then(|declaration| declaration.split_once("?>"))
            .map_or(text, |(_, body)| body);
        body.trim_start().strip_prefix(JACOCO_DTD).unwrap_or(text)
    } else {
        text
    };
    if text.contains("<!DOCTYPE") {
        return Err("CI XML DTD is disallowed".into());
    }
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            nodes_limit: 200_000,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| "invalid or oversized CI XML report".to_string())?;
    if doc.descendants().any(|n| n.ancestors().take(66).count() > 65) {
        return Err("CI XML report exceeds 64 levels".into());
    }
    Ok(doc)
}

fn attr_number(node: Node<'_, '_>, attr: &str) -> Option<u32> {
    node.attribute(attr)?.parse().ok()
}

fn junit(doc: &Document<'_>, out: &mut Reports) -> Result<(), String> {
    if !matches!(doc.root_element().tag_name().name(), "testsuite" | "testsuites") {
        return Err("invalid JUnit root".into());
    }
    for n in doc.descendants().filter(|n| n.has_tag_name("testcase")) {
        let Some(name) = n.attribute("name") else { continue };
        if out.tests.len() == TEST_CAP {
            return Err("too many CI test results".into());
        }
        let suite = n.ancestors().find(|p| p.has_tag_name("testsuite"));
        let class = n
            .attribute("classname")
            .or_else(|| suite.and_then(|p| p.attribute("name")));
        let status = if n
            .children()
            .any(|c| c.has_tag_name("failure") || c.has_tag_name("error"))
        {
            Status::Failed
        } else if n.children().any(|c| c.has_tag_name("skipped")) {
            Status::Skipped
        } else {
            Status::Passed
        };
        out.tests.push(TestResult {
            class: clean(class.unwrap_or_default(), 512),
            name: clean(name, 512),
            path: n.attribute("file").and_then(path),
            status,
            duration_ms: n
                .attribute("time")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|n| n.is_finite() && *n >= 0.0 && *n < 1e12)
                .map(|n| (n * 1000.0).round() as u64),
        });
    }
    Ok(())
}

fn add(lines: &mut BTreeSet<Coverage>, file: &Option<String>, test: Option<&str>, line: Option<u32>) {
    if let (Some(file), Some(line)) = (file, line.filter(|n| *n != 0)) {
        lines.insert(Coverage {
            test: test.map(String::from),
            path: file.clone(),
            line,
        });
    }
}

fn lcov(text: &str, lines: &mut BTreeSet<Coverage>) {
    let mut file = None;
    let mut test = None;
    for l in text.lines() {
        if let Some(n) = l.strip_prefix("TN:") {
            test = (!n.is_empty()).then(|| clean(n, 512));
        } else if let Some(p) = l.strip_prefix("SF:") {
            file = path(p);
        } else if l == "end_of_record" {
            file = None;
            test = None;
        } else if let Some(da) = l.strip_prefix("DA:") {
            let mut parts = da.split(',');
            let line = parts.next().and_then(|x| x.parse().ok());
            if parts
                .next()
                .and_then(|x| x.parse::<u64>().ok())
                .is_some_and(|n| n > 0)
            {
                add(lines, &file, test.as_deref(), line);
            }
        }
    }
}

fn xml_coverage(doc: &Document<'_>, format: Format, lines: &mut BTreeSet<Coverage>) -> Result<(), String> {
    let (root, hit, number) = match format {
        Format::Cobertura => ("coverage", "hits", "number"),
        Format::Jacoco => ("report", "ci", "nr"),
        _ => unreachable!(),
    };
    if !doc.root_element().has_tag_name(root) {
        return Err("invalid coverage XML root".into());
    }
    let tag = match format {
        Format::Cobertura => "class",
        Format::Jacoco => "sourcefile",
        _ => unreachable!(),
    };
    for node in doc.descendants().filter(|n| n.has_tag_name(tag)) {
        let file = match format {
            Format::Cobertura => node.attribute("filename").and_then(path),
            Format::Jacoco => node.attribute("name").and_then(|name| {
                let package = node.parent()?.attribute("name")?;
                if package.is_empty() {
                    path(name)
                } else {
                    path(&format!("{package}/{name}"))
                }
            }),
            _ => unreachable!(),
        };
        if file.is_none() {
            continue;
        }
        for line in node.descendants().filter(|n| n.has_tag_name("line")) {
            if attr_number(line, hit).unwrap_or(0) > 0 {
                add(lines, &file, None, attr_number(line, number));
            }
        }
    }
    Ok(())
}

fn sarif(text: &str, out: &mut Reports) -> Result<(), String> {
    let value: Value = serde_json::from_str(text).map_err(|_| "invalid SARIF JSON")?;
    let runs = value["runs"].as_array().ok_or("missing SARIF runs")?;
    for run in runs {
        for item in run["results"].as_array().into_iter().flatten() {
            if out.diagnostics.len() == TEST_CAP {
                return Err("too many SARIF results".into());
            }
            let location = &item["locations"][0]["physicalLocation"];
            out.diagnostics.push(Diagnostic {
                rule: clean(item["ruleId"].as_str().unwrap_or_default(), 512),
                level: clean(item["level"].as_str().unwrap_or_default(), 32),
                path: location["artifactLocation"]["uri"].as_str().and_then(path),
                line: location["region"]["startLine"]
                    .as_u64()
                    .and_then(|n| n.try_into().ok()),
                message: excerpt(item["message"]["text"].as_str().unwrap_or_default(), "sarif"),
            });
        }
    }
    Ok(())
}

/// Parses a bounded report into a job's structured artifacts.
pub fn parse(format: Format, text: &str) -> Result<Reports, String> {
    if text.len() as u64 > INPUT_CAP {
        return Err("CI report exceeds 4 MiB".into());
    }
    let mut out = Reports::default();
    let mut lines = BTreeSet::new();
    match format {
        Format::Junit => junit(&xml(text, format)?, &mut out)?,
        Format::Lcov => lcov(text, &mut lines),
        Format::Cobertura | Format::Jacoco => xml_coverage(&xml(text, format)?, format, &mut lines)?,
        Format::Sarif => sarif(text, &mut out)?,
    }
    out.coverage = lines.into_iter().collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_reports_keep_hits_and_only_explicit_test_names() {
        for (format, raw, test) in [
            (
                Format::Lcov,
                "TN:case\nSF:src/lib.rs\nDA:2,1\nDA:3,0\nend_of_record\n",
                Some("case"),
            ),
            (
                Format::Cobertura,
                r#"<coverage><class filename="src/lib.rs"><line number="2" hits="1"/><line number="3" hits="0"/></class></coverage>"#,
                None,
            ),
            (
                Format::Jacoco,
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd"><report><package name="src"><sourcefile name="lib.rs"><line nr="2" ci="1"/><line nr="3" ci="0"/></sourcefile></package></report>"#,
                None,
            ),
        ] {
            let r = parse(format, raw).unwrap();
            assert_eq!(
                r.coverage,
                [Coverage {
                    test: test.map(String::from),
                    path: "src/lib.rs".into(),
                    line: 2
                }]
            );
        }
    }

    #[test]
    fn xml_limits_and_diagnostic_redaction() {
        assert!(parse(Format::Junit, "<!DOCTYPE testsuite><testsuite/>").is_err());
        let deep = format!("<testsuite>{}{}</testsuite>", "<a>".repeat(70), "</a>".repeat(70));
        assert!(parse(Format::Junit, &deep).is_err());
        let r = parse(
            Format::Junit,
            r#"<testsuite><testcase name="a" time="0.12"><error/></testcase></testsuite>"#,
        )
        .unwrap();
        assert_eq!(r.tests[0].status, Status::Failed);
        assert_eq!(r.tests[0].duration_ms, Some(120));
        let r = parse(
            Format::Sarif,
            r#"{"runs":[{"results":[{"message":{"text":"ghp_0123456789abcdefghijklmnopqrstuvwxyzAB"}}]}]}"#,
        )
        .unwrap();
        assert!(!r.diagnostics[0].message.text.value.contains("ghp_"));
    }
}
