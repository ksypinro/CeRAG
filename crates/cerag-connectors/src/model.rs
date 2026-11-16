//! What connectors return: repositories, refs, pull requests, issues, reviews and comments, and the
//! normalised events webhooks carry (ING-040, ING-041, ING-045, ING-046, INC-001).

use cerag_core::trust::TrustClass;
use serde::{Deserialize, Serialize};

/// A repository on a code host.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RepoName {
    /// Host name: `github.com`, `gitlab.example.com`.
    pub host: String,
    /// Owner, organisation or group path (`acme`, `acme/platform`).
    pub owner: String,
    /// Repository name.
    pub name: String,
}

impl RepoName {
    /// A repository name.
    pub fn new(host: &str, owner: &str, name: &str) -> Self {
        Self {
            host: host.into(),
            owner: owner.into(),
            name: name.into(),
        }
    }

    /// `owner/name`.
    pub fn path(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// The catalogue name: `host/owner/name`.
    pub fn catalog_name(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.name)
    }

    /// Parses `host/owner/name` (the owner may contain `/`).
    pub fn parse(s: &str) -> Option<Self> {
        let (host, rest) = s.split_once('/')?;
        let (owner, name) = rest.rsplit_once('/')?;
        (!host.is_empty() && !owner.is_empty() && !name.is_empty()).then(|| Self::new(host, owner, name))
    }
}

impl std::fmt::Display for RepoName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.catalog_name())
    }
}

/// A ref on the host and the commit it points at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HostRef {
    /// Full name: `refs/heads/main`, `refs/tags/v1`.
    pub name: String,
    /// Commit SHA.
    pub commit: String,
}

/// How the author of a piece of text relates to the repository (ING-041). The host reports it; it
/// decides the text's trust class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Association {
    /// Owns the repository or organisation.
    Owner,
    /// A member of the organisation.
    Member,
    /// Invited to collaborate on the repository.
    Collaborator,
    /// Has contributed before, from outside.
    Contributor,
    /// First contribution to this repository.
    FirstTimeContributor,
    /// First contribution anywhere on the host.
    FirstTimer,
    /// A placeholder account from an import.
    Mannequin,
    /// No relationship.
    None,
}

impl Association {
    /// From GitHub's `author_association`.
    pub fn from_github(s: &str) -> Self {
        match s {
            "OWNER" => Self::Owner,
            "MEMBER" => Self::Member,
            "COLLABORATOR" => Self::Collaborator,
            "CONTRIBUTOR" => Self::Contributor,
            "FIRST_TIME_CONTRIBUTOR" => Self::FirstTimeContributor,
            "FIRST_TIMER" => Self::FirstTimer,
            "MANNEQUIN" => Self::Mannequin,
            _ => Self::None,
        }
    }

    /// From a GitLab access level (10 guest, 20 reporter, 30 developer, 40 maintainer, 50 owner); no
    /// membership is `None`.
    pub fn from_gitlab_access(level: Option<u64>) -> Self {
        match level {
            Some(50) => Self::Owner,
            Some(l) if l >= 30 => Self::Member,
            Some(_) => Self::Collaborator,
            None => Self::None,
        }
    }

    /// Whether the author is inside the organisation.
    pub fn is_internal(self) -> bool {
        matches!(self, Self::Owner | Self::Member | Self::Collaborator)
    }

    /// The trust class of text this author wrote (Section 6.8): `R2` from inside the organisation
    /// (unreviewed), `X` from outside.
    pub fn trust(self) -> TrustClass {
        if self.is_internal() {
            TrustClass::UnreviewedRepo
        } else {
            TrustClass::External
        }
    }
}

/// Bodies are capped (ING-046): descriptions and issue bodies at 64 KiB, comments at 16 KiB.
pub const BODY_CAP: usize = 64 * 1024;
/// The cap for comments and reviews.
pub const COMMENT_CAP: usize = 16 * 1024;

/// Text from the host, capped, with truncation marked.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Text {
    /// The text, at most the cap in bytes, cut at a character boundary.
    pub body: String,
    /// The original length in bytes, when it was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated_from: Option<usize>,
}

