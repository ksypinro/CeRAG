//! The flight recorder from the shell (BP-57): `replay`, `debug bundle`, `debug info` and
//! `debug metrics`.
//!
//! `replay` re-runs the tool calls of a run bundle against this build and the current index, and
//! reports every call whose result changed. On the build and generation that produced the bundle the
//! results are identical, so any difference is a regression or the effect of a fix. Replays with the
//! model served from the cassette, and retrieval replays against gold context, live in the evaluation
//! harness (`python3 -m cerag_eval replay`), because the agent loop and the task set live there.

use crate::index_cmd::fail;
use crate::tools_cmd::local_api;
use cerag_daemon::client;
use cerag_daemon::paths::Layout;
use cerag_daemon::protocol::{Reply, Request};
use cerag_telemetry::recorder;
use cerag_tools::{CallContext, Profile};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// What identifies this build and process in a bundle's `processes.jsonl`.
pub fn build_info(args: &[&str]) -> Value {
    json!({
        "program": "cerag",
        "version": env!("CARGO_PKG_VERSION"),
        "tools_version": cerag_tools::TOOLS_VERSION,
        "tool_manifest_hash": cerag_tools::manifest_hash(),
        "recorder_schema": recorder::SCHEMA_VERSION,
        "command": args.iter().take(2).copied().collect::<Vec<_>>().join(" "),
    })
}

/// `cerag debug info [--json]`.
pub fn info(args: &[&str]) -> ExitCode {
    let info = build_info(&["debug", "info"]);
    if args.contains(&"--json") {
        println!("{info}");
    } else {
        for key in [
            "version",
            "tools_version",
            "tool_manifest_hash",
            "recorder_schema",
        ] {
            println!("{key:<20} {}", info[key].to_string().trim_matches('"'));
        }
    }
    ExitCode::SUCCESS
}

fn option<'a>(args: &'a [&'a str], flag: &str) -> Result<Option<&'a str>, String> {
    match args.iter().position(|a| *a == flag) {
        None => Ok(None),
        Some(i) => args
            .get(i + 1)
            .copied()
            .map(Some)
            .ok_or_else(|| format!("{flag} needs a value")),
    }
}

fn positionals<'a>(args: &'a [&'a str], with_value: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if with_value.contains(&args[i]) {
            i += 2;
        } else if args[i].starts_with("--") {
            i += 1;
        } else {
            out.push(args[i]);
            i += 1;
        }
    }
    out
}

/// `cerag debug bundle [--out DIR]`: asks the daemon for its recent history.
pub fn bundle(args: &[&str]) -> ExitCode {
    let layout = Layout::from_env();
    let out = match option(args, "--out") {
        Ok(Some(o)) => PathBuf::from(o),
        Ok(None) => {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            layout.debug_dir().join(format!("bundle-{secs}"))
        }
        Err(e) => return fail(e),
    };
    let Some(mut daemon) = client::running(&layout) else {
        return fail(
            "no daemon is running, so there is no recent history to write; to record a command, run it with \
CERAG_RECORD=DIR",
        );
    };
    let out = std::path::absolute(&out).unwrap_or(out);
    match daemon.request(&Request::DebugBundle { out: out.clone() }) {
        Ok(Reply::Ok) => {
            println!("{}", out.display());
            ExitCode::SUCCESS
        }
        Ok(Reply::Error { message }) => fail(message),
        Ok(other) => fail(format!("unexpected reply {other:?}")),
        Err(e) => fail(format!("the daemon is unavailable: {e}")),
    }
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// `cerag debug metrics BUNDLE`.
pub fn metrics(args: &[&str]) -> ExitCode {
    let [dir] = positionals(args, &[])[..] else {
        return fail("usage: cerag debug metrics BUNDLE");
    };
    let dir = Path::new(dir);
    let mut parts = Vec::new();
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir.join("metrics"))
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    names.sort();
    for p in names {
        if let Ok(v) = std::fs::read_to_string(&p).map(|s| serde_json::from_str::<Value>(&s)) {
            parts.extend(v.ok());
        }
    }
    if parts.is_empty() {
        return fail(format!("{}: no metrics recorded", dir.display()));
    }
    let merged = cerag_telemetry::metrics::merge(&parts);
    if let Err(e) = std::fs::write(dir.join("metrics.json"), format!("{merged:#}\n")) {
        return fail(format!("{}: {e}", dir.display()));
    }
    println!("{:<52} {:>8}", "COUNTER", "VALUE");
    for (k, v) in merged["counters"].as_object().into_iter().flatten() {
        println!("{k:<52} {v:>8}");
    }
    println!(
        "\n{:<52} {:>6} {:>9} {:>9} {:>9}",
        "HISTOGRAM", "COUNT", "MEAN", "P50", "P95"
    );
    for (k, h) in merged["histograms"].as_object().into_iter().flatten() {
        let count = h["count"].as_u64().unwrap_or(0);
        let mean = h["sum"].as_f64().unwrap_or(0.0) / count.max(1) as f64;
        let q = |q| cerag_telemetry::metrics::quantile(h, q).unwrap_or(0.0);
        println!("{k:<52} {count:>6} {mean:>9.2} {:>9.2} {:>9.2}", q(0.5), q(0.95));
    }
    ExitCode::SUCCESS
}

