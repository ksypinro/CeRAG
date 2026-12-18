//! Permission mirroring and governance in the pipeline (BP-24) against the fake GitHub: permission
//! events and reconciliation keep the mirror equal to the host (SEC-021, SEC-024, SEC-028), deletion
//! events remove every derived item (SEC-064, INC-034), sensitive repositories are checked live and
//! fail closed, and artefact authors can be stored as pseudonyms (ING-047).

mod fakehost;

use cerag_authz::access::Resolver;
use cerag_authz::audit::{self, MemoryAudit};
use cerag_authz::identity::{Identity, Kind};
use cerag_authz::{AuthzStore, MemoryStore, Visibility};
use cerag_catalog::Catalog;
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_connectors::{Connector, RepoName};
use cerag_server::bus::MemoryBus;
use cerag_server::gateway::Gateway;
use cerag_server::pipeline::{MemoryNotifier, Pipeline, PipelineOptions};
use fakehost::{Acl, FakeHost, issue, org_event_payload, push_payload, repo_event_payload, signed, write};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SECRET: &str = "webhook-secret";
const ZERO: &str = "0000000000000000000000000000000000000000";
const USERS: [&str; 5] = ["octo", "dev", "member", "lead", "stranger"];
const REPOS: [&str; 4] = ["acme/app", "acme/site", "acme/tools", "acme/app-fork"];

fn connector(host: &FakeHost) -> GitHub {
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("test-token".into()));
    cfg.api = host.api.clone();
    cfg.webhook_secret = Some(SECRET.into());
    cfg.git_base = format!("file://{}", host.git_root.display());
    GitHub::new(cfg).unwrap()
}

struct Env {
    dir: tempfile::TempDir,
    host: FakeHost,
    catalog: Arc<Catalog>,
    store: Arc<MemoryStore>,
    audit: Arc<MemoryAudit>,
    pipeline: Pipeline<cerag_cas::MemoryStore>,
    gateway: Arc<Gateway>,
    gh: Arc<dyn Connector>,
}

/// Four repositories: private with a direct collaborator and a team, public, internal, and a private
/// fork of the first whose only collaborator is someone else (SEC-028).
fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    for full in REPOS {
        let (o, n) = full.split_once('/').unwrap();
        host.repo(dir.path(), o, n, &[("README.md", &format!("{full}\n"))]);
    }
    host.set_team("acme/core", &["dev"]);
    host.set_members("acme", &["octo", "dev", "member", "lead"]);
    host.set_access(
        "acme",
        "app",
        Acl {
            visibility: "private".into(),
            collaborators: vec!["Octo".into()],
            teams: vec!["acme/core".into()],
            fork: false,
        },
    );
    host.set_access(
        "acme",
        "site",
        Acl {
            visibility: "public".into(),
            ..Default::default()
        },
    );
    host.set_access(
        "acme",
        "tools",
        Acl {
            visibility: "internal".into(),
            collaborators: vec!["lead".into()],
            ..Default::default()
        },
    );
    host.set_access(
        "acme",
        "app-fork",
        Acl {
            visibility: "private".into(),
            collaborators: vec!["lead".into()],
            fork: true,
            ..Default::default()
        },
    );
    let gh: Arc<dyn Connector> = Arc::new(connector(&host));
    let bus = Arc::new(MemoryBus::new());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let store = Arc::new(MemoryStore::default());
    let audit = Arc::new(MemoryAudit::new("acme"));
    let mut opts = PipelineOptions::new(dir.path().join("mirrors"));
    opts.coalesce = Duration::ZERO;
    let pipeline = Pipeline::new(
        bus.clone(),
        vec![gh.clone()],
        catalog.clone(),
        Arc::new(cerag_cas::MemoryStore::default()),
        Arc::new(MemoryNotifier::default()),
        opts,
    )
    .unwrap()
    .with_permissions(store.clone())
    .with_audit(audit.clone());
    let gateway = Gateway::new(vec![gh.clone()], bus);
    Env {
        dir,
        host,
        catalog,
        store,
        audit,
        pipeline,
        gateway,
        gh,
    }
}

