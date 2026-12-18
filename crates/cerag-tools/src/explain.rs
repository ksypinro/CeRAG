//! `explain` (TOOL-021, GRA-082): for people and evaluation tooling, never offered to agents.
//!
//! - [`edge`]: why an edge exists: its kind, tier, the rule that produced it, the evidence line and the
//!   extractor.
//! - [`rank`]: why a search result ranked where it did: the route, its place in each retrieval path,
//!   its fused place, and whether the page returned it or cut it.
//! - [`absent`]: why a file is not in an answer: not in the generation (untracked, deleted, ignored by
//!   Git), or in it but withheld or left out by a classification rule.

use crate::engine::{CallContext, Engine};
use crate::envelope::ToolError;
use crate::tools::graph_common::{self, Lines, node_id};
use serde::Serialize;
use serde_json::{Value, json};

/// One explained edge.
#[derive(Debug, Clone, Serialize)]
pub struct EdgeExplanation {
    /// Source node id.
    pub from: String,
    /// Destination node id.
    pub to: String,
    /// Edge kind.
    pub kind: String,
    /// Tier.
    pub tier: String,
    /// The rule (snake case) and what it means.
    pub rule: String,
    /// What the rule means.
    pub because: String,
    /// `path:line` of the evidence.
    pub evidence: String,
    /// The evidence line, redacted and display-safe.
    pub line: Option<String>,
    /// Producing extractor and version.
    pub extractor: String,
    /// Runtime evidence kind, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_kind: Option<&'static str>,
}

/// Why `from` relates to `to`: every edge between them, or the shortest path when there is none.
pub fn edge(engine: &Engine, from: &str, to: &str) -> Result<Value, ToolError> {
    let r = engine.resolve(&crate::CallContext::default(), None, None, false)?;
    let t = graph_common::table(&r.view)?;
    let pick = |s: &str| {
        if s.contains('#')
            || s.contains('/')
            || s.contains('.') && t.find(&cerag_link::model::file_key(s)).is_some()
        {
            graph_common::nodes(&t, Some(s), None)
        } else {
            graph_common::nodes(&t, None, Some(s))
        }
    };
    let (a, b) = (pick(from)?, pick(to)?);
    let mut lines = Lines::default();
    let mut out = Vec::new();
    for &x in &a {
        for e in t.out_edges(x).filter(|e| b.contains(&e.dst)) {
            let path = t.files[e.file as usize].clone();
            out.push(EdgeExplanation {
                from: node_id(&t, e.src),
                to: node_id(&t, e.dst),
                kind: e.kind.name().into(),
                tier: e.tier.name().into(),
                rule: e.rule.name(),
                because: e.rule.describe().into(),
                evidence: format!("{path}:{}", e.line),
                line: lines.get(&r.view, &path, e.line),
                extractor: t.edge_extractor(e).to_string(),
                evidence_kind: match e.rule {
                    cerag_link::model::Rule::Observed => Some("observed"),
                    cerag_link::model::Rule::Coverage => Some("coverage"),
                    cerag_link::model::Rule::ReportedCall => Some("reported"),
                    cerag_link::model::Rule::ModelResolved => Some("model"),
                    cerag_link::model::Rule::AnalyserFlow => Some("analyser"),
                    cerag_link::model::Rule::InferredTaintSpec => Some("inferred_taint"),
                    _ => None,
                },
            });
        }
    }
    let observed = out.iter().any(|e| e.evidence_kind == Some("observed"));
    let reported = out.iter().any(|e| e.evidence_kind == Some("reported"));
    let inferred = out
        .iter()
        .any(|e| matches!(e.evidence_kind, Some("model" | "inferred_taint")));
    let mut v = json!({ "generation": r.view.generation_id(), "edges": out });
    if inferred {
        v["note"] = json!(
            "Model-resolved calls and inferred taint are guesses: calls are applied only for languages whose measured precision passed, and taint flows are findings for review, never proof."
        );
    }
    if reported {
        v["note"] = json!("In-process call reports are unverified.");
    }
    if observed {
        v["note"] = json!(graph_common::OBSERVED_NOTE);
    }
    if v["edges"].as_array().is_some_and(|e| e.is_empty())
        && let (Some(&x), Some(&y)) = (a.first(), b.first())
    {
        let lim = cerag_link::traverse::Limits {
            depth: 6,
            ..Default::default()
        };
        let path = cerag_link::traverse::shortest_path(&t, x, y, lim)
            .0
            .unwrap_or_default();
        if path
            .iter()
            .any(|&id| t.edge(id).rule == cerag_link::model::Rule::Observed)
        {
            v["note"] = json!(graph_common::OBSERVED_NOTE);
        }
        v["path"] = json!(
            path.iter()
                .map(|&id| {
                    let e = t.edge(id);
                    json!({
                        "from": node_id(&t, e.src), "to": node_id(&t, e.dst), "kind": e.kind.name(),
                        "tier": e.tier.name(), "rule": e.rule.name(),
                        "evidence": format!("{}:{}", t.files[e.file as usize], e.line),
                    })
                })
                .collect::<Vec<_>>()
        );
    }
    Ok(v)
}

