//! Versioned registration rules for widely used routing frameworks.

use cerag_facts::{FactSegment, Occurrence};
use cerag_link::model::Rule;
use regex::Regex;
use std::sync::LazyLock;

pub(super) struct Plugin {
    pub name: &'static str,
    pub version: u32,
    extensions: &'static [&'static str],
    pattern: Regex,
    rule: Rule,
}

impl Plugin {
    fn new(name: &'static str, extensions: &'static [&'static str], pattern: &str, rule: Rule) -> Self {
        Self {
            name,
            version: 2,
            extensions,
            pattern: Regex::new(pattern).unwrap(),
            rule,
        }
    }

    pub fn registrations<'a>(
        &self,
        path: &str,
        source: &'a str,
        facts: &FactSegment,
    ) -> Vec<Registration<'a>> {
        if !self
            .extensions
            .contains(&path.rsplit('.').next().unwrap_or_default())
        {
            return Vec::new();
        }
        self.pattern
            .captures_iter(source)
            .take(1000)
            .filter_map(|m| {
                let site = m.get(0)?;
                let verb = m.name("verb");
                occurrence(facts, m.name("anchor").or(verb)?)?;
                if !self.receiver_is_known(&m, source, facts) {
                    return None;
                }
                let route = m.name("path")?.as_str();
                let (method, path) = route
                    .split_once(' ')
                    .filter(|(m, p)| {
                        p.starts_with('/') && super::schema::HTTP.contains(&m.to_ascii_lowercase().as_str())
                    })
                    .map_or_else(
                        || (m.name("verb").map_or("*", |v| v.as_str()), route),
                        |(m, p)| (m, p),
                    );
                let method = match method.strip_suffix("Mapping").unwrap_or(method) {
                    "route" | "Get" => "GET",
                    other => other,
                }
                .to_ascii_uppercase();
                if !path.starts_with('/')
                    || self.name == "Flask" && method == "GET" && site.as_str().contains("methods")
                {
                    return None;
                }
                debug_assert!(
                    self.rule
                        .evidence_extractor()
                        .is_some_and(|v| v.ends_with(&format!("/{}", self.version)))
                );
                Some(Registration {
                    method,
                    path: path.into(),
                    handler: m.name("handler"),
                    at: site.start(),
                    end: site.end(),
                    rule: self.rule,
                })
            })
            .collect()
    }
    fn receiver_is_known(&self, captures: &regex::Captures<'_>, source: &str, facts: &FactSegment) -> bool {
        match self.rule {
            Rule::GoHttpRoute => captures
                .name("receiver")
                .is_some_and(|at| imported(facts, at, "net/http", "http")),
            Rule::SpringRoute => captures.name("verb").is_some_and(|at| {
                let module = format!("org.springframework.web.bind.annotation.{}", at.as_str());
                imported(facts, at, &module, at.as_str())
            }),
            Rule::FlaskRoute | Rule::ExpressRoute => {
                let Some(receiver) = captures.name("receiver") else {
                    return false;
                };
                let (constructor, package) = if self.rule == Rule::FlaskRoute {
                    (&*FLASK_APP, "flask")
                } else {
                    (&*EXPRESS_APP, "express")
                };
                let mut definitions = constructor
                    .captures_iter(&source[..receiver.start()])
                    .filter(|m| {
                        &m["receiver"] == receiver.as_str()
                            && m.name("ctor")
                                .is_some_and(|at| imported(facts, at, package, at.as_str()))
                    })
                    .filter_map(|m| m.name("receiver"));
                let Some(def) = definitions.next() else {
                    return false;
                };
                definitions.next().is_none()
                    && occurrence(facts, def).is_some()
                    && matches_binding(facts, receiver, |offset| offset == def.start())
            }
            Rule::AxumRoute => {
                captures
                    .name("receiver")
                    .is_some_and(|at| imported(facts, at, "axum::Router", "Router"))
                    && captures.name("verb").is_some_and(|at| {
                        imported(facts, at, &format!("axum::routing::{}", at.as_str()), at.as_str())
                    })
            }
            _ => false,
        }
    }
}

static FLASK_APP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*(?P<receiver>\w+)\s*=\s*(?P<ctor>Flask)\(").unwrap());

static EXPRESS_APP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*(?:const|let|var)\s+(?P<receiver>\w+)\s*=\s*(?P<ctor>express)\(").unwrap()
});

pub(super) fn occurrence<'a>(facts: &'a FactSegment, name: regex::Match<'_>) -> Option<&'a Occurrence> {
    facts.occurrences.iter().find(|o| {
        o.range.start as usize == name.start()
            && o.range.end as usize == name.end()
            && o.name == name.as_str()
    })
}

pub(super) fn matches_binding(
    facts: &FactSegment,
    name: regex::Match<'_>,
    expected: impl Fn(usize) -> bool,
) -> bool {
    let Some(o) = occurrence(facts, name).filter(|o| o.qualifier.is_none()) else {
        return false;
    };
    if let Some((scope, binding)) = o.binding {
        return facts
            .scopes
            .get(scope as usize)
            .and_then(|s| s.bindings.get(binding as usize))
            .is_some_and(|b| expected(b.name_range.start as usize));
    }
    // Some packs leave symbols unbound. Reject conflicting bindings in any visible scope.
    facts
        .scopes
        .iter()
        .filter(|s| s.range.start <= o.range.start && s.range.end >= o.range.end)
        .flat_map(|s| &s.bindings)
        .filter(|b| b.name == o.name)
        .all(|b| expected(b.name_range.start as usize))
}