/// The parts of a response that a replay compares. Times, trace IDs, freshness and cursors differ
/// between runs by design and are left out.
fn comparable(response: &Value, is_error: bool) -> Value {
    if is_error {
        return json!({
            "error": response["code"], "parameter": response["parameter"], "accepted": response["accepted"],
        });
    }
    json!({
        "route": response["route"], "results": response["results"], "near": response["near"],
        "omitted": response["omitted"],
    })
}

/// A result's place without its commit: `path:A-B`.
fn place(item: &Value) -> String {
    let c = item["citation"].as_str().unwrap_or_default();
    c.split('@').next().unwrap_or(c).to_string()
}

fn places(response: &Value) -> Vec<String> {
    response["results"]
        .as_array()
        .map(|r| r.iter().map(place).collect())
        .unwrap_or_default()
}

/// Compares one recorded call with its replay. `None` when they agree.
fn difference(recorded: &Value, was_error: bool, replayed: &Value, is_error: bool) -> Option<Value> {
    if was_error != is_error {
        return Some(json!({
            "kind": if is_error { "now_fails" } else { "now_succeeds" },
            "recorded_error": recorded["code"], "replayed_error": replayed["code"],
        }));
    }
    if comparable(recorded, was_error) == comparable(replayed, is_error) {
        return None;
    }
    if is_error {
        return Some(json!({
            "kind": "error_changed", "recorded_error": recorded["code"], "replayed_error": replayed["code"],
        }));
    }
    let (before, after) = (places(recorded), places(replayed));
    let (b, a): (BTreeSet<&String>, BTreeSet<&String>) = (before.iter().collect(), after.iter().collect());
    let kind = if before == after {
        if recorded["route"] != replayed["route"] {
            "route_changed"
        } else if recorded["omitted"] != replayed["omitted"] {
            "omitted_changed"
        } else {
            "content_changed"
        }
    } else if b == a {
        "order_changed"
    } else {
        "results_changed"
    };
    let first = before
        .iter()
        .zip(after.iter())
        .position(|(x, y)| x != y)
        .unwrap_or(before.len().min(after.len()));
    Some(json!({
        "kind": kind,
        "first_difference_at": first + 1,
        "added": a.difference(&b).collect::<Vec<_>>(),
        "removed": b.difference(&a).collect::<Vec<_>>(),
        "recorded_route": recorded["route"], "replayed_route": replayed["route"],
        "recorded_omitted": recorded["omitted"], "replayed_omitted": replayed["omitted"],
    }))
}

