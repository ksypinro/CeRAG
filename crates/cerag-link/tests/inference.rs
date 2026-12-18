//! BP-54 on a linked fixture: open call sites with bounded candidate sets (GRA-091), module
//! communities from existing edges (GRA-093), and bounded subgraph export (GRA-096).

mod common;

use cerag_cas::MemoryStore;
use cerag_link::callsites::{Origin, call_sites};
use cerag_link::communities::communities;
use cerag_link::export::{self, Options};
use cerag_link::{EdgeKind, LinkTable, NodeKind, Tier};

fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(p, c)| (p.to_string(), c.to_string())).collect()
}

fn node(t: &LinkTable, qualified: &str) -> u32 {
    let hits: Vec<u32> = (0..t.len() as u32)
        .filter(|&n| t.node_kind(n) != NodeKind::File && t.nodes.qualified[n as usize] == qualified)
        .collect();
    assert_eq!(hits.len(), 1, "{qualified}: {hits:?}");
    hits[0]
}

/// Two shapes with a `draw` each, called through an unknown receiver; and two clusters of files
/// (billing in two directories, auth in one) joined by one call.
const PY: &[(&str, &str)] = &[
    ("shapes/__init__.py", ""),
    (
        "shapes/circle.py",
        "class Circle:\n    def draw(self):\n        return 'o'\n",
    ),
    (
        "shapes/square.py",
        "class Square:\n    def draw(self):\n        return '#'\n",
    ),
    (
        "shapes/render.py",
        "def render(shape):\n    return shape.draw()\n",
    ),
    ("billing/__init__.py", ""),
    (
        "billing/invoice.py",
        "from billing.tax import rate\nfrom web.pricing import price\n\n\ndef total(x):\n    return price(x) * rate()\n\n\ndef again(x):\n    return total(x) + rate() + price(x)\n",
    ),
    (
        "billing/tax.py",
        "from web.pricing import price\n\n\ndef rate():\n    return 2\n\n\ndef taxed(x):\n    return price(x) * rate()\n",
    ),
    ("web/__init__.py", ""),
    (
        "web/pricing.py",
        "from billing.tax import rate\n\n\ndef price(x):\n    return x * rate()\n",
    ),
    (
        "web/views.py",
        "from auth.session import login\nfrom web.pricing import price\n\n\ndef page(x):\n    login()\n    return price(x)\n",
    ),
    ("auth/__init__.py", ""),
    (
        "auth/session.py",
        "from auth.tokens import token\n\n\ndef login():\n    return token()\n\n\ndef logout():\n    return token()\n",
    ),
    (
        "auth/tokens.py",
        "from auth.session import logout\n\n\ndef token():\n    return 1\n\n\ndef refresh():\n    return logout()\n",
    ),
];

