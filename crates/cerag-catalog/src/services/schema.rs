//! Bounded, offline schema extraction for service linking.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entity {
    pub name: String,
    pub kind: Kind,
    pub line: u32,
    pub bindings: Vec<(String, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kind {
    Http { method: String, path: String },
    Topic(String),
    Rpc { request: String, response: String },
    Field,
    Message,
    Type,
}

fn binding(value: &Value, out: &mut Vec<(String, bool)>) {
    if let Some(id) = value["x-cerag-handler"].as_str() {
        out.push((id.into(), true));
    }
    if let Some(ids) = value["x-cerag-clients"].as_array() {
        out.extend(
            ids.iter()
                .take(40)
                .filter_map(Value::as_str)
                .map(|id| (id.into(), false)),
        );
    }
}

fn line_at(text: &str, key: &str) -> u32 {
    let quoted = format!("\"{key}\"");
    let yaml = format!("{key}:");
    text.lines()
        .position(|l| l.contains(&quoted) || l.trim_start().starts_with(&yaml))
        .map_or(1, |i| i as u32 + 1)
}

fn map(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.as_str(), v))
}

pub(super) const HTTP: &[&str] = &[
    "get", "post", "put", "delete", "patch", "head", "options", "trace",
];

fn structured(text: &str, json: bool) -> Vec<Entity> {
    let value: Value = if json {
        serde_json::from_str(text).unwrap_or_default()
    } else {
        serde_norway::from_str(text).unwrap_or_default()
    };
    let mut out = Vec::new();
    let mut record = |name: &str, at: &str, kind, value: &Value| {
        let mut bindings = Vec::new();
        binding(value, &mut bindings);
        out.push(Entity {
            name: name.into(),
            kind,
            line: line_at(text, at),
            bindings,
        });
    };
    if value["openapi"].is_string() || value["swagger"].as_str() == Some("2.0") {
        for (path, operations) in map(&value["paths"]) {
            for (method, op) in map(operations).filter(|(m, _)| HTTP.contains(m)) {
                let id = op["operationId"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{} {path}", method.to_ascii_uppercase()));
                record(
                    &id,
                    path,
                    Kind::Http {
                        method: method.to_ascii_uppercase(),
                        path: path.into(),
                    },
                    op,
                );
            }
        }
        for key in map(&value["definitions"])
            .chain(map(&value["components"]["schemas"]))
            .map(|(k, _)| k)
        {
            record(key, key, Kind::Type, &Value::Null);
        }
    } else if value["asyncapi"].is_string() {
        for (channel, value) in map(&value["channels"]) {
            for (action, op) in map(value).filter(|(m, _)| matches!(*m, "publish" | "subscribe")) {
                let id = op["operationId"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{action} {channel}"));
                record(&id, channel, Kind::Topic(channel.into()), op);
            }
        }
        for (id, value_op) in map(&value["operations"]) {
            if let Some(key) = value_op["channel"]["$ref"]
                .as_str()
                .and_then(|s| s.strip_prefix("#/channels/"))
            {
                let key = key.replace("~1", "/").replace("~0", "~");
                let topic = value["channels"][&key]["address"].as_str().unwrap_or(&key);
                record(id, id, Kind::Topic(topic.into()), value_op);
            }
        }
        for (key, _) in map(&value["components"]["messages"]) {
            record(key, key, Kind::Message, &Value::Null);
        }
        for (key, _) in map(&value["components"]["schemas"]) {
            record(key, key, Kind::Type, &Value::Null);
        }
    }
    out
}

static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)/\*.*?\*/|//[^\n]*|\#[^\n]*|""".*?"""|"(?:[^"\\]|\\.)*"|[_A-Za-z][_A-Za-z0-9.]*|[{}():!\[\];]"#).unwrap()
});

fn tokens(text: &str) -> Vec<(&str, u32)> {
    let mut line = 1;
    let mut at = 0;
    TOKENS
        .find_iter(text)
        .take(100_000)
        .filter_map(|m| {
            line += text[at..m.start()].bytes().filter(|b| *b == b'\n').count() as u32;
            let token = m.as_str();
            let start = line;
            line += token.bytes().filter(|b| *b == b'\n').count() as u32;
            at = m.end();
            (!token.starts_with(['/', '#', '"'])).then_some((token, start))
        })
        .collect()
}