fn name(full: &str) -> RepoName {
    let (o, n) = full.split_once('/').unwrap();
    RepoName::new("github.com", o, n)
}

fn user(login: &str) -> Identity {
    Identity {
        issuer: "https://idp.test".into(),
        subject: login.into(),
        client_id: None,
        kind: Kind::User,
        logins: [("github.com".to_string(), login.to_string())].into(),
        service_repos: vec![],
        scopes: vec![],
    }
}

impl Env {
    fn deliver(&self, event: &str, id: &str, payload: &serde_json::Value) {
        let body = serde_json::to_vec(payload).unwrap();
        let (status, json) = self
            .gateway
            .receive("github.com", &signed(SECRET, event, id, &body), &body);
        assert_eq!(status.as_u16(), 202, "{json}");
    }

    fn drain(&self) {
        self.pipeline.drain(Duration::from_millis(200)).unwrap();
    }

    fn reconcile_all(&self) {
        for r in REPOS {
            self.pipeline.reconcile(&name(r)).unwrap();
        }
        self.drain();
    }

    /// Every user's readable set against the host's own answers.
    fn assert_parity(&self, resolver: &Resolver) {
        for login in USERS {
            let scope = resolver.decide(&user(login)).scope;
            for full in REPOS {
                let cat = format!("github.com/{full}");
                assert_eq!(
                    scope.allows(&cat),
                    self.host.can_read(Some(login), full),
                    "{login} on {full}"
                );
            }
        }
    }
}

#[test]
fn the_mirror_matches_the_host_for_every_user_and_visibility() {
    let e = env();
    let resolver = Resolver::new(e.store.clone(), Duration::from_secs(3600));
    // Nothing is mirrored yet: nothing is readable, not even the public repository (fail closed).
    assert!(resolver.decide(&user("octo")).scope.is_empty());
    e.reconcile_all();
    e.assert_parity(&resolver);
    let tools = e.store.access("github.com/acme/tools").unwrap().unwrap();
    assert_eq!(
        tools.visibility,
        Visibility::Private,
        "internal is expanded to the organisation's members"
    );
    assert!(tools.readers.contains("member") && tools.readers.contains("lead"));
    // The fork's permissions are its own: the parent's collaborators do not read it.
    assert!(
        !resolver
            .decide(&user("octo"))
            .scope
            .allows("github.com/acme/app-fork")
    );
    assert!(
        resolver
            .decide(&user("lead"))
            .scope
            .allows("github.com/acme/app-fork")
    );
    // Logins compare case-insensitively.
    assert!(resolver.decide(&user("OCTO")).scope.allows("github.com/acme/app"));
}

#[test]
fn permission_events_revoke_within_one_pass_of_the_queue() {
    let e = env();
    let resolver = Resolver::new(e.store.clone(), Duration::from_secs(3600));
    e.reconcile_all();
    assert!(resolver.decide(&user("octo")).scope.allows("github.com/acme/app"));

    // A collaborator is removed: a `member` event names the repository.
    e.host.edit_access("acme/app", |a| a.collaborators.clear());
    let t = Instant::now();
    e.deliver("member", "m-1", &repo_event_payload("acme", "app", "removed"));
    e.drain();
    let took = t.elapsed();
    assert!(!resolver.decide(&user("octo")).scope.allows("github.com/acme/app"));
    eprintln!("revocation through a member event: {took:?}");
    assert!(took < Duration::from_secs(300), "{took:?}");
    e.assert_parity(&resolver);

    // A team member leaves: a `membership` event names only the organisation, so every mirrored
    // repository of it is re-read.
    e.host.set_team("acme/core", &[]);
    e.deliver("membership", "m-2", &org_event_payload("acme", "removed"));
    e.drain();
    assert!(!resolver.decide(&user("dev")).scope.allows("github.com/acme/app"));
    e.assert_parity(&resolver);

    // Visibility changes are permission events: the public repository goes private.
    e.host.edit_access("acme/site", |a| {
        a.visibility = "private".into();
        a.collaborators = vec!["lead".into()];
    });
    e.deliver(
        "repository",
        "m-3",
        &repo_event_payload("acme", "site", "privatized"),
    );
    e.drain();
    assert!(
        !resolver
            .decide(&user("member"))
            .scope
            .allows("github.com/acme/site")
    );
    e.assert_parity(&resolver);

    // Leaving the organisation removes internal access.
    e.host.set_members("acme", &["octo", "dev", "lead"]);
    e.deliver(
        "organization",
        "m-4",
        &org_event_payload("acme", "member_removed"),
    );
    e.drain();
    e.assert_parity(&resolver);

    // Every change is audited, with counts and no logins.
    let records = e.audit.all();
    audit::verify(&records, audit::GENESIS).unwrap();
    let syncs: Vec<_> = records.iter().filter(|r| r.event.action == "acl.sync").collect();
    assert!(
        syncs
            .iter()
            .any(|r| r.event.target.as_deref() == Some("github.com/acme/app")
                && r.event.detail["revoked"] == 1)
    );
    assert!(
        !serde_json::to_string(&records).unwrap().contains("octo"),
        "audit details hold counts, not logins"
    );
}

