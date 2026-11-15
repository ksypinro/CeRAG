//! The tools with the project graph (BP-17): `dependencies` for projects and packages, project scope in
//! `search` and the graph tools, licences in `search` results, and projects in `repo_map`.

mod fixture;

use cerag_catalog::{Index, ingest};
use cerag_tools::envelope::{Data, Envelope};
use fixture::{call, engine, git, ok, opts, write};
use serde_json::json;

const MIT: &str = "MIT License\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software.\n";

fn project() -> (tempfile::TempDir, cerag_tools::Engine) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(&src, "LICENSE", MIT);
    write(
        &src,
        "package.json",
        r#"{ "name": "mono", "private": true, "workspaces": ["packages/*"] }"#,
    );
    write(
        &src,
        "package-lock.json",
        r#"{ "lockfileVersion": 3, "packages": {
  "": { "name": "mono" },
  "packages/web": { "name": "@acme/web", "dependencies": { "react": "^18.2.0" } },
  "node_modules/react": { "version": "18.2.0", "integrity": "sha512-react", "license": "MIT", "dependencies": { "loose-envify": "^1.1.0" } },
  "node_modules/loose-envify": { "version": "1.4.0" }
} }"#,
    );
    write(
        &src,
        "packages/web/package.json",
        r#"{ "name": "@acme/web", "dependencies": { "react": "^18.2.0", "@acme/ui": "workspace:*" } }"#,
    );
    write(
        &src,
        "packages/web/app.js",
        "import React from 'react';\nimport { Button } from '../ui/index.js';\n\nexport function render() {\n  return Button();\n}\n",
    );
    write(
        &src,
        "packages/ui/package.json",
        r#"{ "name": "@acme/ui", "version": "1.0.0", "main": "index.js" }"#,
    );
    write(
        &src,
        "packages/ui/index.js",
        "// SPDX-License-Identifier: Apache-2.0\nexport function Button() {\n  return 'button';\n}\n",
    );
    write(
        &src,
        "services/api/pyproject.toml",
        "[project]\nname = \"api\"\nversion = \"0.3.0\"\ndependencies = [\"requests>=2.31\"]\n",
    );
    write(
        &src,
        "services/api/uv.lock",
        "version = 1\n\n[[package]]\nname = \"requests\"\nversion = \"2.31.0\"\nsource = { registry = \"https://pypi.org/simple\" }\ndependencies = [{ name = \"certifi\" }]\n\n[[package]]\nname = \"certifi\"\nversion = \"2024.2.2\"\nsource = { registry = \"https://pypi.org/simple\" }\n",
    );
    write(
        &src,
        "services/api/api/client.py",
        "import requests\n\n\ndef fetch(url):\n    return requests.get(url)\n",
    );
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = cerag_git::Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    ingest(&repo, &idx.store, &idx.catalog, &opts("t")).unwrap();
    let e = engine(idx, &src, "t");
    (tmp, e)
}

/// (name, kind, version, direct, licence, manifest).
type Row = (String, String, Option<String>, bool, Option<String>, String);

