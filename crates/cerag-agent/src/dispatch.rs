//! Dispatch admission shared by internal and external agent drivers.

use cerag_policy::capabilities::{Capabilities, Tool};
use cerag_policy::cedar::{Entity, MANAGED};
use serde_json::{Map, Value, json};

/// Validates a tool call and binds all server-owned identifiers before policy evaluation.
/// The caller must still check the effective capability before dispatch.
pub fn bind(caps: &Capabilities, name: &str, supplied: &Value) -> Result<(Tool, Value), String> {
    let tool = Tool::resolve(name).ok_or("unknown or controller-owned tool")?;
    let scope = caps.scope();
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
    if tool == Tool::Edit
        && !args
            .get("operations")
            .and_then(Value::as_array)
            .is_some_and(|ops| !ops.is_empty())
    {
        return Err("nonempty operations array required".into());
    }
    if tool == Tool::Open {
        for field in ["start", "end"] {
            if args
                .get(field)
                .is_some_and(|value| value.as_u64().and_then(|n| usize::try_from(n).ok()).is_none())
            {
                return Err("expected nonnegative line number".into());
            }
        }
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

/// Validates and authorizes a call against the effective scope and capability.
pub fn authorize(caps: &Capabilities, name: &str, args: &Value) -> Result<(Tool, Value), String> {
    let (tool, bound) = bind(caps, name, args)?;
    let principal = Entity::new("Service", "agent")
        .with("reads_untrusted", true)
        .with("has_sensitive_access", false)
        .with("capability", caps.allows(caps.scope(), tool));
    let action = Entity::new("Action", tool.name())
        .with("external_effect", false)
        .with("agent_tool", true)
        .with(
            "write",
            matches!(tool, Tool::Edit | Tool::Check | Tool::RequestProposal),
        );
    let resource = Entity::new("Repository", &caps.scope().repository).with("write_disabled", false);
    let decision = MANAGED.decide(&principal, &action, &resource);
    if !decision.allowed {
        return Err(format!("policy denied by {}", decision.denied_by.join(", ")));
    }
    Ok((tool, bound))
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
