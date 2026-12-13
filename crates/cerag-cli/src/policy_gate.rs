//! Trusted request attributes, write-switch checks and local operator identity.

use cerag_agent::record::{Entry, Journal};
use cerag_authz::token::{Jwks, KeySource, Keys, Validator};
use cerag_policy::cedar::{Decision, Entity, MANAGED, VERSION};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Switches {
    #[serde(default)]
    tenants: BTreeSet<String>,
    #[serde(default)]
    repositories: BTreeMap<String, BTreeSet<String>>,
}

pub(crate) fn write_disabled(home: &Path, tenant: &str, repo: &str) -> Result<bool, String> {
    let path = home.join("policy/write-disabled.json");
    let config: Switches = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "invalid write switch configuration")?,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("cannot read write switch configuration".into()),
    };
    Ok(config.tenants.contains(tenant)
        || config
            .repositories
            .get(tenant)
            .is_some_and(|repos| repos.contains(repo)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operators {
    issuer: String,
    audience: String,
    jwks: Jwks,
    subjects: BTreeMap<String, Operator>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Operator {
    pub(crate) login: String,
    #[serde(default)]
    pub(crate) teams: BTreeSet<String>,
}

pub(crate) fn now() -> Result<u64, String> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs())
}

pub(crate) fn operator(home: &Path) -> Result<Operator, String> {
    let token_path =
        std::env::var_os("CERAG_OPERATOR_TOKEN_FILE").ok_or("operator authentication required")?;
    let file = std::fs::File::open(token_path).map_err(|_| "operator token file unavailable")?;
    let meta = file.metadata().map_err(|_| "operator token file unavailable")?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > 16_384 {
        return Err("operator token must be in a private regular file".into());
    }
    use std::io::Read;
    let mut token = String::new();
    file.take(16_385)
        .read_to_string(&mut token)
        .map_err(|_| "operator token unavailable")?;
    operator_token(home, &token)
}

pub(crate) fn operator_token(home: &Path, token: &str) -> Result<Operator, String> {
    if token.len() > 16_384 {
        return Err("operator token exceeds the supported size".into());
    }
    let config: Operators = serde_json::from_slice(
        &std::fs::read(home.join("policy/operators.json"))
            .map_err(|_| "operator trust configuration unavailable")?,
    )
    .map_err(|_| "invalid operator trust configuration")?;
    let validator = Validator {
        issuer: config.issuer,
        audiences: vec![config.audience],
        keys: Keys::new(KeySource::Static(config.jwks)),
        leeway: 0,
    };
    let claims = validator
        .validate(token.trim(), now()?)
        .map_err(|_| "operator token rejected")?;
    if !claims.scopes.iter().any(|scope| scope == "cerag.operator") {
        return Err("operator scope required".into());
    }
    let mut actors = config.subjects;
    actors
        .remove(&claims.subject)
        .filter(|operator| !operator.login.is_empty())
        .ok_or_else(|| "unrecognized operator subject".into())
}

pub(crate) enum Caller<'a> {
    Agent { capability: bool },
    Operator(Option<&'a Operator>),
    Proposer,
}

pub(crate) enum Action<'a> {
    Agent { name: &'a str, write: bool },
    Operator(&'a str),
    ApproveMerge,
    Proposer(&'a str),
}

pub(crate) struct Resource<'a> {
    pub(crate) repository: &'a str,
    pub(crate) branch: &'a str,
    pub(crate) attestation_valid: bool,
    pub(crate) write_disabled: bool,
    pub(crate) code_owner: bool,
    pub(crate) elevated: bool,
    pub(crate) requester: &'a str,
}

impl<'a> Resource<'a> {
    pub(crate) fn local(repository: &'a str, write_disabled: bool) -> Self {
        Self {
            repository,
            branch: "",
            attestation_valid: false,
            write_disabled,
            code_owner: false,
            elevated: false,
            requester: "",
        }
    }
}

pub(crate) fn decision(caller: Caller<'_>, act: Action<'_>, resource: Resource<'_>) -> (Decision, Value) {
    let (service, capability, operator) = match caller {
        Caller::Agent { capability } => ("agent", capability, None),
        Caller::Operator(operator) => ("operator", false, operator),
        Caller::Proposer => ("proposer", false, None),
    };
    let (name, write, agent, operator_command, external) = match act {
        Action::Agent { name, write } => (name, write, true, false, false),
        Action::Operator(name) => (name, true, false, true, false),
        Action::ApproveMerge => ("approve_merge", true, false, false, false),
        Action::Proposer(name) => (name, true, false, false, true),
    };
    let subject = operator.map_or_else(String::new, |op| op.login.to_ascii_lowercase());
    let principal = Entity::new("Service", service)
        .with("reads_untrusted", service == "agent")
        .with("has_sensitive_access", service == "proposer")
        .with("capability", capability)
        .with("authenticated", operator.is_some())
        .with("subject", subject.as_str());
    let action = Entity::new("Action", name)
        .with("write", write)
        .with("agent_tool", agent)
        .with("operator_command", operator_command)
        .with("external_effect", external);
    let repo = Entity::new("Repository", resource.repository)
        .with("branch", resource.branch)
        .with("attestation_valid", resource.attestation_valid)
        .with("write_disabled", resource.write_disabled)
        .with("code_owner", resource.code_owner)
        .with("elevated", resource.elevated)
        .with("requester", resource.requester);
    let decision = MANAGED.decide(&principal, &action, &repo);
    let record = json!({"policy":VERSION, "principal":service, "subject":subject, "action":name,
        "repository":resource.repository, "branch":resource.branch, "allowed":decision.allowed,
        "matching":decision.matching, "denied_by":decision.denied_by});
    (decision, record)
}

pub(crate) fn admit(
    log: &mut Journal,
    caller: Caller<'_>,
    act: Action<'_>,
    resource: Resource<'_>,
) -> Result<(), String> {
    let (decision, record) = decision(caller, act, resource);
    let content = log
        .store(record.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    log.commit(vec![Entry::Artifact {
        kind: "policy_decision".into(),
        content,
    }])
    .map_err(|e| e.to_string())?;
    if !decision.allowed {
        return Err(format!("policy denied by {}", decision.denied_by.join(", ")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn write_switch_stops_admitted_scopes_at_the_next_check() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("policy")).unwrap();
        let disabled = |tenant, repository| write_disabled(home.path(), tenant, repository).unwrap();
        assert!(!disabled("acme", "acme/web"));
        let started = Instant::now();
        std::fs::write(
            home.path().join("policy/write-disabled.json"),
            r#"{"tenants":["suspended"],"repositories":{"acme":["acme/web"]}}"#,
        )
        .unwrap();
        assert!(disabled("acme", "acme/web"));
        assert!(!disabled("acme", "acme/db"));
        assert!(!disabled("partner", "acme/web"));
        assert!(disabled("suspended", "another/repo"));
        assert!(
            started.elapsed().as_secs() < 60,
            "switch took {:?}",
            started.elapsed()
        );
        let resource = || Resource::local("acme/web", disabled("acme", "acme/web"));
        let caller = || Caller::Agent { capability: true };
        for name in ["edit", "request_proposal", "check", "prepare_workspace"] {
            let (result, _) = decision(caller(), Action::Agent { name, write: true }, resource());
            assert_eq!(result.denied_by, ["write-disabled"]);
        }
        let (result, _) = decision(
            caller(),
            Action::Agent {
                name: "open",
                write: false,
            },
            resource(),
        );
        assert!(result.allowed);
    }
}
