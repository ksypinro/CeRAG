//! Pull requests and issues as searchable artefacts (BP-23: ING-040, ING-041, ING-045, ING-046).
//!
//! An artefact is one pull request or issue with its body, comments and reviews as entries. Every entry
//! keeps its author's association and trust class; the artefact's class is the least trusted of its
//! entries. Bodies arrive capped from the connector, with truncation marked.
//!
//! Artefacts are not generations: they change in place as discussion goes on. Writes are upserts that
//! keep the newest `updated_at`, so events delivered twice or out of order cannot roll one back
//! (INC-002). The local catalogue searches them with SQLite FTS5; the Postgres catalogue with
//! `tsvector`.

use cerag_core::trust::TrustClass;
use serde::{Deserialize, Serialize};

/// Pull request or issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtefactKind {
    /// A pull request (merge request on GitLab).
    PullRequest,
    /// An issue.
    Issue,
}

impl ArtefactKind {
    /// `pull_request` or `issue`.
    pub fn as_str(self) -> &'static str {
        match self {
            ArtefactKind::PullRequest => "pull_request",
            ArtefactKind::Issue => "issue",
        }
    }

    /// Parses [`Self::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pull_request" => Some(Self::PullRequest),
            "issue" => Some(Self::Issue),
            _ => None,
        }
    }
}

/// One piece of text in an artefact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Host ID (`body` for the description).
    pub id: String,
    /// `body`, `comment` or `review`.
    pub entry: String,
    /// Author login.
    pub author: String,
    /// Author association (`member`, `contributor`, …).
    pub association: String,
    /// Trust class from the association.
    pub trust: TrustClass,
    /// Text, capped.
    pub text: String,
    /// Original length when the text was cut (ING-046).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated_from: Option<usize>,
    /// Review decision (`approved`, `changes_requested`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Anchor: file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Anchor: line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// Anchor: commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Unix seconds.
    pub at: u64,
}

/// A pull request or issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artefact {
    /// Catalogue repository name.
    pub repo: String,
    /// Kind.
    pub kind: ArtefactKind,
    /// Number.
    pub number: u64,
    /// Title.
    pub title: String,
    /// `open`, `closed` or `merged`.
    pub state: String,
    /// Author login.
    pub author: String,
    /// Author association.
    pub association: String,
    /// Labels.
    pub labels: Vec<String>,
    /// Linked issues, pull requests and commits (`#12`, SHAs).
    pub links: Vec<String>,
    /// Pull requests: base branch and commit, head branch and commit, merge commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branches: Option<Branches>,
    /// Pull requests: changed files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    /// Description, comments and reviews, in time order.
    pub entries: Vec<Entry>,
    /// Unix seconds of the host's last update.
    pub updated_at: u64,
}

/// Branches and commits of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branches {
    /// Target branch.
    pub base_ref: String,
    /// Target commit.
    pub base_commit: String,
    /// Source branch.
    pub head_ref: String,
    /// Source commit.
    pub head_commit: String,
    /// Merge commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit: Option<String>,
}

impl Artefact {
    /// The least trusted class among its entries (External when it has none).
    pub fn trust(&self) -> TrustClass {
        if self.entries.is_empty() {
            return TrustClass::External;
        }
        TrustClass::least_trusted(self.entries.iter().map(|e| e.trust))
    }

    /// Whether any entry was cut.
    pub fn truncated(&self) -> bool {
        self.entries.iter().any(|e| e.truncated_from.is_some())
    }

    /// The text full-text search indexes: every entry.
    pub fn search_text(&self) -> String {
        let mut s = String::new();
        for e in &self.entries {
            s.push_str(&e.text);
            s.push('\n');
        }
        s
    }
}

/// What to look for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtefactQuery {
    /// Words to match in titles and text; empty lists by recency.
    pub text: String,
    /// Only this kind.
    pub kind: Option<ArtefactKind>,
    /// Only this state.
    pub state: Option<String>,
    /// Only with this label.
    pub label: Option<String>,
    /// Only by this author.
    pub author: Option<String>,
    /// At most this many.
    pub limit: usize,
}

impl ArtefactQuery {
    /// Whether an artefact passes the filters (not the text).
    pub fn admits(&self, a: &Artefact) -> bool {
        self.kind.is_none_or(|k| k == a.kind)
            && self.state.as_ref().is_none_or(|s| *s == a.state)
            && self
                .label
                .as_ref()
                .is_none_or(|l| a.labels.iter().any(|x| x == l))
            && self.author.as_ref().is_none_or(|u| *u == a.author)
    }
}

/// The FTS5 query for free text: each word quoted (so operators in user text are inert), all required.
pub fn fts_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .take(16)
        .map(|w| format!("\"{}\"", w.to_lowercase()))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_text_cannot_inject_fts_operators() {
        assert_eq!(
            fts_query("checkout NEAR(x) OR \"y\"").unwrap(),
            "\"checkout\" \"near\" \"x\" \"or\" \"y\""
        );
        assert_eq!(fts_query(" -- "), None);
    }
}
