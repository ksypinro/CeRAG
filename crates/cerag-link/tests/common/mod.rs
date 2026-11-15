//! Helpers: parse files into a memory store and link them; read annotated fixtures.

#![allow(dead_code)]

use cerag_cas::{MemoryStore, SegmentKey, SegmentStore};
use cerag_link::{FileInput, LinkReport, is_manifest, link};
use cerag_parse::{Job, Overrides, Registry, worker::run_job};
use std::path::Path;

/// Parses `files` (path, content) into `store` and links them.
pub fn link_files(store: &MemoryStore, files: &[(String, String)]) -> LinkReport {
    let inputs = inputs_flagged(store, files, &[]);
    let manifests = files
        .iter()
        .filter(|(p, _)| is_manifest(p))
        .map(|(p, s)| (p.clone(), s.as_bytes().to_vec()))
        .collect();
    link(store, &inputs, &manifests, &Default::default()).unwrap()
}

/// Parses `files` into `store` and links them with their project graph (BP-17).
pub fn link_with_projects(store: &MemoryStore, files: &[(String, String)]) -> LinkReport {
    let inputs = inputs_flagged(store, files, &[]);
    let manifests = files
        .iter()
        .filter(|(p, _)| is_manifest(p))
        .map(|(p, s)| (p.clone(), s.as_bytes().to_vec()))
        .collect();
    let paths: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    let project_files = files
        .iter()
        .filter(|(p, _)| cerag_projects::is_project_file(p))
        .map(|(p, s)| (p.clone(), s.as_bytes().to_vec()))
        .collect();
    let g = cerag_projects::analyse(&paths, &project_files, &Default::default());
    link(store, &inputs, &manifests, &g).unwrap()
}

/// Parses `files` into `store`; `tests` are marked as tests, as the classifier would.
pub fn inputs_flagged(store: &MemoryStore, files: &[(String, String)], tests: &[&str]) -> Vec<FileInput> {
    let reg = Registry::builtin();
    let mut inputs = Vec::new();
    for (path, src) in files {
        if is_manifest(path) {
            continue;
        }
        // Registry languages, and host formats (Markdown) as ingest parses them.
        let language = match reg.detect(path, Some(src.as_bytes()), &Overrides::default()) {
            Some(l) => Some(l.name.clone()),
            None if cerag_parse::embedded::Host::of(path).is_some() => None,
            None => continue,
        };
        let facts = run_job(&Job {
            path: path.clone(),
            language,
            bytes: src.as_bytes().to_vec(),
            occurrences: true,
            timeout_ms: 10_000,
        })
        .unwrap();
        let key = SegmentKey::of_content("test facts", format!("{path}\0{src}").as_bytes());
        store.put(&key, &facts).unwrap();
        inputs.push(FileInput {
            path: path.clone(),
            facts: key,
            test: tests.contains(&path.as_str()),
        });
    }
    inputs
}

/// Every file under `dir`, as (relative path, content).
pub fn read_dir(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
                if rel != "README.md" {
                    out.push((rel, std::fs::read_to_string(&p).unwrap()));
                }
            }
        }
    }
    out.sort();
    out
}

/// The fixture directory of a language.
pub fn fixture(lang: &str) -> Vec<(String, String)> {
    read_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(lang),
    )
}