#[test]
fn reconciliation_catches_a_lost_permission_event() {
    let e = env();
    let resolver = Resolver::new(e.store.clone(), Duration::from_secs(3600));
    e.reconcile_all();
    e.host.edit_access("acme/tools", |a| a.collaborators.clear());
    e.host.set_members("acme", &["octo"]);
    // No webhook arrives. The next reconciliation re-reads permissions.
    assert!(
        resolver
            .decide(&user("lead"))
            .scope
            .allows("github.com/acme/tools")
    );
    e.reconcile_all();
    assert!(
        !resolver
            .decide(&user("lead"))
            .scope
            .allows("github.com/acme/tools")
    );
    e.assert_parity(&resolver);
}

#[test]
fn deleting_a_repository_deletes_everything_derived_from_it() {
    let e = env();
    e.reconcile_all();
    // Index a push and an issue for `acme/app`.
    let work = e.dir.path().join("work-acme-app");
    let before = fakehost::git(&work, &["rev-parse", "HEAD"]);
    write(&work, "src/lib.py", "def f():\n    return 1\n");
    fakehost::git(&work, &["add", "-A"]);
    fakehost::git(&work, &["commit", "-q", "-m", "two"]);
    fakehost::git(&work, &["push", "-q", "origin", "main"]);
    let after = fakehost::git(&work, &["rev-parse", "HEAD"]);
    e.deliver(
        "push",
        "p-1",
        &push_payload("acme", "app", "main", &before, &after),
    );
    e.host
        .set_issue(4, issue(4, "Crash", "details", "MEMBER", "2026-01-01T00:00:00Z"));
    e.pipeline.sync_access(&name("acme/app")).unwrap();
    e.deliver("issues", "i-1", &serde_json::json!({"action": "opened", "issue": {"number": 4}, "repository": {"full_name": "acme/app"}}));
    e.drain();
    let app = "github.com/acme/app";
    assert!(e.catalog.resolve(app, "HEAD").unwrap().is_some());
    assert!(
        e.catalog
            .artefact(app, cerag_catalog::artefact::ArtefactKind::Issue, 4)
            .unwrap()
            .is_some()
    );
    let mirror = e.pipeline.mirror_path(&name("acme/app"));
    assert!(mirror.exists());
    let _ = ZERO;

    // The host deletes it.
    e.host.model.lock().unwrap().deleted.insert("acme/app".into());
    e.deliver("repository", "d-1", &repo_event_payload("acme", "app", "deleted"));
    e.drain();
    assert!(e.catalog.resolve(app, "HEAD").unwrap().is_none());
    assert!(e.catalog.generations(app).unwrap().is_empty());
    assert!(
        e.catalog
            .artefact(app, cerag_catalog::artefact::ArtefactKind::Issue, 4)
            .unwrap()
            .is_none()
    );
    assert!(e.store.access(app).unwrap().is_none(), "unreadable by everyone");
    assert!(!mirror.exists(), "the mirror is removed (INC-034)");
    // The other repositories are untouched.
    assert!(e.store.access("github.com/acme/site").unwrap().is_some());
    // The deletion report is audited.
    let rec = e
        .audit
        .all()
        .into_iter()
        .find(|r| r.event.action == "repo.delete")
        .unwrap();
    assert_eq!(rec.event.target.as_deref(), Some(app));
    assert!(
        rec.event.detail["removed"]["generations"].as_u64().unwrap() >= 1,
        "{}",
        rec.event.detail
    );
    assert_eq!(rec.event.detail["removed"]["artefacts"], 1);
    assert!(rec.event.detail["removed"]["mirror_bytes"].as_u64().unwrap() > 0);

    // Losing the installation's access to a repository is the same (installation_repositories removed);
    // the host stops answering for it with the installation's token.
    let site = "github.com/acme/site";
    e.host.model.lock().unwrap().deleted.insert("acme/site".into());
    e.deliver(
        "installation_repositories",
        "d-2",
        &serde_json::json!({"action": "removed", "installation": {"account": {"login": "acme"}},
            "repositories_removed": [{"full_name": "acme/site"}]}),
    );
    e.drain();
    assert!(e.store.access(site).unwrap().is_none());
}