#[test]
fn open_call_sites_offer_only_the_static_candidates() {
    let store = MemoryStore::new();
    let t = common::link_files(&store, &files(PY)).table;
    let sites = call_sites(&t, 12);
    let render = node(&t, "render");
    let site = sites
        .iter()
        .find(|s| s.caller == render)
        .expect("shape.draw() is an open site");
    assert_eq!(site.origin, Origin::CandidateSet);
    assert_eq!(site.name, "draw");
    let mut names: Vec<&str> = site
        .candidates
        .iter()
        .map(|&c| t.nodes.qualified[c as usize].as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Circle.draw", "Square.draw"]);
    assert!(
        site.start > 0 && site.end > site.start,
        "the name's byte range is kept"
    );
    // No offered site already has a resolved edge at its position.
    for s in &sites {
        assert!(
            !t.out_edges(s.caller).any(|e| e.line == s.line
                && e.start == s.start
                && e.tier >= Tier::Resolved
                && e.kind == EdgeKind::Calls),
            "{s:?}"
        );
    }
    // A bound of one candidate offers nothing.
    assert!(call_sites(&t, 1).is_empty());
}

#[test]
fn communities_follow_edges_not_directories() {
    let store = MemoryStore::new();
    let t = common::link_files(&store, &files(PY)).table;
    let c = communities(&t);
    let find = |path: &str| {
        c.communities
            .iter()
            .find(|x| x.files.iter().any(|f| f == path))
            .unwrap_or_else(|| panic!("{path} in no community: {c:#?}"))
    };
    // The pricing module lives under web/ but belongs with billing.
    let billing = find("billing/tax.py");
    assert!(
        billing.files.contains(&"web/pricing.py".to_string()),
        "{billing:#?}"
    );
    assert!(billing.files.contains(&"billing/invoice.py".to_string()));
    let auth = find("auth/session.py");
    assert!(auth.files.contains(&"auth/tokens.py".to_string()));
    assert_ne!(billing.id, auth.id);
    assert!(billing.directory_purity < 1.0);
    assert!(c.modularity > 0.0);
    assert_eq!(communities(&t), c, "deterministic");
}

#[test]
fn a_subgraph_export_is_bounded_and_keeps_tiers() {
    let store = MemoryStore::new();
    let t = common::link_files(&store, &files(PY)).table;
    let seed = node(&t, "total");
    let all = export::export(
        &t,
        &[seed],
        &Options {
            depth: 2,
            min_tier: Tier::Candidate,
            ..Options::default()
        },
        |n| Some(format!("text of {}", t.nodes.qualified[n as usize])),
    );
    assert_eq!(all.format, export::FORMAT);
    assert_eq!(all.seeds, [0]);
    assert_eq!(all.nodes[0].name, "total");
    assert!(all.nodes.iter().any(|n| n.name == "price"));
    assert!(all.nodes.iter().any(|n| n.name == "rate"));
    assert!(all.edges.iter().all(|e| e.tier != "inferred"));
    assert!(
        all.edges
            .iter()
            .all(|e| (e.src as usize) < all.nodes.len() && (e.dst as usize) < all.nodes.len())
    );
    assert!(all.nodes.iter().all(|n| n.hops <= 2));
    assert_eq!(all.nodes[0].text.as_deref(), Some("text of total"));
    // A node budget truncates and says so.
    let small = export::export(
        &t,
        &[seed],
        &Options {
            depth: 3,
            max_nodes: 2,
            min_tier: Tier::Candidate,
            ..Options::default()
        },
        |_| None,
    );
    assert_eq!(small.nodes.len(), 2);
    assert!(small.truncated);
    // The format round-trips.
    let json = serde_json::to_string(&all).unwrap();
    assert_eq!(serde_json::from_str::<export::Subgraph>(&json).unwrap(), all);
}

struct Script(Vec<&'static str>, Vec<String>);

impl cerag_link::taint::Chat for Script {
    fn complete(&mut self, _system: &str, prompt: &str) -> Result<String, String> {
        self.1.push(prompt.to_string());
        if self.0.is_empty() {
            return Err("no more replies".into());
        }
        Ok(self.0.remove(0).to_string())
    }
}

#[test]
fn a_model_chooses_only_among_listed_candidates_at_inferred_tier() {
    use cerag_link::callsites::{self, Choice};
    let store = MemoryStore::new();
    let fx = files(PY);
    let t = common::link_files(&store, &fx).table;
    let render = node(&t, "render");
    let sites: Vec<_> = call_sites(&t, 12)
        .into_iter()
        .filter(|s| s.caller == render)
        .collect();
    let site = sites[0].clone();
    let mut text = |p: &str| fx.iter().find(|(q, _)| q == p).map(|(_, s)| s.clone());
    let replies = vec![
        "```json\n{\"choice\": 2}\n```",
        "{\"choice\":0}",
        "{\"choice\":9}",
        "not json",
    ];
    let mut chat = Script(replies, Vec::new());
    let four = vec![site.clone(), site.clone(), site.clone(), site.clone()];
    let (choices, stats) = callsites::resolve(&t, &four, &mut text, &mut chat);
    assert_eq!(choices[0], Choice::Chose(site.candidates[1]));
    assert_eq!(choices[1], Choice::Abstained);
    assert_eq!(choices[2], Choice::Refused, "an unlisted number is refused");
    assert_eq!(choices[3], Choice::Refused);
    assert_eq!((stats.chosen, stats.abstained, stats.refused), (1, 1, 2));
    // The prompt shows the call line and every candidate, and nothing else is offered.
    let p = &chat.1[0];
    assert!(p.contains(">>") && p.contains("return shape.draw()"), "{p}");
    assert!(
        p.contains("1. Circle.draw") && p.contains("2. Square.draw"),
        "{p}"
    );
    let e = callsites::edge(&t, &site, site.candidates[1]);
    assert_eq!(e.tier, Tier::Inferred);
    assert_eq!(e.rule, cerag_link::model::Rule::ModelResolved);
    assert_eq!(e.rule.evidence_extractor(), Some("cerag-callsite-model/1"));
    // Applied as a layer, the edge sits beside the candidates and never replaces them.
    let with = t.clone().with_layer(&[e]);
    let calls: Vec<Tier> = with
        .out_edges(render)
        .filter(|x| x.kind == EdgeKind::Calls)
        .map(|x| x.tier)
        .collect();
    assert_eq!(calls.iter().filter(|&&x| x == Tier::Inferred).count(), 1);
    assert_eq!(calls.iter().filter(|&&x| x == Tier::Candidate).count(), 2);
    assert_eq!(callsites::language("a/b.rs"), "rust");
}

#[test]
fn taint_specs_are_checked_and_give_inferred_flows_for_review() {
    use cerag_link::taint::{self, Role, Spec};
    let store = MemoryStore::new();
    let t = common::link_files(&store, &files(PY)).table;
    let key = |q: &str| t.nodes.key[node(&t, q) as usize].clone();
    let spec = |role, q: &str| Spec {
        role,
        key: key(q),
        name: q.into(),
        proposed_by: "manual".into(),
        reason: String::new(),
    };
    // `page` reads `login` (a source) and reaches `rate` (a sink) through `price`.
    let specs = vec![spec(Role::Source, "login"), spec(Role::Sink, "rate")];
    let flows = taint::flows(&t, &specs);
    assert_eq!(flows.len(), 1, "{flows:?}");
    assert_eq!(flows[0].from, key("login"));
    assert_eq!(flows[0].to, key("rate"));
    assert_eq!(flows[0].kind, EdgeKind::Taints);
    assert_eq!(flows[0].tier, Tier::Inferred);
    assert_eq!(flows[0].path, "web/views.py");
    // A sanitiser on the way removes it.
    let mut guarded = specs.clone();
    guarded.push(spec(Role::Sanitiser, "price"));
    assert!(taint::flows(&t, &guarded).is_empty());
    // An invented symbol is dropped.
    let mut bad = specs.clone();
    bad.push(Spec {
        key: "sym:nowhere".into(),
        ..spec(Role::Sink, "rate")
    });
    let (ok, dropped) = taint::validate(&t, &bad);
    assert_eq!((ok.len(), dropped), (2, 1));
    // A model's proposals are accepted only for listed numbers and known roles.
    let mut chat = Script(
        vec![
            r#"{"specs":[{"id":1,"role":"source","reason":"reads a session"},{"id":2,"role":"oracle"},{"id":99,"role":"sink"}]}"#,
        ],
        Vec::new(),
    );
    let (got, stats) = taint::propose(
        &t,
        &[node(&t, "login"), node(&t, "rate")],
        |_| None,
        &mut chat,
        "m/1",
    );
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].role, Role::Source);
    assert_eq!(got[0].proposed_by, "m/1");
    assert_eq!((stats.accepted, stats.refused), (1, 2));
}