fn packages(e: &Envelope) -> Vec<Row> {
    e.results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Package {
                name,
                dependency_kind,
                version,
                direct,
                licence,
                manifest,
                ..
            } => Some((
                name.clone(),
                dependency_kind.clone(),
                version.clone(),
                *direct,
                licence.clone(),
                manifest.clone(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn dependencies_of_projects_and_packages() {
    let (_t, e) = project();
    let web = packages(&ok(&e, "dependencies", json!({"target": "@acme/web"})));
    assert_eq!(
        web,
        [
            (
                "@acme/ui".to_string(),
                "project".to_string(),
                None,
                true,
                Some("MIT".to_string()),
                "packages/web/package.json:1".to_string()
            ),
            (
                "react".into(),
                "package".into(),
                Some("18.2.0".into()),
                true,
                Some("MIT".into()),
                "packages/web/package.json:1".into()
            ),
        ]
    );
    let all = packages(&ok(
        &e,
        "dependencies",
        json!({"target": "packages/web", "transitive": true}),
    ));
    assert!(
        all.iter()
            .any(|p| p.0 == "loose-envify" && !p.3 && p.5.starts_with("package-lock.json:")),
        "{all:?}"
    );
    let dependents = packages(&ok(
        &e,
        "dependencies",
        json!({"target": "@acme/ui", "direction": "in"}),
    ));
    assert_eq!(
        dependents.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
        ["@acme/web"]
    );
    let users = packages(&ok(
        &e,
        "dependencies",
        json!({"target": "react", "direction": "in"}),
    ));
    assert_eq!(
        users
            .iter()
            .map(|p| (p.0.as_str(), p.2.as_deref()))
            .collect::<Vec<_>>(),
        [("react", Some("18.2.0"))]
    );
    let api = ok(&e, "dependencies", json!({"target": "services/api"}));
    assert_eq!(packages(&api)[0].2.as_deref(), Some("2.31.0"));
    assert!(
        api.notes.iter().any(|n| n.contains("1 transitive packages")),
        "{:?}",
        api.notes
    );
    // A directory inside a project: external imports matched to the declared package.
    let dir = ok(&e, "dependencies", json!({"target": "services/api/api"}));
    let ext: Vec<(String, Option<String>, Option<String>)> = dir
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Dependency {
                target,
                package,
                version,
                ..
            } => Some((target.clone(), package.clone(), version.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        ext,
        [(
            "requests".to_string(),
            Some("requests".to_string()),
            Some("2.31.0".to_string())
        )]
    );
    let text = cerag_tools::render::envelope(&ok(&e, "dependencies", json!({"target": "@acme/web"})));
    assert!(text.contains("react 18.2.0 (requires ^18.2.0)"), "{text}");
}

#[test]
fn search_scoped_to_a_project_with_licences() {
    let (_t, e) = project();
    let all = ok(&e, "search", json!({"query": "Button", "mode": "literal"}));
    assert!(
        all.results
            .iter()
            .any(|it| it.citation.starts_with("packages/web/"))
    );
    let ui = ok(
        &e,
        "search",
        json!({"query": "Button", "mode": "literal", "paths": ["@acme/ui"], "detail": "full"}),
    );
    assert!(!ui.results.is_empty());
    for it in &ui.results {
        assert!(it.citation.starts_with("packages/ui/"), "{}", it.citation);
        assert_eq!(it.project.as_deref(), Some("@acme/ui"));
        assert_eq!(
            it.licence.as_deref(),
            Some("Apache-2.0"),
            "the file's SPDX header"
        );
    }
    let web = ok(
        &e,
        "search",
        json!({"query": "render", "mode": "literal", "paths": ["@acme/web"], "detail": "full"}),
    );
    assert_eq!(
        web.results[0].licence.as_deref(),
        Some("MIT"),
        "the repository licence, inherited"
    );
    let plain = ok(&e, "search", json!({"query": "render", "mode": "literal"}));
    assert!(
        plain
            .results
            .iter()
            .all(|it| it.licence.is_none() && it.project.is_none()),
        "only on request"
    );
    assert!(cerag_tools::render::envelope(&web).contains("{@acme/web · MIT}"));
}

#[test]
fn repo_map_lists_projects() {
    let (_t, e) = project();
    let m = ok(&e, "repo_map", json!({}));
    let projects: Vec<(String, Option<String>, String)> = m
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Project {
                path,
                name,
                ecosystem,
                ..
            } => Some((path.clone(), name.clone(), ecosystem.clone())),
            _ => None,
        })
        .collect();
    assert!(
        projects.contains(&(".".to_string(), Some("mono".to_string()), "npm".to_string())),
        "{projects:?}"
    );
    assert!(
        projects.contains(&(
            "packages/ui".to_string(),
            Some("@acme/ui".to_string()),
            "npm".to_string()
        )),
        "{projects:?}"
    );
    assert!(
        projects.contains(&(
            "services/api".to_string(),
            Some("api".to_string()),
            "pip+uv".to_string()
        )),
        "{projects:?}"
    );
}

#[test]
fn graph_tools_report_and_filter_projects() {
    let (_t, e) = project();
    let callers = ok(
        &e,
        "graph",
        json!({"symbol": "packages/ui/index.js#Button", "relation": "callers"}),
    );
    assert!(
        callers
            .results
            .iter()
            .any(|it| it.project.as_deref() == Some("@acme/web"))
    );
    assert!(
        callers.notes.iter().any(|n| n.contains("other project")),
        "{:?}",
        callers.notes
    );
    let scoped = ok(
        &e,
        "graph",
        json!({"symbol": "packages/ui/index.js#Button", "relation": "callers", "project": "@acme/ui"}),
    );
    assert!(scoped.results.is_empty());
    let bad = call(
        &e,
        "graph",
        json!({"symbol": "packages/ui/index.js#Button", "relation": "callers", "project": "nope"}),
    )
    .unwrap_err();
    assert_eq!(bad.parameter.as_deref(), Some("project"));
    let refs = ok(&e, "references", json!({"symbol": "packages/ui/index.js#Button"}));
    assert!(refs.results.iter().all(|it| it.project.is_some()));
    let imp = ok(&e, "impact", json!({"symbol": "packages/ui/index.js#Button"}));
    assert!(
        imp.notes.iter().any(|n| n.contains("in 2 projects")),
        "{:?}",
        imp.notes
    );
}