/// `cerag replay BUNDLE [--repo DIR] [--name REPO] [--json] [--out FILE]`. The repository defaults to the
/// workspace the bundle's manifest records, then to the current directory.
pub fn replay(args: &[&str]) -> ExitCode {
    let with_value = ["--repo", "--name", "--out", "--mode"];
    let [bundle] = positionals(args, &with_value)[..] else {
        return fail("usage: cerag replay BUNDLE [--repo DIR] [--name REPO] [--json] [--out FILE]");
    };
    let get = |flag| option(args, flag);
    let (repo, name, out, mode) = match (get("--repo"), get("--name"), get("--out"), get("--mode")) {
        (Ok(r), Ok(n), Ok(o), Ok(m)) => (r, n, o, m.unwrap_or("tools")),
        (Err(e), ..) | (_, Err(e), ..) | (_, _, Err(e), _) | (.., Err(e)) => return fail(e),
    };
    if mode != "tools" {
        return fail(format!(
            "mode `{mode}` runs in the evaluation harness: python3 -m cerag_eval replay {bundle} --mode {mode}"
        ));
    }
    let bundle = Path::new(bundle);
    // Without `--repo`, the workspace the run recorded, when it is still there: replaying against the
    // current directory compared a run with another repository (BP-58).
    let recorded_workspace = std::fs::read_to_string(bundle.join("manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|m| m["workspace"].as_str().map(String::from))
        .filter(|w| Path::new(w).is_dir());
    let repo = repo.or(recorded_workspace.as_deref()).unwrap_or(".");
    let mut index = read_jsonl(&bundle.join("cassette").join("index.jsonl"));
    index.retain(|e| e["kind"] == "tool");
    if index.is_empty() {
        return fail(format!("{}: no recorded tool calls", bundle.display()));
    }
    index.sort_by_key(|e| {
        (
            e["ts_ms"].as_u64().unwrap_or(0),
            e["pid"].as_u64().unwrap_or(0),
            e["seq"].as_u64().unwrap_or(0),
        )
    });
    // A replay must not add to the bundle it reads.
    recorder::global().set_dir(None);
    let api = match local_api(Path::new(repo), name.map(String::from), Profile::Full, false) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let mut seen = BTreeSet::new();
    let (mut same, mut skipped) = (0u64, 0u64);
    let mut differences = Vec::new();
    let mut generations: BTreeSet<String> = BTreeSet::new();
    let mut recorded_generations: BTreeSet<String> = BTreeSet::new();
    for entry in &index {
        let Some(hash) = entry["hash"].as_str() else {
            continue;
        };
        if !seen.insert(hash.to_string()) {
            continue;
        }
        let path = bundle.join("cassette").join("tools").join(format!("{hash}.json"));
        let Some(recorded) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        else {
            differences.push(json!({ "hash": hash, "kind": "cassette_missing" }));
            continue;
        };
        let (tool, call_args) = (recorded["tool"].as_str().unwrap_or_default(), &recorded["args"]);
        // Cursors are signed and expire, so a recorded cursor is not valid later.
        if call_args.get("cursor").is_some_and(|c| !c.is_null()) {
            skipped += 1;
            continue;
        }
        let was_error = recorded["is_error"].as_bool().unwrap_or(false);
        let r = api.call(tool, call_args, &CallContext::default(), None);
        for (set, v) in [
            (&mut generations, &r.structured),
            (&mut recorded_generations, &recorded["response"]),
        ] {
            if let Some(g) = v["scope"]["generation"].as_str() {
                set.insert(g.to_string());
            }
        }
        match difference(&recorded["response"], was_error, &r.structured, r.is_error) {
            None => same += 1,
            Some(mut d) => {
                d["hash"] = json!(hash);
                d["tool"] = json!(tool);
                d["args"] = call_args.clone();
                differences.push(d);
            }
        }
    }
    let report = json!({
        "bundle": bundle.display().to_string(),
        "build": build_info(&["replay"]),
        "calls": seen.len(), "identical": same, "different": differences.len(), "skipped_cursor_calls": skipped,
        "same_generations": generations == recorded_generations,
        "recorded_generations": recorded_generations, "replayed_generations": generations,
        "differences": differences,
    });
    if let Some(o) = out
        && let Err(e) = std::fs::write(o, format!("{report:#}\n"))
    {
        return fail(format!("{o}: {e}"));
    }
    if args.contains(&"--json") {
        println!("{report}");
    } else {
        println!(
            "replayed {} calls: {} identical, {} different, {} skipped (cursor calls)",
            seen.len(),
            same,
            differences.len(),
            skipped
        );
        if report["same_generations"] == false {
            println!("note: the index generation differs from the recorded one, so differences are expected");
        }
        for d in &differences {
            println!(
                "  {} {} {}: {}",
                d["hash"]
                    .as_str()
                    .unwrap_or_default()
                    .get(..8)
                    .unwrap_or_default(),
                d["tool"].as_str().unwrap_or("?"),
                d["args"],
                d["kind"].as_str().unwrap_or("?"),
            );
            for (label, key) in [("added", "added"), ("removed", "removed")] {
                if let Some(list) = d[key].as_array().filter(|l| !l.is_empty()) {
                    let shown: Vec<&str> = list.iter().take(5).filter_map(Value::as_str).collect();
                    println!("      {label}: {}", shown.join(", "));
                }
            }
        }
    }
    if differences.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
