//! Configuration keys from files with known schemas (ING-032): GitHub Actions and GitLab CI workflows,
//! Compose files, Dockerfiles, `.env` files, Kubernetes manifests, Terraform, Spring application
//! configuration and .NET `appsettings.json`.
//!
//! Only key names are kept, never values: a value can be a secret.

use crate::util::{base_name, line_of};
use crate::{Builder, ConfigKey};

const K8S_DIRS: [&str; 9] = [
    "k8s",
    "kubernetes",
    "manifests",
    "deploy",
    "deployment",
    "deployments",
    "helm",
    "charts",
    "kustomize",
];

fn is_yaml(b: &str) -> bool {
    b.ends_with(".yml") || b.ends_with(".yaml")
}

/// The schema of a configuration file, by path.
pub fn schema_of(path: &str) -> Option<&'static str> {
    let b = base_name(path);
    let lower = b.to_ascii_lowercase();
    if path.starts_with(".github/workflows/") && is_yaml(b) {
        return Some("github_actions");
    }
    if b == ".gitlab-ci.yml" {
        return Some("gitlab_ci");
    }
    if is_yaml(&lower)
        && (lower.starts_with("docker-compose")
            || lower.starts_with("compose.")
            || lower.starts_with("compose-"))
    {
        return Some("compose");
    }
    if b == "Dockerfile"
        || b == "Containerfile"
        || b.starts_with("Dockerfile.")
        || b.ends_with(".Dockerfile")
        || lower.ends_with(".dockerfile")
    {
        return Some("dockerfile");
    }
    if b == ".env" || b.starts_with(".env.") || b.ends_with(".env") && b.len() > 4 {
        return Some("dotenv");
    }
    if b.ends_with(".tf") {
        return Some("terraform");
    }
    if (lower.starts_with("application") || lower.starts_with("bootstrap"))
        && (is_yaml(&lower) || lower.ends_with(".properties"))
    {
        return Some("spring");
    }
    if lower.starts_with("appsettings") && lower.ends_with(".json") {
        return Some("dotnet_appsettings");
    }
    if is_yaml(&lower) && path.split('/').any(|s| K8S_DIRS.contains(&s)) {
        return Some("kubernetes");
    }
    None
}

/// Whether a path is a configuration file with a known schema.
pub fn is_config_file(path: &str) -> bool {
    schema_of(path).is_some()
}

fn push(b: &mut Builder<'_>, file: &str, line: u32, key: &str, kind: &str, schema: &str) {
    let key = key.trim();
    if key.is_empty() || key.len() > 200 || b.g.config_keys.len() >= 50_000 {
        return;
    }
    b.g.config_keys.push(ConfigKey {
        file: file.to_string(),
        line,
        key: key.to_string(),
        kind: kind.to_string(),
        schema: schema.to_string(),
    });
}

