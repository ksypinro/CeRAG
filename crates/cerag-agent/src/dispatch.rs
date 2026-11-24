//! Dispatch admission shared by internal and external agent drivers.

use cerag_policy::capabilities::{Capabilities, Tool};
use serde_json::{Map, Value, json};

/// Validates a tool call and binds all server-owned identifiers before calling a service.
pub fn authorize(caps: &Capabilities, name: &str, supplied: &Value) -> Result<(Tool, Value), String> {
    let tool = Tool::resolve(name).ok_or("unknown or controller-owned tool")?;
    let scope = caps.scope();
    if !caps.allows(scope, tool) {
        return Err("tool outside effective capabilities".into());
    }
    let mut args = supplied.as_object().ok_or("expected an argument object")?.clone();
    for (key, expected) in [
        ("workspace", &scope.workspace),
        ("repo", &scope.repository),
        ("ref", &scope.reference),
        ("tenant", &scope.tenant),
    ] {
        if args
            .remove(key)
            .is_some_and(|value| value.as_str() != Some(expected))
        {
            return Err(format!("{key} outside run scope"));
        }
    }
    validate_shape(&args, tool, caps.delegated())?;
    if tool == Tool::Open && !args["path"].as_str().is_some_and(|path| caps.allows_read(path)) {
        return Err("path outside effective read scope".into());
    }
    args.insert("workspace".into(), json!(scope.workspace));
    Ok((tool, Value::Object(args)))
}

fn validate_shape(args: &Map<String, Value>, tool: Tool, delegated: bool) -> Result<(), String> {
    let fields: &[&str] = match tool {
        Tool::Open => &["path", "start", "end"],
        Tool::Workspace => &["action"],
        Tool::Edit => &["operations"],
        Tool::Check => &[],
        Tool::RequestProposal => &[],
    };
    if args.keys().any(|key| !fields.contains(&key.as_str())) {
        return Err("unknown or privileged argument".into());
    }
    if tool == Tool::Workspace
        && !matches!(
            args.get("action").and_then(Value::as_str),
            Some("status" | "diff")
        )
    {
        return Err("workspace action is controller-owned".into());
    }
    if tool == Tool::Open {
        let path = args.get("path").and_then(Value::as_str).ok_or("path required")?;
        if path.is_empty()
            || !path
                .split('/')
                .all(|part| !part.is_empty() && !matches!(part, "." | ".." | ".git" | ".env.local"))
        {
            return Err("path outside workspace".into());
        }
        if delegated && path.starts_with('.') {
            return Err("delegated reads are limited to non-hidden paths".into());
        }
    }
    Ok(())
}

/// Calls the service only after scope and capability checks pass.
pub fn dispatch<T>(
    caps: &Capabilities,
    name: &str,
    args: &Value,
    service: impl FnOnce(Tool, Value) -> Result<T, String>,
) -> Result<T, String> {
    let (tool, bound) = authorize(caps, name, args)?;
    service(tool, bound)
}