#[test]
fn sarif_code_flows_are_read_with_their_tool_and_security_tag() {
    let log = r#"{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"CodeQL","semanticVersion":"2.19.0",
      "rules":[{"id":"py/sql-injection","properties":{"tags":["security"]}},{"id":"py/flow"}]}},
      "properties":{"semmle.sourceLanguage":"python"},
      "results":[
        {"ruleId":"py/sql-injection","ruleIndex":0,"codeFlows":[{"threadFlows":[{"locations":[
          {"location":{"physicalLocation":{"artifactLocation":{"uri":"auth/session.py"},"region":{"startLine":5,"startColumn":12}}}},
          {"location":{"physicalLocation":{"artifactLocation":{"uri":"file:///repo/billing/tax.py"},"region":{"startLine":5}}}}]}]}]},
        {"ruleId":"py/flow","ruleIndex":1,"codeFlows":[{"threadFlows":[{"locations":[
          {"location":{"physicalLocation":{"artifactLocation":{"uri":"/outside/x.py"},"region":{"startLine":1}}}}]}]}]},
        {"ruleId":"py/unused","message":{"text":"no flow"}}]}]}"#;
    let r = cerag_link::sarif::read(log, "/repo").unwrap();
    assert_eq!(r.flows.len(), 1);
    assert_eq!(r.unreadable, 1, "a location outside the repository");
    assert_eq!(r.without_flow, 1);
    assert_eq!(r.languages, ["python"]);
    let f = &r.flows[0];
    assert!(f.security);
    assert_eq!((f.tool.as_str(), f.version.as_str()), ("CodeQL", "2.19.0"));
    assert_eq!(f.steps[0].path, "auth/session.py");
    assert_eq!(f.steps[1].path, "billing/tax.py");
    assert!(cerag_link::sarif::read("{}", "").is_err());
}
