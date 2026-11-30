//! Tool definitions: the core profile's size (TOOL-001), descriptions written for models (TOOL-002),
//! namespacing (SEC-043), annotations (TOOL-042), and the pinned manifest (TOOL-066).
//!
//! `UPDATE_GOLDEN=1` rewrites `docs/tools/manifest.json` and `docs/tools/envelope.schema.json`. A
//! manifest change also needs a new `TOOLS_VERSION` and a line in `docs/tools/manifest-versions.txt`.

use cerag_tools::tokens::{ModelFamily, estimate};
use cerag_tools::tools::{NAMESPACE, annotations, output_schema};
use cerag_tools::{Profile, TOOLS_VERSION, definitions, manifest, manifest_hash};
use serde_json::{Value, json};
use std::path::PathBuf;

fn docs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/tools")
}

fn golden(name: &str, actual: &str) {
    let path = docs().join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(docs()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        expected == actual,
        "{} is out of date; run with UPDATE_GOLDEN=1, and if the manifest changed, bump TOOLS_VERSION",
        path.display()
    );
}

#[test]
fn core_profile_fits_its_token_budget() {
    let core = definitions(Profile::Core);
    assert!(core.len() <= 8, "TOOL-001: at most 8 core tools");
    assert!(
        definitions(Profile::Full).len() <= 16,
        "TOOL-001: at most 16 read tools"
    );
    let as_listed: Vec<Value> = core
        .iter()
        .map(|d| {
            json!({
                "name": format!("{NAMESPACE}{}", d.name),
                "description": d.description,
                "inputSchema": d.input,
                "outputSchema": output_schema(),
                "annotations": annotations(),
            })
        })
        .collect();
    let tokens = estimate(&serde_json::to_string(&as_listed).unwrap(), ModelFamily::Generic);
    eprintln!("core profile: {} tools, ~{tokens} tokens", core.len());
    assert!(tokens <= 3_000, "TOOL-001: core profile is ~{tokens} tokens");
    // What each profile loads (TOOL-062): progressive is core plus `find_tools`, far below full.
    let listed = |p: Profile| {
        let defs: Vec<Value> = definitions(p)
            .iter()
            .map(|d| {
                json!({"name": format!("{NAMESPACE}{}", d.name), "description": d.description,
                "inputSchema": d.input, "outputSchema": output_schema(), "annotations": annotations()})
            })
            .collect();
        estimate(&serde_json::to_string(&defs).unwrap(), ModelFamily::Generic)
    };
    let (prog, full) = (listed(Profile::Progressive), listed(Profile::Full));
    eprintln!("progressive profile: ~{prog} tokens; full profile: ~{full} tokens");
    assert!(prog < full * 2 / 3, "progressive ~{prog} against full ~{full}");
}

#[test]
fn descriptions_say_when_and_give_a_valid_example() {
    for d in cerag_tools::tools::read_tools() {
        let desc = d.description;
        let (_, example) = desc
            .rsplit_once("Example: ")
            .unwrap_or_else(|| panic!("{}: no example", d.name));
        let args: Value = serde_json::from_str(example.trim_end_matches('.'))
            .unwrap_or_else(|e| panic!("{}: example is not JSON: {e}", d.name));
        cerag_tools::schema::validate(&d.input, &args)
            .unwrap_or_else(|e| panic!("{}: example invalid: {e}", d.name));
        let words = desc.split_whitespace().count();
        assert!((30..=110).contains(&words), "{}: {words} words", d.name);
        assert!(
            desc.contains("Use it") || desc.contains("Call it"),
            "{}: says when to use it",
            d.name
        );
        assert!(
            d.name.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
            "{}",
            d.name
        );
        assert_eq!(d.input["type"], "object");
        assert_eq!(d.input["additionalProperties"], false);
    }
}

#[test]
fn manifest_is_pinned_to_its_version() {
    let m = manifest();
    let names: Vec<&str> = m["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.iter().all(|n| n.starts_with(NAMESPACE)),
        "SEC-043: {names:?}"
    );
    for t in m["tools"].as_array().unwrap() {
        assert_eq!(t["annotations"]["readOnlyHint"], true);
        assert_eq!(t["annotations"]["destructiveHint"], false);
        assert_eq!(t["annotations"]["idempotentHint"], true);
        assert_eq!(t["annotations"]["openWorldHint"], false);
    }
    golden(
        "manifest.json",
        &(serde_json::to_string_pretty(&m).unwrap() + "\n"),
    );
    let schema = schemars::schema_for!(cerag_tools::Envelope);
    golden(
        "envelope.schema.json",
        &(serde_json::to_string_pretty(&schema).unwrap() + "\n"),
    );
    let versions = std::fs::read_to_string(docs().join("manifest-versions.txt")).unwrap_or_default();
    let line = format!("{TOOLS_VERSION} {}", manifest_hash());
    let pinned = versions
        .lines()
        .find(|l| l.split_whitespace().next() == Some(TOOLS_VERSION));
    assert_eq!(
        pinned,
        Some(line.as_str()),
        "TOOL-066: the manifest for {TOOLS_VERSION} changed. Bump TOOLS_VERSION and add `{line}` to docs/tools/manifest-versions.txt"
    );
}

#[test]
fn tool_selection_set_names_real_tools_with_valid_arguments() {
    let set = include_str!("../../../eval/sets/tool-selection.jsonl");
    let defs = cerag_tools::tools::read_tools();
    let mut per_tool = std::collections::BTreeMap::new();
    for line in set.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(line).unwrap();
        let tool = v["tool"].as_str().unwrap();
        let d = defs
            .iter()
            .find(|d| d.name == tool)
            .unwrap_or_else(|| panic!("unknown tool {tool}"));
        if let Some(args) = v.get("args") {
            cerag_tools::schema::validate(&d.input, args).unwrap_or_else(|e| panic!("{line}: {e}"));
        }
        *per_tool.entry(d.name).or_insert(0) += 1;
    }
    for d in &defs {
        assert!(
            per_tool.get(d.name).copied().unwrap_or(0) >= 3,
            "{}: at least 3 labelled queries",
            d.name
        );
    }
}