/// Why `path` ranked where it did for a search: the decision records of one search call, read for
/// that file.
pub fn rank(engine: &Engine, args: &Value, path: &str) -> Result<Value, ToolError> {
    let (result, decisions) = cerag_telemetry::recorder::capture(|| {
        crate::tools::call(
            engine,
            crate::Profile::Full,
            "search",
            args,
            &CallContext::default(),
        )
    });
    let env = result?;
    let mut v = json!({ "path": path, "query": args.get("query") });
    let returned_at = env
        .results
        .iter()
        .position(|it| it.citation.split([':', '@']).next() == Some(path));
    v["returned_rank"] = json!(returned_at.map(|i| i + 1));
    for (kind, data) in &decisions {
        match *kind {
            "route" => v["route"] = data.clone(),
            "candidates" => {
                let mut per = Vec::new();
                for list in data["lists"].as_array().into_iter().flatten() {
                    let hit = list["top"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|p| p["path"] == path);
                    per.push(json!({
                        "path": list["path"], "candidates": list["count"],
                        "rank": hit.map(|h| h["rank"].clone()), "score": hit.map(|h| h["score"].clone()),
                    }));
                }
                v["retrieval"] = json!(per);
                v["timed_out"] = data["timed_out"].clone();
            }
            "fused" => {
                let hit = data["top"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|p| p["path"] == path);
                v["fused"] = json!({
                    "count": data["count"], "rank": hit.map(|h| h["rank"].clone()),
                    "score": hit.map(|h| h["score"].clone()),
                });
            }
            "page" => {
                let omitted = data["omitted"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| p["path"] == path);
                v["page"] = json!({
                    "limit": data["limit"], "stopped_by": data["stopped_by"], "cut_here": omitted,
                    "used_tokens": data["used_tokens"], "cap_tokens": data["cap_tokens"],
                });
            }
            _ => {}
        }
    }
    let found_anywhere = v["retrieval"]
        .as_array()
        .is_some_and(|l| l.iter().any(|x| !x["rank"].is_null()));
    v["verdict"] = json!(if returned_at.is_some() {
        "returned".to_string()
    } else if v["page"]["cut_here"] == json!(true) {
        format!(
            "found and ranked, but left out of the page (stopped by {})",
            v["page"]["stopped_by"].as_str().unwrap_or("?")
        )
    } else if found_anywhere {
        "found by a retrieval path but ranked below what was recorded or returned".into()
    } else {
        "no retrieval path found it among its top candidates; see `absent` for whether the file is indexed"
            .into()
    });
    if !found_anywhere && returned_at.is_none() {
        v["absent"] = absent(engine, path)?;
    }
    Ok(v)
}

/// Why `path` is not in an answer.
pub fn absent(engine: &Engine, path: &str) -> Result<Value, ToolError> {
    let r = engine.resolve(&crate::CallContext::default(), None, None, false)?;
    let path = path.trim().trim_start_matches("./");
    if let Some(f) = r.view.file(path).map_err(ToolError::internal)? {
        let classes = crate::view::View::class_names(f.classes);
        let withheld = match r.view.render(path, Some((1, 1))).map_err(ToolError::internal)? {
            cerag_catalog::Rendered::Withheld(w) => Some(format!("{w:?}").to_lowercase()),
            _ => None,
        };
        return Ok(json!({
            "path": path, "in_generation": true, "classes": classes, "withheld": withheld,
            "reasons": r.view.reasons(path).map_err(ToolError::internal)?,
            "verdict": if withheld.is_some() {
                "indexed, but its content is withheld (classification); see `reasons`"
            } else if classes.iter().any(|c| c == "ignored") {
                "indexed as ignored: a classification or ignore rule leaves it out of every answer; see `reasons`"
            } else {
                "indexed and searchable: an answer left it out on ranking, filters or the page cap; use `explain rank`"
            },
        }));
    }
    // Not in the generation: ask Git why.
    let mut v = json!({ "path": path, "in_generation": false });
    if r.view.repo().is_some() {
        let root = engine.target(&crate::CallContext::default(), None)?.root.clone();
        let exists = root.join(path).exists();
        let tracked = std::process::Command::new("git")
            .args(["-C"])
            .arg(&root)
            .args(["ls-files", "--error-unmatch", "--", path])
            .output()
            .is_ok_and(|o| o.status.success());
        let ignored = std::process::Command::new("git")
            .args(["-C"])
            .arg(&root)
            .args(["check-ignore", "-q", "--", path])
            .status()
            .is_ok_and(|s| s.success());
        v["exists_in_working_tree"] = json!(exists);
        v["tracked_by_git"] = json!(tracked);
        v["ignored_by_git"] = json!(ignored);
        v["verdict"] = json!(if !exists && !tracked {
            "no such file in the working tree or in Git".to_string()
        } else if ignored {
            "ignored by .gitignore: only tracked or untracked-and-not-ignored files are indexed".to_string()
        } else if !tracked {
            "untracked: it appears in the working-tree overlay once `cerag watch` (or the daemon) updates it"
                .to_string()
        } else {
            format!(
                "tracked, but not in generation {}: the index is older than the file; run `cerag index`",
                r.view.generation_id()
            )
        });
    }
    Ok(v)
}
