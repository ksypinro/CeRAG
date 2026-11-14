//! The flight recorder on the tool path (BP-57): every call is recorded with its stages and decision
//! records, recording never changes a result, and the ring keeps recent history without a bundle.
//!
//! The recorder is process-wide, so the tests in this file take one lock.

mod fixture;

use cerag_telemetry::recorder;
use fixture::*;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;

static RECORDER: Mutex<()> = Mutex::new(());

fn lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn bytes(r: &Result<cerag_tools::Envelope, cerag_tools::ToolError>) -> String {
    match r {
        Ok(e) => serde_json::to_string(e).unwrap(),
        Err(e) => serde_json::to_string(e).unwrap(),
    }
}

fn calls() -> Vec<(&'static str, Value)> {
    vec![
        ("search", json!({"query": "handle_request"})),
        (
            "search",
            json!({"query": "where is the configuration parsed", "limit": 1}),
        ),
        ("symbol", json!({"name": "Config"})),
        ("open", json!({"target": "README.md"})),
        ("open", json!({"target": "no/such/file.rs"})),
        ("outline", json!({"path": 7})),
    ]
}

#[test]
fn a_bundle_holds_every_call_with_its_stages_decisions_and_cassette() {
    let _g = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let f = indexed();
    let rec = recorder::global();
    rec.set_enabled(true);
    rec.set_dir(None);
    let unrecorded: Vec<String> = calls()
        .into_iter()
        .map(|(t, a)| bytes(&call(&f.engine, t, a)))
        .collect();

    let dir = f.tmp.path().join("bundle");
    rec.set_dir(Some(dir.clone()));
    let recorded: Vec<String> = calls()
        .into_iter()
        .map(|(t, a)| bytes(&call(&f.engine, t, a)))
        .collect();
    rec.set_dir(None);
    assert_eq!(recorded, unrecorded, "recording must not change any result");

    let events = lines(&dir.join("events.jsonl"));
    assert_eq!(events.len(), calls().len());
    let tools: Vec<&str> = events.iter().map(|e| e["tool"].as_str().unwrap()).collect();
    assert_eq!(tools, ["search", "search", "symbol", "open", "open", "outline"]);
    for e in &events {
        assert_eq!(e["event"], "tool_called");
        assert_eq!(e["v"], recorder::SCHEMA_VERSION);
        assert!(e["duration_ms"].as_f64().unwrap() >= 0.0);
        assert!(e["stages"]["validate"].is_number(), "{e}");
        assert_eq!(e["request_hash"].as_str().unwrap().len(), 32);
    }
    assert_eq!(events[0]["status"], "ok");
    assert!(events[0]["generation"].as_str().unwrap().starts_with("g-"));
    assert_eq!(events[0]["freshness"], "fresh");
    for stage in ["resolve", "fetch", "fuse", "render"] {
        assert!(events[0]["stages"][stage].is_number(), "search stage {stage}");
    }
    assert_eq!(
        (&events[4]["status"], &events[4]["error_class"]),
        (&json!("error"), &json!("not_found"))
    );
    assert_eq!(events[5]["error_class"], "invalid_params");
    assert_eq!(events[5]["parameter"], "path");

    // Decision records explain the first search: its route, its candidates, the fused ranking and the page.
    let decisions = lines(&dir.join("decisions.jsonl"));
    let first: Vec<&Value> = decisions
        .iter()
        .filter(|d| d["request_hash"] == events[0]["request_hash"])
        .collect();
    let kinds: Vec<&str> = first.iter().map(|d| d["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["route", "candidates", "fused", "page", "cap"]);
    assert_eq!(first[0]["data"]["class"], "identifier");
    assert_eq!(first[0]["data"]["query"], "handle_request");
    let lists = first[1]["data"]["lists"].as_array().unwrap();
    assert!(
        lists
            .iter()
            .any(|l| l["path"] == "symbol" && l["count"].as_u64().unwrap() > 0)
    );
    let top = &first[2]["data"]["top"][0];
    assert_eq!(top["rank"], 1);
    assert!(top["path"].is_string() && top["score"].is_number());
    assert_eq!(first[3]["data"]["stopped_by"], "end");

    // The second search asked for one result: the rest are listed as left out by the limit.
    let page = decisions
        .iter()
        .find(|d| d["request_hash"] == events[1]["request_hash"] && d["kind"] == "page")
        .unwrap();
    assert_eq!(page["data"]["stopped_by"], "limit");
    assert_eq!(page["data"]["returned"].as_array().unwrap().len(), 1);
    assert_eq!(
        page["data"]["omitted_count"].as_u64().unwrap(),
        events[1]["omitted"].as_u64().unwrap()
    );
    assert!(!page["data"]["omitted"].as_array().unwrap().is_empty());

    // The cassette holds what the caller was given, keyed by the request hash.
    let index = lines(&dir.join("cassette/index.jsonl"));
    assert_eq!(index.len(), calls().len());
    for (i, e) in events.iter().enumerate() {
        let path = dir.join(format!(
            "cassette/tools/{}.json",
            e["request_hash"].as_str().unwrap()
        ));
        let entry: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(entry["args"], calls()[i].1);
        assert_eq!(
            entry["response"],
            serde_json::from_str::<Value>(&recorded[i]).unwrap()
        );
        assert_eq!(entry["is_error"], e["status"] == "error");
    }

    // Metrics: calls by status, errors by class, and a duration histogram per tool.
    let metrics: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join(format!("metrics/{}.json", std::process::id()))).unwrap(),
    )
    .unwrap();
    assert!(
        metrics["counters"]["tool.calls{tool=search,status=ok}"]
            .as_u64()
            .unwrap()
            >= 2
    );
    assert!(
        metrics["counters"]["tool.errors{tool=open,class=not_found}"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert!(
        metrics["histograms"]["tool.duration_ms{tool=search}"]["count"]
            .as_u64()
            .unwrap()
            >= 2
    );
    assert!(metrics["histograms"]["search.candidates{path=symbol}"].is_object());
    assert!(dir.join("processes.jsonl").exists());
}

#[test]
fn the_ring_keeps_recent_calls_and_dumps_them_as_a_bundle() {
    let _g = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let f = indexed();
    let rec = recorder::global();
    rec.set_enabled(true);
    rec.set_dir(None);
    let before = rec.ring_len();
    ok(&f.engine, "search", json!({"query": "parse_config"}));
    assert!(
        rec.ring_len() > before,
        "a call without a bundle goes to the ring"
    );

    let out = f.tmp.path().join("dump");
    let written = rec.dump_ring(&out).unwrap();
    assert!(written >= 2);
    let events = lines(&out.join("events.jsonl"));
    let last = events.last().unwrap();
    assert_eq!((&last["tool"], &last["status"]), (&json!("search"), &json!("ok")));
    assert!(
        lines(&out.join("decisions.jsonl"))
            .iter()
            .any(|d| d["data"]["query"] == "parse_config")
    );
    // The ring holds no tool results: those are written only to a bundle that was asked for.
    assert!(!out.join("cassette").exists());

    // Off, nothing is kept.
    rec.set_enabled(false);
    let n = rec.ring_len();
    ok(&f.engine, "search", json!({"query": "parse_config"}));
    assert_eq!(rec.ring_len(), n);
    rec.set_enabled(true);
}

/// Recorder overhead on the tool path (BP-57 exit criterion: at most 5% at p50).
/// Run with `cargo test -p cerag-tools --release --test recorder -- --ignored --nocapture`.
#[test]
#[ignore]
fn overhead() {
    let _g = RECORDER.lock().unwrap_or_else(|e| e.into_inner());
    let f = indexed();
    let rec = recorder::global();
    let queries = [
        json!({"query": "handle_request"}),
        json!({"query": "where is the configuration parsed"}),
        json!({"query": "Config", "mode": "symbol"}),
        json!({"query": "retries", "mode": "literal"}),
    ];
    // The three modes are interleaved call by call, so drift in the machine's speed affects all alike.
    let bundle_dir = f.tmp.path().join("bundle");
    let mut samples: [Vec<f64>; 3] = Default::default();
    for round in 0..1500 {
        for q in &queries {
            for (mode, s) in samples.iter_mut().enumerate() {
                rec.set_enabled(mode != 0);
                if mode == 2 && rec.dir().is_none() {
                    rec.set_dir(Some(bundle_dir.clone()));
                } else if mode != 2 && rec.dir().is_some() {
                    rec.set_dir(None);
                }
                let start = std::time::Instant::now();
                ok(&f.engine, "search", q.clone());
                if round >= 100 {
                    s.push(start.elapsed().as_secs_f64() * 1e6);
                }
            }
        }
    }
    rec.set_dir(None);
    rec.set_enabled(true);
    let mut p50 = [0.0; 3];
    for (i, label) in ["recorder off", "ring (default)", "bundle (CERAG_RECORD)"]
        .iter()
        .enumerate()
    {
        samples[i].sort_by(f64::total_cmp);
        p50[i] = samples[i][samples[i].len() / 2];
        let p95 = samples[i][samples[i].len() * 95 / 100];
        println!("{label:<24} p50 {:>8.1} µs   p95 {p95:>8.1} µs", p50[i]);
    }
    println!(
        "overhead at p50: ring {:+.1}% ({:+.0} µs), bundle {:+.1}% ({:+.0} µs)",
        (p50[1] / p50[0] - 1.0) * 100.0,
        p50[1] - p50[0],
        (p50[2] / p50[0] - 1.0) * 100.0,
        p50[2] - p50[0],
    );
}