pub(super) fn imported(facts: &FactSegment, at: regex::Match<'_>, module: &str, canonical: &str) -> bool {
    facts.imports.iter().any(|i| {
        i.specifier == module
            && i.alias.as_deref().unwrap_or(canonical) == at.as_str()
            && matches_binding(facts, at, |offset| {
                i.range.start as usize <= offset && offset < i.range.end as usize
            })
    })
}

pub(super) struct Registration<'a> {
    pub method: String,
    pub path: String,
    pub handler: Option<regex::Match<'a>>,
    pub at: usize,
    pub end: usize,
    pub rule: Rule,
}

pub(super) static PLUGINS: LazyLock<[Plugin; 5]> = LazyLock::new(|| {
    [
        Plugin::new(
            "Flask",
            &["py"],
            r#"(?m)^\s*@(?P<receiver>\w+)\.(?P<verb>get|post|put|delete|patch|route)\(\s*["'](?P<path>[^"'\n]+)["'][^\n]*"#,
            Rule::FlaskRoute,
        ),
        Plugin::new(
            "Express",
            &["js", "mjs", "cjs", "ts", "tsx"],
            r#"(?m)^\s*(?P<receiver>\w+)\.(?P<verb>get|post|put|delete|patch)\(\s*["'](?P<path>[^"'\n]+)["']\s*,\s*(?P<handler>\w+)\s*\)"#,
            Rule::ExpressRoute,
        ),
        Plugin::new(
            "Spring",
            &["java"],
            r#"(?m)^\s*@(?P<verb>GetMapping|PostMapping|PutMapping|DeleteMapping|PatchMapping)\(\s*(?:value\s*=\s*)?"(?P<path>[^"\n]+)"[^\n]*"#,
            Rule::SpringRoute,
        ),
        Plugin::new(
            "net/http",
            &["go"],
            r#"\b(?P<receiver>http)\.(?P<anchor>HandleFunc)\(\s*"(?P<path>[^"\n]+)"\s*,\s*(?P<handler>\w+)\s*\)"#,
            Rule::GoHttpRoute,
        ),
        Plugin::new(
            "axum",
            &["rs"],
            r#"(?P<receiver>Router)::new\(\)\.(?P<anchor>route)\(\s*"(?P<path>[^"\n]+)"\s*,\s*(?P<verb>get|post|put|delete|patch)\(\s*(?P<handler>\w+)\s*\)"#,
            Rule::AxumRoute,
        ),
    ]
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_plugin_extracts_its_fixture() {
        let fixtures = [
            (
                "routes.py",
                "from flask import Flask\napp = Flask(__name__)\n@app.get('/ping')\ndef ping(): pass",
            ),
            (
                "routes.ts",
                "import express from 'express';\nconst app = express();\napp.get('/ping', ping);",
            ),
            (
                "Routes.java",
                "import org.springframework.web.bind.annotation.GetMapping;\nclass Routes {\n@GetMapping(\"/ping\")\nvoid ping() {}\n}",
            ),
            (
                "routes.go",
                "import \"net/http\"\nfunc main() { http.HandleFunc(\"GET /ping\", ping) }",
            ),
            (
                "routes.rs",
                "use axum::routing::get;\nuse axum::Router;\nfn main() { Router::new().route(\"/ping\", get(ping)); }",
            ),
        ];
        for (p, (path, source)) in PLUGINS.iter().zip(fixtures) {
            let parse = |text: &str| {
                let lang = cerag_parse::Registry::builtin()
                    .detect(path, None, &Default::default())
                    .unwrap();
                cerag_parse::extract_text(lang, text.as_bytes(), &Default::default()).unwrap()
            };
            let facts = parse(source);
            let r = p.registrations(path, source, &facts);
            assert_eq!(r.len(), 1, "{}", p.name);
            assert_eq!((&*r[0].method, &*r[0].path), ("GET", "/ping"), "{}", p.name);
            assert_eq!(r[0].rule, p.rule);
            let commented = match p.name {
                "Flask" => source.replace("@app.get", "# @app.get"),
                "Express" => source.replace("app.get", "// app.get"),
                "Spring" => source.replace("@GetMapping", "// @GetMapping"),
                "net/http" => source
                    .replace("http.HandleFunc", "/* http.HandleFunc")
                    .replace("ping) }", "ping) */ }"),
                _ => source
                    .replace("Router::new()", "/* Router::new()")
                    .replace("get(ping));", "get(ping)); */"),
            };
            assert!(
                p.registrations(path, &commented, &parse(&commented)).is_empty(),
                "{} accepted a comment",
                p.name
            );
            let quoted = match p.name {
                "Flask" => source.replace("@app.get('/ping')", "example = \"\"\"\n@app.get('/ping')\n\"\"\""),
                "Express" => source.replace(
                    "app.get('/ping', ping);",
                    "const example = `\napp.get('/ping', ping);\n`;",
                ),
                "Spring" => source.replace(
                    "@GetMapping(\"/ping\")",
                    "String example = \"\"\"\n@GetMapping(\"/ping\")\n\"\"\";",
                ),
                "net/http" => source.replace(
                    "http.HandleFunc(\"GET /ping\", ping)",
                    "_ = `http.HandleFunc(\"GET /ping\", ping)`",
                ),
                _ => source.replace(
                    "Router::new().route(\"/ping\", get(ping));",
                    "let _ = r#\"Router::new().route(\"/ping\", get(ping));\"#;",
                ),
            };
            assert!(
                p.registrations(path, &quoted, &parse(&quoted)).is_empty(),
                "{} accepted a string",
                p.name
            );
        }
    }
}