impl Text {
    /// Caps `s` at `cap` bytes.
    pub fn capped(s: &str, cap: usize) -> Self {
        if s.len() <= cap {
            return Self {
                body: s.to_string(),
                truncated_from: None,
            };
        }
        let mut end = cap;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        Self {
            body: s[..end].to_string(),
            truncated_from: Some(s.len()),
        }
    }

    /// Whether it was cut.
    pub fn is_truncated(&self) -> bool {
        self.truncated_from.is_some()
    }
}

/// A person on the host and their relation to the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    /// Login or username.
    pub login: String,
    /// Relation to the repository.
    pub association: Association,
}

/// A comment: on an issue or pull request, or anchored to a file and line at a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    /// Host ID.
    pub id: String,
    /// Author.
    pub author: Author,
    /// Text.
    pub body: Text,
    /// File the comment is anchored to (review comments).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Line in that file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// Commit the anchor refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Unix seconds.
    pub created_at: u64,
}

/// A review decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    /// Approved.
    Approved,
    /// Changes requested.
    ChangesRequested,
    /// A comment without a decision.
    Commented,
    /// Dismissed.
    Dismissed,
    /// Not submitted.
    Pending,
}

/// A review of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// Host ID.
    pub id: String,
    /// Reviewer.
    pub author: Author,
    /// Decision.
    pub state: ReviewState,
    /// Summary text.
    pub body: Text,
    /// Commit reviewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Unix seconds.
    pub submitted_at: u64,
}

/// Open, closed, or merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Open.
    Open,
    /// Closed without merging.
    Closed,
    /// Merged (pull requests).
    Merged,
}

/// A pull request (merge request on GitLab) (ING-040).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    /// Number (IID on GitLab).
    pub number: u64,
    /// Title.
    pub title: Text,
    /// Description.
    pub body: Text,
    /// State.
    pub state: State,
    /// Author.
    pub author: Author,
    /// Target branch.
    pub base_ref: String,
    /// Target commit when last updated.
    pub base_commit: String,
    /// Source branch.
    pub head_ref: String,
    /// Source commit.
    pub head_commit: String,
    /// Merge commit, once merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit: Option<String>,
    /// Labels.
    pub labels: Vec<String>,
    /// Issues it links (`fixes #12`, `closes #3`).
    pub linked_issues: Vec<u64>,
    /// Changed files.
    pub changed_files: Vec<String>,
    /// Reviews.
    pub reviews: Vec<Review>,
    /// Conversation and review comments.
    pub comments: Vec<Comment>,
    /// Unix seconds.
    pub updated_at: u64,
}

/// An issue (ING-041).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    /// Number (IID on GitLab).
    pub number: u64,
    /// Title.
    pub title: Text,
    /// Body.
    pub body: Text,
    /// State.
    pub state: State,
    /// Author.
    pub author: Author,
    /// Labels.
    pub labels: Vec<String>,
    /// Comments.
    pub comments: Vec<Comment>,
    /// Pull requests and commits it mentions.
    pub linked: Vec<String>,
    /// Unix seconds.
    pub updated_at: u64,
}

/// Issue numbers a text links with closing keywords: `fixes #12`, `Closes #3`, `resolves owner/repo#4`
/// (same-repository references only).
pub fn linked_issues(text: &str) -> Vec<u64> {
    const KEYWORDS: [&str; 9] = [
        "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
    ];
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out = Vec::new();
    for w in words.windows(2) {
        let kw = w[0].trim_end_matches(':').to_ascii_lowercase();
        if !KEYWORDS.contains(&kw.as_str()) {
            continue;
        }
        let target = w[1].trim_end_matches([',', '.', ';', ')']);
        if let Some(n) = target.strip_prefix('#').and_then(|n| n.parse().ok())
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    out
}

/// What a webhook delivery says happened, normalised across hosts (INC-001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// A ref moved, was created or was deleted.
    Push {
        /// Repository.
        repo: RepoName,
        /// Full ref name.
        ref_name: String,
        /// Previous commit (all zeros when created).
        before: String,
        /// New commit (all zeros when deleted).
        after: String,
        /// Commits pushed, oldest first (metadata only for intermediate ones, INC-004).
        commits: Vec<String>,
        /// The push forced the ref.
        forced: bool,
    },
    /// A pull request opened, updated, closed or changed.
    PullRequest {
        /// Repository.
        repo: RepoName,
        /// Number.
        number: u64,
        /// `opened`, `synchronize`, `reopened`, `closed`, `edited`, …
        action: String,
        /// Head commit.
        head: String,
        /// Target branch.
        base_ref: String,
        /// Merged (with `closed`).
        merged: bool,
    },
    /// An issue changed.
    Issue {
        /// Repository.
        repo: RepoName,
        /// Number.
        number: u64,
        /// Action.
        action: String,
    },
    /// A comment or review on an issue or pull request.
    Discussion {
        /// Repository.
        repo: RepoName,
        /// Issue or pull-request number.
        number: u64,
        /// On a pull request.
        on_pull_request: bool,
    },
    /// Repository created, renamed, deleted, made private or public; installation changes.
    Repository {
        /// Repository.
        repo: RepoName,
        /// Action.
        action: String,
    },
    /// Membership, team or collaborator changes: permissions to re-mirror (BP-24).
    Access {
        /// Organisation or group.
        owner: String,
        /// The repository, when the change concerns one; otherwise every repository of `owner`.
        repo: Option<RepoName>,
        /// Action.
        action: String,
    },
}