#[test]
fn sensitive_repositories_are_checked_with_the_host_and_fail_closed() {
    let e = env();
    e.reconcile_all();
    let live = Arc::new(cerag_server::resource::HostCheck::new(vec![e.gh.clone()]));
    let resolver = Resolver::new(e.store.clone(), Duration::from_secs(3600)).with_live_check(
        ["github.com/acme/app".to_string()],
        live,
        Duration::from_millis(100),
    );
    assert!(resolver.decide(&user("octo")).scope.allows("github.com/acme/app"));
    // Revoked on the host, no event, no reconciliation: the live check still sees it.
    e.host.edit_access("acme/app", |a| a.collaborators.clear());
    std::thread::sleep(Duration::from_millis(120));
    assert!(!resolver.decide(&user("octo")).scope.allows("github.com/acme/app"));
    assert!(
        resolver.decide(&user("dev")).scope.allows("github.com/acme/app"),
        "still a team member"
    );
    // An unreachable host: the answer is no once the cached one expires.
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("t".into()));
    cfg.api = "http://127.0.0.1:9".into();
    let down: Arc<dyn Connector> = Arc::new(GitHub::new(cfg).unwrap());
    let r2 = Resolver::new(e.store.clone(), Duration::from_secs(3600)).with_live_check(
        ["github.com/acme/app".to_string()],
        Arc::new(cerag_server::resource::HostCheck::new(vec![down])),
        Duration::from_millis(100),
    );
    assert!(
        !r2.decide(&user("dev")).scope.allows("github.com/acme/app"),
        "fail closed"
    );
    assert!(
        r2.decide(&user("dev")).scope.allows("github.com/acme/site"),
        "other repositories unaffected"
    );
}

#[test]
fn artefact_authors_can_be_stored_as_pseudonyms() {
    let e = env();
    let p = Arc::new(cerag_authz::Pseudonymiser::new(b"tenant-pseudonym-key-0123").unwrap());
    let pipeline = Pipeline::new(
        Arc::new(MemoryBus::new()),
        vec![e.gh.clone()],
        e.catalog.clone(),
        Arc::new(cerag_cas::MemoryStore::default()),
        Arc::new(MemoryNotifier::default()),
        PipelineOptions::new(e.dir.path().join("m2")),
    )
    .unwrap()
    .with_pseudonyms(p.clone());
    let mut i = issue(9, "Slow page", "body", "MEMBER", "2026-01-01T00:00:00Z");
    i["user"] = serde_json::json!({"login": "octo"});
    e.host.set_issue(9, i);
    pipeline
        .enqueue(
            cerag_server::pipeline::Priority::Backfill,
            &cerag_server::pipeline::Work::Artefact {
                repo: name("acme/app"),
                kind: cerag_catalog::artefact::ArtefactKind::Issue,
                number: 9,
            },
        )
        .unwrap();
    pipeline.drain(Duration::from_millis(200)).unwrap();
    let a = e
        .catalog
        .artefact(
            "github.com/acme/app",
            cerag_catalog::artefact::ArtefactKind::Issue,
            9,
        )
        .unwrap()
        .unwrap();
    assert_eq!(a.author, p.name("octo"));
    assert!(a.entries.iter().all(|x| x.author.starts_with("user-")));
    assert!(!serde_json::to_string(&a).unwrap().contains("\"octo\""));
}