fn yaml_keys(v: &serde_norway::Value) -> Vec<String> {
    v.as_mapping()
        .map(|m| m.keys().filter_map(|k| k.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn env_names(v: &serde_norway::Value) -> Vec<String> {
    match v {
        serde_norway::Value::Mapping(m) => m.keys().filter_map(|k| k.as_str().map(String::from)).collect(),
        serde_norway::Value::Sequence(s) => s
            .iter()
            .filter_map(|x| match x {
                serde_norway::Value::String(s) => Some(s.split('=').next().unwrap_or(s).to_string()),
                // Kubernetes: `- name: X`.
                serde_norway::Value::Mapping(_) => x.get("name").and_then(|n| n.as_str()).map(String::from),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Extracts the keys of one configuration file.
pub fn extract(b: &mut Builder<'_>, path: &str, text: &str) {
    let Some(schema) = schema_of(path) else { return };
    match schema {
        "github_actions" | "gitlab_ci" | "compose" | "kubernetes" => yaml(b, path, text, schema),
        "dockerfile" => {
            for (i, l) in text.lines().enumerate() {
                let t = l.trim();
                let (kw, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
                match kw.to_ascii_uppercase().as_str() {
                    "ENV" => {
                        // `ENV A=1 B=2` or the legacy `ENV A 1`.
                        if rest.contains('=') {
                            for part in rest.split_whitespace() {
                                if let Some((k, _)) = part.split_once('=') {
                                    push(b, path, i as u32 + 1, k, "env", schema);
                                }
                            }
                        } else if let Some(k) = rest.split_whitespace().next() {
                            push(b, path, i as u32 + 1, k, "env", schema);
                        }
                    }
                    "ARG" => {
                        let k = rest.split('=').next().unwrap_or(rest);
                        push(b, path, i as u32 + 1, k, "arg", schema);
                    }
                    _ => {}
                }
            }
        }
        "dotenv" => {
            for (i, l) in text.lines().enumerate() {
                let t = l.trim();
                let t = t.strip_prefix("export ").unwrap_or(t);
                if t.starts_with('#') {
                    continue;
                }
                if let Some((k, _)) = t.split_once('=')
                    && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    push(b, path, i as u32 + 1, k, "env", schema);
                }
            }
        }
        "terraform" => {
            for (i, l) in text.lines().enumerate() {
                let t = l.trim_start();
                for (kw, kind) in [
                    ("variable", "variable"),
                    ("output", "output"),
                    ("resource", "resource"),
                    ("module", "module"),
                    ("data", "resource"),
                ] {
                    if let Some(rest) = t.strip_prefix(kw)
                        && rest.starts_with([' ', '"'])
                    {
                        let names: Vec<String> = crate::util::quoted(rest)
                            .into_iter()
                            .map(|(_, s)| s)
                            .take(2)
                            .collect();
                        if !names.is_empty() {
                            let key = if kw == "data" {
                                format!("data.{}", names.join("."))
                            } else {
                                names.join(".")
                            };
                            push(b, path, i as u32 + 1, &key, kind, schema);
                        }
                    }
                }
            }
        }
        "spring" if path.ends_with(".properties") => {
            for (i, l) in text.lines().enumerate() {
                let t = l.trim();
                if t.starts_with('#') || t.starts_with('!') {
                    continue;
                }
                if let Some((k, _)) = t.split_once(['=', ':']) {
                    push(b, path, i as u32 + 1, k, "setting", schema);
                }
            }
        }
        "spring" => yaml(b, path, text, schema),
        "dotnet_appsettings" => {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&crate::visibility::strip_jsonc(text))
            else {
                return;
            };
            let mut stack: Vec<(String, &serde_json::Value, u32)> = vec![(String::new(), &v, 0)];
            while let Some((prefix, node, depth)) = stack.pop() {
                let Some(o) = node.as_object() else { continue };
                for (k, child) in o {
                    let key = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}:{k}")
                    };
                    if child.is_object() && depth < 3 {
                        stack.push((key, child, depth + 1));
                    } else {
                        let line = line_of(text, &format!("\"{k}\""), None);
                        push(b, path, line, &key, "setting", schema);
                    }
                }
            }
        }
        _ => {}
    }
}

fn yaml(b: &mut Builder<'_>, path: &str, text: &str, schema: &str) {
    // Several documents in one file (Kubernetes).
    for doc in serde_norway::Deserializer::from_str(text) {
        let Ok(v) = <serde_norway::Value as serde::Deserialize>::deserialize(doc) else {
            return;
        };
        let line = |k: &str| line_of(text, &format!("{k}:"), None);
        match schema {
            "github_actions" => {
                for e in env_names(v.get("env").unwrap_or(&serde_norway::Value::Null)) {
                    push(b, path, line(&e), &e, "env", schema);
                }
                if let Some(jobs) = v.get("jobs").and_then(|j| j.as_mapping()) {
                    for (id, job) in jobs {
                        let Some(id) = id.as_str() else { continue };
                        push(b, path, line(id), &format!("jobs.{id}"), "job", schema);
                        for e in env_names(job.get("env").unwrap_or(&serde_norway::Value::Null)) {
                            push(b, path, line(&e), &e, "env", schema);
                        }
                        for step in job
                            .get("steps")
                            .and_then(|s| s.as_sequence())
                            .into_iter()
                            .flatten()
                        {
                            for e in env_names(step.get("env").unwrap_or(&serde_norway::Value::Null)) {
                                push(b, path, line(&e), &e, "env", schema);
                            }
                        }
                    }
                }
            }
            "gitlab_ci" => {
                for k in yaml_keys(&v) {
                    if k == "variables" {
                        for e in env_names(v.get("variables").unwrap_or(&serde_norway::Value::Null)) {
                            push(b, path, line(&e), &e, "env", schema);
                        }
                    } else if !matches!(
                        k.as_str(),
                        "stages"
                            | "include"
                            | "default"
                            | "workflow"
                            | "image"
                            | "services"
                            | "cache"
                            | "before_script"
                            | "after_script"
                    ) {
                        push(b, path, line(&k), &format!("jobs.{k}"), "job", schema);
                    }
                }
            }
            "compose" => {
                if let Some(svcs) = v.get("services").and_then(|s| s.as_mapping()) {
                    for (name, svc) in svcs {
                        let Some(name) = name.as_str() else { continue };
                        push(
                            b,
                            path,
                            line(name),
                            &format!("services.{name}"),
                            "service",
                            schema,
                        );
                        for e in env_names(svc.get("environment").unwrap_or(&serde_norway::Value::Null)) {
                            push(b, path, line(&e), &e, "env", schema);
                        }
                    }
                }
            }
            "kubernetes" => {
                let (Some(kind), Some(name)) = (
                    v.get("kind").and_then(|k| k.as_str()),
                    v.get("metadata")
                        .and_then(|m| m.get("name"))
                        .and_then(|n| n.as_str()),
                ) else {
                    continue;
                };
                push(
                    b,
                    path,
                    line_of(text, &format!("name: {name}"), None),
                    &format!("{kind}/{name}"),
                    "resource",
                    schema,
                );
                if matches!(kind, "ConfigMap" | "Secret") {
                    for k in yaml_keys(v.get("data").unwrap_or(&serde_norway::Value::Null)) {
                        push(b, path, line(&k), &k, "env", schema);
                    }
                }
                // Containers anywhere under spec.
                let mut stack = vec![&v];
                while let Some(n) = stack.pop() {
                    match n {
                        serde_norway::Value::Mapping(m) => {
                            for (k, c) in m {
                                if k.as_str() == Some("env") {
                                    for e in env_names(c) {
                                        push(
                                            b,
                                            path,
                                            line_of(text, &format!("name: {e}"), None),
                                            &e,
                                            "env",
                                            schema,
                                        );
                                    }
                                } else {
                                    stack.push(c);
                                }
                            }
                        }
                        serde_norway::Value::Sequence(s) => stack.extend(s.iter()),
                        _ => {}
                    }
                }
            }
            "spring" => {
                // Flattened keys, three levels deep at most.
                let mut stack: Vec<(String, &serde_norway::Value, u32)> = vec![(String::new(), &v, 0)];
                while let Some((prefix, node, depth)) = stack.pop() {
                    let Some(m) = node.as_mapping() else { continue };
                    for (k, c) in m {
                        let Some(k) = k.as_str() else { continue };
                        let key = if prefix.is_empty() {
                            k.to_string()
                        } else {
                            format!("{prefix}.{k}")
                        };
                        if c.is_mapping() && depth < 4 {
                            stack.push((key, c, depth + 1));
                        } else {
                            push(b, path, line(k), &key, "setting", schema);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
