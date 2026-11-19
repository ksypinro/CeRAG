//! Input schemas and their validation (TOOL-003, TOOL-009, TOOL-046).
//!
//! Schemas are written by hand so they stay flat and small: the `core` profile's names, descriptions and
//! schemas must fit in 3,000 tokens (TOOL-001). Validation runs before deserialisation and names the
//! parameter at fault and the values it accepts, so a model can correct its call.

use crate::envelope::ToolError;
use serde_json::{Map, Value, json};

/// A string parameter.
pub fn string(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}

/// An integer parameter with bounds and a default.
pub fn integer(desc: &str, min: u64, max: u64, default: u64) -> Value {
    json!({ "type": "integer", "description": desc, "minimum": min, "maximum": max, "default": default })
}

/// A boolean parameter, default false.
pub fn boolean(desc: &str) -> Value {
    json!({ "type": "boolean", "description": desc })
}

/// One of a fixed set of strings.
pub fn enumeration(desc: &str, values: &[&str], default: &str) -> Value {
    json!({ "type": "string", "description": desc, "enum": values, "default": default })
}

/// A list of strings, optionally from a fixed set.
pub fn strings(desc: &str, values: Option<&[&str]>) -> Value {
    match values {
        Some(v) => json!({ "type": "array", "description": desc, "items": { "type": "string", "enum": v } }),
        None => json!({ "type": "array", "description": desc, "items": { "type": "string" } }),
    }
}

/// An object schema. Properties keep the given order.
pub fn object(props: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut p = Map::new();
    for (k, v) in props {
        p.insert(k.to_string(), v);
    }
    json!({ "type": "object", "properties": p, "required": required, "additionalProperties": false })
}

/// Parameters every tool takes. The repository comes from the server's configuration (TOOL-041);
/// only `index_status` takes `repo`.
pub fn common(paginated: bool) -> Vec<(&'static str, Value)> {
    let mut v = vec![
        ("ref", json!({ "type": "string" })),
        ("require_fresh", json!({ "type": "boolean" })),
        (
            "max_tokens",
            json!({ "type": "integer", "minimum": 200, "maximum": 20_000, "default": 4_000 }),
        ),
    ];
    if paginated {
        v.push(("cursor", string("A next_cursor.")));
    }
    v
}

/// The `detail` parameter.
pub fn detail() -> Value {
    json!({ "type": "string", "enum": ["locations", "snippets", "full"], "default": "snippets" })
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_u64() || n.is_i64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn accepted(schema: &Value) -> Vec<String> {
    schema["enum"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn check(name: &str, schema: &Value, v: &Value) -> Result<(), ToolError> {
    let want = schema["type"].as_str().unwrap_or("string");
    if v.is_null() {
        return Ok(()); // explicit null means "use the default"
    }
    let got = type_name(v);
    if got != want {
        let mut e = ToolError::param(name, format!("parameter `{name}` must be {want}, got {got}"), &[]);
        e.accepted = accepted(schema);
        return Err(e);
    }
    match want {
        "string" => {
            let s = v.as_str().unwrap_or_default();
            let options = accepted(schema);
            if !options.is_empty() && !options.iter().any(|o| o == s) {
                let mut e = ToolError::param(name, format!("parameter `{name}` does not accept `{s}`"), &[]);
                e.accepted = options;
                return Err(e);
            }
            // Strings are capped at 4,096 bytes unless the schema states its own `maxLength`; a `query`
            // at 32 KiB, because an issue with its logs and stack traces is a query (RET-064).
            let default = if name == "query" { 32_768 } else { 4_096 };
            let max = schema["maxLength"].as_u64().unwrap_or(default) as usize;
            if s.len() > max {
                return Err(ToolError::param(
                    name,
                    format!("parameter `{name}` is longer than {max} bytes"),
                    &[],
                ));
            }
        }
        "integer" => {
            let n = v.as_i64().unwrap_or(-1);
            let (lo, hi) = (
                schema["minimum"].as_i64().unwrap_or(i64::MIN),
                schema["maximum"].as_i64().unwrap_or(i64::MAX),
            );
            if n < lo || n > hi {
                return Err(ToolError::param(
                    name,
                    format!("parameter `{name}` must be between {lo} and {hi}, got {n}"),
                    &[],
                ));
            }
        }
        "array" => {
            let items = v.as_array().map(Vec::as_slice).unwrap_or_default();
            if items.len() > 64 {
                return Err(ToolError::param(
                    name,
                    format!("parameter `{name}` takes at most 64 values"),
                    &[],
                ));
            }
            for item in items {
                check(name, &schema["items"], item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validates call arguments against a tool's input schema.
pub fn validate(schema: &Value, args: &Value) -> Result<(), ToolError> {
    let props = schema["properties"].as_object().cloned().unwrap_or_default();
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    let obj = match args {
        Value::Object(o) => o.clone(),
        Value::Null => Map::new(),
        other => {
            return Err(ToolError::param(
                "arguments",
                format!("arguments must be an object, got {}", type_name(other)),
                &[],
            ));
        }
    };
    for (k, v) in &obj {
        let Some(s) = props.get(k) else {
            return Err(ToolError::param(k, format!("unknown parameter `{k}`"), &names));
        };
        check(k, s, v)?;
    }
    for r in schema["required"].as_array().into_iter().flatten() {
        let r = r.as_str().unwrap_or_default();
        if obj.get(r).is_none_or(Value::is_null) {
            return Err(ToolError::param(r, format!("parameter `{r}` is required"), &[]));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::ErrorCode;

    fn schema() -> Value {
        object(
            vec![
                ("query", string("q")),
                ("mode", enumeration("m", &["auto", "regex"], "auto")),
                ("limit", integer("l", 1, 50, 10)),
                ("kinds", strings("k", Some(&["function", "class"]))),
            ],
            &["query"],
        )
    }

    #[test]
    fn errors_name_the_parameter_and_accepted_values() {
        let s = schema();
        assert!(
            validate(
                &s,
                &json!({"query": "x", "mode": "regex", "limit": 5, "kinds": ["class"]})
            )
            .is_ok()
        );
        let e = validate(&s, &json!({"query": "x", "mode": "fuzzy"})).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidParams);
        assert_eq!(e.parameter.as_deref(), Some("mode"));
        assert_eq!(e.accepted, ["auto", "regex"]);
        let e = validate(&s, &json!({"query": "x", "nope": 1})).unwrap_err();
        assert_eq!(e.parameter.as_deref(), Some("nope"));
        assert_eq!(
            e.accepted,
            ["kinds", "limit", "mode", "query"],
            "sorted: serde_json maps sort keys"
        );
        let e = validate(&s, &json!({})).unwrap_err();
        assert_eq!(e.parameter.as_deref(), Some("query"));
        let e = validate(&s, &json!({"query": "x", "limit": 99})).unwrap_err();
        assert!(e.message.contains("between 1 and 50"));
        let e = validate(&s, &json!({"query": 3})).unwrap_err();
        assert!(e.message.contains("must be string"));
        let e = validate(&s, &json!({"query": "x", "kinds": ["module"]})).unwrap_err();
        assert_eq!(e.accepted, ["function", "class"]);
        assert!(validate(&s, &json!([1])).is_err());
    }
}