#[test]
fn path_rules_build_audience_indexes_that_follow_head_and_go_with_the_rules() {
    let e = env();
    e.reconcile_all();
    let app = "github.com/acme/app";
    let audiences = |e: &Env| -> Vec<String> {
        e.catalog
            .refs(app)
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .filter(|n| n.starts_with("audience/"))
            .collect()
    };
    let rules = cerag_authz::PathRules {
        repo: app.into(),
        rules: vec![cerag_authz::PathRule {
            path: "secret/".into(),
            readers: ["octo".to_string()].into(),
        }],
        source: "rules.json".into(),
        synced_at: 1,
    };
    // Reconciliation indexed HEAD: the audience index is built at once.
    let first = e
        .pipeline
        .sync_path_rules(&name("acme/app"), Some(&rules))
        .unwrap();
    assert_eq!(first.built.len(), 1, "{first:?}");
    let push = |n: &str, path: &str| {
        let work = e.dir.path().join("work-acme-app");
        let before = fakehost::git(&work, &["rev-parse", "HEAD"]);
        write(&work, path, &format!("def f_{n}():\n    return {n}\n"));
        fakehost::git(&work, &["add", "-A"]);
        fakehost::git(&work, &["commit", "-q", "-m", n]);
        fakehost::git(&work, &["push", "-q", "origin", "main"]);
        let after = fakehost::git(&work, &["rev-parse", "HEAD"]);
        e.deliver(
            "push",
            &format!("p-{n}"),
            &push_payload("acme", "app", "main", &before, &after),
        );
        e.drain();
        after
    };
    let head = push("1", "secret/key.py");
    let refs = audiences(&e);
    // Everyone but octo (dev through the team; nobody listed) shares one audience; octo reads all.
    assert_eq!(refs.len(), 1, "{refs:?}");
    let state = e.catalog.resolve(app, &refs[0]).unwrap().unwrap();
    let g = e.catalog.generation(&state.generation).unwrap().unwrap();
    assert_eq!(g.commit, head, "built at the indexed HEAD");
    let whole = e
        .catalog
        .generation(&e.catalog.resolve(app, "HEAD").unwrap().unwrap().generation)
        .unwrap()
        .unwrap();
    assert_eq!(
        g.stats.files + 1,
        whole.stats.files,
        "the audience lacks secret/key.py"
    );
    // The next push moves the audience index with HEAD.
    let head = push("2", "src/b.py");
    let state = e.catalog.resolve(app, &refs[0]).unwrap().unwrap();
    assert_eq!(
        e.catalog.generation(&state.generation).unwrap().unwrap().commit,
        head
    );
    // Removing the rules removes the audience indexes, and the change is audited (metadata only).
    let r = e.pipeline.sync_path_rules(&name("acme/app"), None).unwrap();
    assert_eq!(r.removed, refs);
    assert!(audiences(&e).is_empty());
    let audit = cerag_authz::AuditLog::read(e.audit.as_ref(), 0, usize::MAX).unwrap();
    let rec: Vec<_> = audit
        .iter()
        .filter(|r| r.event.action == "acl.path_rules")
        .collect();
    assert_eq!(rec.len(), 2);
    assert!(
        !serde_json::to_string(&rec).unwrap().contains("secret/"),
        "no paths in the audit log"
    );
}