fn plain(text: &str, proto: bool) -> Vec<Entity> {
    let tokens = tokens(text);
    let mut out = Vec::new();
    let mut current = "";
    let mut depth = 0u32;
    let mut package = "";
    let mut roots = vec!["Query", "Mutation", "Subscription"];
    if !proto && let Some(i) = tokens.iter().position(|t| t.0 == "schema") {
        for w in tokens[i + 1..]
            .split(|t| t.0 == "}")
            .next()
            .unwrap_or_default()
            .windows(3)
        {
            if matches!(w[0].0, "query" | "mutation" | "subscription") && w[1].0 == ":" {
                roots.push(w[2].0);
            }
        }
    }
    let mut record = |name: String, kind, line| {
        out.push(Entity {
            name,
            kind,
            line,
            bindings: vec![],
        })
    };
    for (i, &(t, line)) in tokens.iter().enumerate() {
        let next = |n: usize| tokens.get(i + n).map(|t| t.0).unwrap_or_default();
        match t {
            "{" => depth = depth.saturating_add(1),
            "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    current = "";
                }
            }
            "package" if proto && depth == 0 => package = next(1),
            "service" if proto && depth == 0 => current = next(1),
            "rpc" if proto && depth == 1 && !current.is_empty() && next(2) == "(" => {
                let name = format!("{current}.{}", next(1));
                let qualified = if package.is_empty() {
                    name
                } else {
                    format!("{package}.{name}")
                };
                let request = if next(3) == "stream" { next(4) } else { next(3) };
                let response = (3..10)
                    .find(|&j| next(j) == "returns")
                    .map(|j| {
                        if next(j + 2) == "stream" {
                            next(j + 3)
                        } else {
                            next(j + 2)
                        }
                    })
                    .unwrap_or_default();
                record(
                    qualified,
                    Kind::Rpc {
                        request: request.into(),
                        response: response.into(),
                    },
                    line,
                );
            }
            "message" if proto => record(next(1).into(), Kind::Message, line),
            "enum" if depth == 0 => record(next(1).into(), Kind::Type, line),
            "type" | "input" | "interface" | "scalar" | "union" if !proto && depth == 0 => {
                current = next(1);
                record(current.into(), Kind::Type, line);
            }
            _ if !proto
                && depth == 1
                && roots.contains(&current)
                && (next(1) == "(" || next(1) == ":")
                && i.checked_sub(1)
                    .is_some_and(|j| !matches!(tokens[j].0, "(" | ":")) =>
            {
                record(format!("{current}.{t}"), Kind::Field, line);
            }
            _ => {}
        }
    }
    out
}

pub(super) fn parse(path: &str, text: &str) -> Vec<Entity> {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("proto") => plain(text, true),
        Some("graphql" | "gql" | "graphqls") => plain(text, false),
        Some("json")
            if text.contains("\"openapi\"")
                || text.contains("\"swagger\"")
                || text.contains("\"asyncapi\"") =>
        {
            structured(text, true)
        }
        Some("yaml" | "yml")
            if text.contains("openapi") || text.contains("swagger") || text.contains("asyncapi") =>
        {
            structured(text, false)
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_api_schema_families() {
        let samples = [
            (
                "openapi.yaml",
                "openapi: '3.0.0'\npaths:\n  /ping:\n    get:\n      operationId: ping\n",
                "ping",
            ),
            (
                "openapi.json",
                r#"{"openapi":"3.1.0","paths":{"/ping":{"get":{"operationId":"ping"}}}}"#,
                "ping",
            ),
            (
                "events.yaml",
                "asyncapi: '3.0.0'\nchannels:\n  ticks:\n    address: ticks.v1\noperations:\n  onTick:\n    action: receive\n    channel:\n      $ref: '#/channels/ticks'\n",
                "onTick",
            ),
            (
                "types.graphql",
                "type Query { employee(id: ID!): Person }\ntype Person { id: ID }",
                "Query.employee",
            ),
            (
                "api.proto",
                "syntax = \"proto3\"; package inv; service Stocks { rpc Item (Ask) returns (Reply); } message Ask {}",
                "inv.Stocks.Item",
            ),
        ];
        for (path, text, operation) in samples {
            assert!(parse(path, text).iter().any(|e| e.name == operation), "{path}");
        }
    }
}
