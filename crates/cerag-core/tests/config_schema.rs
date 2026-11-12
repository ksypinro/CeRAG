//! Keeps `docs/schema/cerag-config.schema.json` in step with the Rust types, and checks that every
//! configuration key has a description and a default.

use cerag_core::config::schema_json;
use serde_json::Value;
use std::path::PathBuf;

fn schema_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/schema/cerag-config.schema.json")
}

#[test]
fn committed_schema_matches_the_types() {
    let generated = schema_json();
    let path = schema_path();
    if std::env::var("UPDATE_GOLDEN").is_ok_and(|v| v == "1") {
        std::fs::write(&path, &generated).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "docs/schema/cerag-config.schema.json is out of date; run `UPDATE_GOLDEN=1 cargo test -p cerag-core --test config_schema`"
    );
}

fn check_properties(where_: &str, obj: &Value, missing: &mut Vec<String>) {
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        for (key, prop) in props {
            for field in ["description", "default"] {
                if prop.get(field).is_none() {
                    missing.push(format!("{where_}.{key} has no {field}"));
                }
            }
        }
    }
}

#[test]
fn every_key_has_a_description_and_a_default() {
    let schema: Value = serde_json::from_str(&schema_json()).unwrap();
    let mut missing = Vec::new();
    check_properties("root", &schema, &mut missing);
    for (name, def) in schema["$defs"].as_object().unwrap() {
        check_properties(name, def, &mut missing);
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

#[test]
fn unknown_keys_are_rejected_by_the_schema() {
    let schema: Value = serde_json::from_str(&schema_json()).unwrap();
    assert_eq!(schema["additionalProperties"], Value::Bool(false));
    for (name, def) in schema["$defs"].as_object().unwrap() {
        if def.get("properties").is_some() {
            assert_eq!(
                def["additionalProperties"],
                Value::Bool(false),
                "{name} allows unknown keys"
            );
        }
    }
}