impl Event {
    /// The repository the event concerns, if one.
    pub fn repo(&self) -> Option<&RepoName> {
        match self {
            Event::Push { repo, .. }
            | Event::PullRequest { repo, .. }
            | Event::Issue { repo, .. }
            | Event::Discussion { repo, .. }
            | Event::Repository { repo, .. } => Some(repo),
            Event::Access { repo, .. } => repo.as_ref(),
        }
    }
}

/// Who may read a repository on its host (BP-24, SEC-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadVisibility {
    /// Anyone.
    Public,
    /// Every signed-in user of the host (GitLab `internal`).
    AnyUser,
    /// Only the listed readers.
    Listed,
}

/// A repository's read permissions as the host reports them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostAccess {
    /// Visibility.
    pub visibility: ReadVisibility,
    /// Logins with read access (collaborators through teams and base permissions included; for
    /// GitHub `internal` repositories, the organisation's members too). Empty when public.
    pub readers: Vec<String>,
    /// The repository is a fork (its own permissions apply, not its parent's: SEC-028).
    pub fork: bool,
}

/// The all-zero SHA hosts use for a missing side of a push.
pub fn is_zero_sha(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b == b'0')
}

/// One verified webhook delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    /// The host's delivery ID: the deduplication key.
    pub id: String,
    /// Host name.
    pub host: String,
    /// The host's event name (`push`, `Merge Request Hook`).
    pub event: String,
    /// What happened, normalised; empty for events CERAG ignores.
    pub events: Vec<Event>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_capped_at_a_character_boundary() {
        let t = Text::capped("héllo", 2);
        assert_eq!((t.body.as_str(), t.truncated_from), ("h", Some(6)));
        assert!(!Text::capped("ok", 2).is_truncated());
    }

    #[test]
    fn association_decides_trust() {
        for a in ["OWNER", "MEMBER", "COLLABORATOR"] {
            assert_eq!(Association::from_github(a).trust(), TrustClass::UnreviewedRepo);
        }
        for a in ["CONTRIBUTOR", "FIRST_TIME_CONTRIBUTOR", "NONE", "unknown"] {
            assert_eq!(Association::from_github(a).trust(), TrustClass::External);
        }
        assert_eq!(Association::from_gitlab_access(Some(40)), Association::Member);
        assert_eq!(
            Association::from_gitlab_access(None).trust(),
            TrustClass::External
        );
    }

    #[test]
    fn closing_keywords_link_issues() {
        assert_eq!(
            linked_issues("Fixes #12, closes #3 and see #9. Resolves: #12"),
            vec![12, 3]
        );
        assert!(linked_issues("mentions #4 only").is_empty());
    }

    #[test]
    fn repo_names_round_trip() {
        let r = RepoName::parse("gitlab.example.com/acme/platform/api").unwrap();
        assert_eq!((r.owner.as_str(), r.name.as_str()), ("acme/platform", "api"));
        assert_eq!(r.catalog_name(), "gitlab.example.com/acme/platform/api");
        assert!(RepoName::parse("github.com/x").is_none());
    }
}
