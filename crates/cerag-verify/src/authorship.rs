//! Authorship records (VER-106; control C-44): line-level attribution of a change to the agent
//! (with its model and run) or to people, in an open format, stored in Git notes and linked from
//! the attestation by digest.
//!
//! Format `cerag-authorship/v1` (JSON):
//!
//! ```text
//! { "format": "cerag-authorship/v1", "base_commit": …, "patch_sha256": …,
//!   "authors": [ { "id": "a1", "kind": "agent", "name": …, "model": …, "run_id": … },
//!                { "id": "h1", "kind": "human", "name": … } ],
//!   "files": [ { "path": …, "ranges": [ { "start": 3, "end": 7, "author": "a1" } ] } ] }
//! ```
//!
//! Lines are the patched file's added lines. A line counts as the agent's when the agent's own
//! patch added the same text to the same file; every other added line is the person's.

use crate::patch::Patch;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The Git notes ref the records live under.
pub const NOTES_REF: &str = "refs/notes/cerag-authorship";

/// An author.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    /// Id within the record.
    pub id: String,
    /// `agent` or `human`.
    pub kind: String,
    /// Agent or person.
    pub name: String,
    /// Model, for an agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Run, for an agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

/// A range of lines by one author.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    /// First line, 1-based.
    pub start: usize,
    /// Last line, inclusive.
    pub end: usize,
    /// Author id.
    pub author: String,
}

/// A file's attribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    /// Path after the change.
    pub path: String,
    /// Ranges of added lines.
    pub ranges: Vec<Range>,
}

/// A record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// `cerag-authorship/v1`.
    pub format: String,
    /// Base commit.
    pub base_commit: String,
    /// The patch attributed.
    pub patch_sha256: String,
    /// Authors.
    pub authors: Vec<Author>,
    /// Files.
    pub files: Vec<FileRecord>,
}

/// Who wrote the agent's part.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentPart {
    /// The agent's own patch, before any person's edits (none: the whole change is the person's,
    /// or the agent's when `all_agent`).
    pub agent_patch: Option<String>,
    /// The agent.
    pub agent: String,
    /// Model.
    pub model: Option<String>,
    /// Run.
    pub run_id: Option<String>,
    /// The person.
    pub human: String,
    /// The agent wrote everything (no agent patch to compare with).
    pub all_agent: bool,
}

/// Attributes a final patch's added lines.
pub fn attribute(base_commit: &str, patch_text: &str, patch: &Patch, part: &AgentPart) -> Record {
    let agent_lines: Vec<(String, String)> = part
        .agent_patch
        .as_deref()
        .map(|t| {
            crate::patch::parse(t)
                .files
                .iter()
                .flat_map(|c| {
                    c.added
                        .iter()
                        .map(|(_, l)| (c.path().to_string(), l.clone()))
                        .collect::<Vec<_>>()
                })
                .collect()
        })
        .unwrap_or_default();
    let authors = vec![
        Author {
            id: "a1".into(),
            kind: "agent".into(),
            name: part.agent.clone(),
            model: part.model.clone(),
            run_id: part.run_id.clone(),
        },
        Author {
            id: "h1".into(),
            kind: "human".into(),
            name: part.human.clone(),
            model: None,
            run_id: None,
        },
    ];
    let mut files = Vec::new();
    for c in patch.files.iter().filter(|c| !c.added.is_empty()) {
        let mut ranges: Vec<Range> = Vec::new();
        for (ln, l) in &c.added {
            let who = if part.all_agent || agent_lines.iter().any(|(p, t)| p == c.path() && t == l) {
                "a1"
            } else {
                "h1"
            };
            match ranges.last_mut() {
                Some(r) if r.author == who && r.end + 1 == *ln => r.end = *ln,
                _ => ranges.push(Range {
                    start: *ln,
                    end: *ln,
                    author: who.into(),
                }),
            }
        }
        files.push(FileRecord {
            path: c.path().into(),
            ranges,
        });
    }
    Record {
        format: "cerag-authorship/v1".into(),
        base_commit: base_commit.into(),
        patch_sha256: crate::attest::sha256(patch_text.as_bytes()),
        authors,
        files,
    }
}

/// Stores a record as a Git note on a commit (the change's commit once it exists).
pub fn write_note(repo: &Path, commit: &str, record: &Record) -> Result<(), String> {
    let text = serde_json::to_string_pretty(record).map_err(|e| e.to_string())?;
    let o = cerag_git::git_command(Some(repo))
        .args([
            "-c",
            "user.name=cerag",
            "-c",
            "user.email=cerag@localhost",
            "notes",
            "--ref",
            NOTES_REF,
            "add",
            "-f",
            "-m",
            &text,
            commit,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(())
}

/// Reads a commit's record.
pub fn read_note(repo: &Path, commit: &str) -> Option<Record> {
    let o = cerag_git::git_command(Some(repo))
        .args(["notes", "--ref", NOTES_REF, "show", commit])
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| serde_json::from_slice(&o.stdout).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_attributed_and_stored_in_notes() {
        let agent = "diff --git a/m.py b/m.py\n--- a/m.py\n+++ b/m.py\n@@ -1,0 +1,2 @@\n+def f(x):\n+    return x + 1\n";
        let fin = "diff --git a/m.py b/m.py\n--- a/m.py\n+++ b/m.py\n@@ -1,0 +1,3 @@\n+def f(x):\n+    # reviewed: adds one\n+    return x + 1\n";
        let p = crate::patch::parse(fin);
        let part = AgentPart {
            agent_patch: Some(agent.into()),
            agent: "cerag-agent".into(),
            model: Some("example/model".into()),
            run_id: Some("run-1".into()),
            human: "Ada".into(),
            all_agent: false,
        };
        let r = attribute("abc", fin, &p, &part);
        let got: Vec<(usize, usize, &str)> = r.files[0]
            .ranges
            .iter()
            .map(|x| (x.start, x.end, x.author.as_str()))
            .collect();
        assert_eq!(got, [(1, 1, "a1"), (2, 2, "h1"), (3, 3, "a1")]);
        let repo = tempfile::tempdir().unwrap();
        let g = |a: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args([
                        "-c",
                        "user.name=t",
                        "-c",
                        "user.email=t@t",
                        "-c",
                        "commit.gpgsign=false"
                    ])
                    .args(a)
                    .current_dir(repo.path())
                    .status()
                    .unwrap()
                    .success()
            )
        };
        g(&["init", "-q"]);
        g(&["commit", "-q", "--allow-empty", "-m", "c"]);
        write_note(repo.path(), "HEAD", &r).unwrap();
        assert_eq!(read_note(repo.path(), "HEAD").unwrap(), r);
    }
}
