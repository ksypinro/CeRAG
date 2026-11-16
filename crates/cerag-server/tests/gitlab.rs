//! The GitLab connector against canned REST answers shaped like GitLab's (BP-23): branches, merge
//! requests with diffs, approvals and notes, issues, and membership-derived trust.

mod fakehost;

use cerag_connectors::gitlab::{GitLab, GitLabConfig};
use cerag_connectors::{Association, Connector, RepoName, ReviewState, State};
use fakehost::FakeHost;
use serde_json::json;

#[test]
fn merge_requests_issues_and_trust_come_from_gitlab() {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let p = "/api/v4/projects/acme%2Fplatform%2Fapi";
    {
        let mut m = host.model.lock().unwrap();
        let c = &mut m.canned;
        c.insert(p.into(), json!({"default_branch": "trunk"}));
        c.insert(
            format!("{p}/repository/branches"),
            json!([
                {"name": "trunk", "commit": {"id": "a1"}},
                {"name": "feature", "commit": {"id": "b2"}},
                {"name": "old", "commit": {"id": "c3"}}
            ]),
        );
        c.insert(format!("{p}/merge_requests"), json!([{"iid": 5}, {"iid": 4}]));
        c.insert(
            format!("{p}/merge_requests/5"),
            json!({
                "iid": 5, "title": "Speed up checkout", "description": "Closes #12", "state": "merged",
                "author": {"id": 1, "username": "dev"}, "source_branch": "feature", "target_branch": "trunk",
                "sha": "b2", "diff_refs": {"base_sha": "a1"}, "merge_commit_sha": "m9",
                "labels": ["perf"], "updated_at": "2026-11-16T10:00:00Z"
            }),
        );
        c.insert(
            format!("{p}/merge_requests/5/approvals"),
            json!({"approved_by": [{"user": {"id": 2, "username": "lead"}}], "updated_at": "2026-11-16T11:00:00Z"}),
        );
        c.insert(
            format!("{p}/merge_requests/5/diffs"),
            json!([{"new_path": "src/checkout.rb"}, {"new_path": "spec/checkout_spec.rb"}]),
        );
        c.insert(
            format!("{p}/merge_requests/5/notes"),
            json!([
                {"id": 10, "system": true, "body": "added 1 commit", "author": {"id": 1, "username": "dev"}, "created_at": "2026-11-16T10:01:00Z"},
                {"id": 11, "system": false, "body": "Why a cache here?", "author": {"id": 3, "username": "visitor"},
                 "created_at": "2026-11-16T10:02:00Z", "position": {"new_path": "src/checkout.rb", "new_line": 14, "head_sha": "b2"}}
            ]),
        );
        c.insert(format!("{p}/members/all/1"), json!({"access_level": 30}));
        c.insert(format!("{p}/members/all/2"), json!({"access_level": 50}));
        c.insert(format!("{p}/issues"), json!([{"iid": 12}]));
        c.insert(
            format!("{p}/issues/12"),
            json!({"iid": 12, "title": "Checkout slow", "description": "Takes 10 s", "state": "closed",
                   "author": {"id": 3, "username": "visitor"}, "labels": [], "updated_at": "2026-11-15T09:00:00Z"}),
        );
        c.insert(format!("{p}/issues/12/notes"), json!([]));
    }
    let gl = GitLab::new(GitLabConfig {
        host: "gitlab.example.com".into(),
        api: format!("{}/api/v4", host.api),
        token: Some("glpat-test".into()),
        webhook_secret: None,
        ca_file: None,
        git_base: "https://gitlab.example.com".into(),
    })
    .unwrap();
    let repo = RepoName::new("gitlab.example.com", "acme/platform", "api");
    assert_eq!(gl.default_branch(&repo).unwrap(), "trunk");
    let refs = gl.refs(&repo).unwrap();
    assert_eq!(refs.len(), 3, "paged two at a time");
    assert!(
        refs.iter()
            .any(|r| r.name == "refs/heads/trunk" && r.commit == "a1")
    );
    assert_eq!(gl.pull_requests(&repo, None).unwrap(), vec![5, 4]);
    let mr = gl.pull_request(&repo, 5).unwrap();
    assert_eq!(mr.state, State::Merged);
    assert_eq!((mr.base_commit.as_str(), mr.head_commit.as_str()), ("a1", "b2"));
    assert_eq!(mr.linked_issues, vec![12]);
    assert_eq!(mr.changed_files, vec!["src/checkout.rb", "spec/checkout_spec.rb"]);
    assert_eq!(
        mr.author.association,
        Association::Member,
        "developer access is internal"
    );
    assert_eq!(mr.reviews.len(), 1);
    assert_eq!(
        (mr.reviews[0].state, mr.reviews[0].author.association),
        (ReviewState::Approved, Association::Owner)
    );
    assert_eq!(mr.comments.len(), 1, "system notes are left out");
    let note = &mr.comments[0];
    assert_eq!(
        note.author.association,
        Association::None,
        "not a member: external"
    );
    assert_eq!(
        (note.path.as_deref(), note.line),
        (Some("src/checkout.rb"), Some(14))
    );
    let issue = gl.issue(&repo, 12).unwrap();
    assert_eq!(issue.state, State::Closed);
    assert_eq!(
        issue.author.association.trust(),
        cerag_core::trust::TrustClass::External
    );
    // Membership is looked up once per user.
    let member_lookups = host
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.contains("/members/all/"))
        .count();
    assert_eq!(member_lookups, 3);
    let auth = gl.fetch_auth(&repo).unwrap();
    assert_eq!(auth.url, "https://gitlab.example.com/acme/platform/api.git");
    assert!(auth.header.unwrap().starts_with("Authorization: Basic "));
}
