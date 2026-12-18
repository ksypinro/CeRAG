//! BP-54 through the catalog and the graph tool: analyser flows imported from SARIF (GRA-025),
//! model-resolved calls applied only for a language whose precision passed (GRA-091), and inferred
//! taint flows from checked specifications (GRA-094).

mod fixture;

use cerag_catalog::inference::{self, ModelCall, Precision};
use cerag_catalog::{graph, ingest};
use cerag_git::Repo;
use cerag_link::callsites;
use cerag_link::taint::{Role, Spec};
use cerag_link::{EdgeKind, LinkTable, Tier};
use cerag_tools::envelope::{Data, Envelope};
use fixture::{Fixture, git, ok, opts, write};
use serde_json::json;

fn commit(fx: &Fixture, message: &str) -> cerag_catalog::GenerationRecord {
    git(&fx.src, &["add", "-A"]);
    git(&fx.src, &["commit", "-qm", message]);
    let repo = Repo::open(&fx.src).unwrap();
    ingest(
        &repo,
        &fx.engine.index.store,
        &fx.engine.index.catalog,
        &opts("t"),
    )
    .unwrap()
    .generation
}

fn nodes(e: &Envelope) -> Vec<(String, String, String)> {
    e.results
        .iter()
        .filter_map(|it| match &it.data {
            Data::GraphNode {
                id, relation, tier, ..
            } => Some((id.clone(), relation.clone(), tier.clone())),
            _ => None,
        })
        .collect()
}

fn files(fx: &Fixture) {
    write(&fx.src, "infer/__init__.py", "");
    write(
        &fx.src,
        "infer/shapes.py",
        "class Circle:\n    def draw(self):\n        return 'o'\n\n\nclass Square:\n    def draw(self):\n        return '#'\n\n\ndef render(shape):\n    return shape.draw()\n",
    );
    write(
        &fx.src,
        "infer/views.py",
        "from infer.store import save\nfrom infer.web import param\n\n\ndef page():\n    value = param()\n    return save(value)\n",
    );
    write(&fx.src, "infer/web.py", "def param():\n    return 'x'\n");
    write(
        &fx.src,
        "infer/store.py",
        "def save(value):\n    return run(value)\n\n\ndef run(sql):\n    return sql\n",
    );
}

const SARIF: &str = r#"{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"CodeQL","semanticVersion":"2.19.0",
  "rules":[{"id":"py/sql-injection","properties":{"tags":["security"],"security-severity":"8.8"}}]}},
  "properties":{"semmle.sourceLanguage":"python"},
  "results":[{"ruleId":"py/sql-injection","ruleIndex":0,"codeFlows":[{"threadFlows":[{"locations":[
    {"location":{"physicalLocation":{"artifactLocation":{"uri":"infer/views.py"},"region":{"startLine":6,"startColumn":13}}}},
    {"location":{"physicalLocation":{"artifactLocation":{"uri":"infer/store.py"},"region":{"startLine":2,"startColumn":16}}}},
    {"location":{"physicalLocation":{"artifactLocation":{"uri":"infer/store.py"},"region":{"startLine":6,"startColumn":12}}}}]}]}]},
   {"ruleId":"py/sql-injection","codeFlows":[{"threadFlows":[{"locations":[
    {"location":{"physicalLocation":{"artifactLocation":{"uri":"infer/missing.py"},"region":{"startLine":1}}}}]}]}]}]}]}"#;

fn edges(t: &LinkTable, from: &str, kind: EdgeKind) -> Vec<(String, Tier)> {
    let n = t.find(from).unwrap_or_else(|| panic!("{from}"));
    t.out_edges(n)
        .filter(|e| e.kind == kind)
        .map(|e| (t.nodes.qualified[e.dst as usize].clone(), e.tier))
        .collect()
}

fn key(t: &LinkTable, path: &str, name: &str) -> String {
    let n = t
        .find_name(name)
        .into_iter()
        .find(|&n| t.node_path(n) == path)
        .unwrap_or_else(|| panic!("{path}#{name}"));
    t.nodes.key[n as usize].clone()
}

#[test]
fn inference_layer_imports_flows_gates_model_calls_and_derives_taint() {
    let fx = fixture::indexed();
    files(&fx);
    let base = commit(&fx, "inference");
    let repo = Repo::open(&fx.src).unwrap();
    let index = &fx.engine.index;
    let static_graph = graph::load(&index.store, &base).unwrap().unwrap();
    let page = key(&static_graph, "infer/views.py", "page");
    let save = key(&static_graph, "infer/store.py", "save");

    // SARIF: CodeQL on Python is an approximation of dispatch, so its flows are inferred.
    let (g1, imports) = inference::import_sarif(index, &repo, &base, "HEAD", &[SARIF.to_string()]).unwrap();
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].tier, Tier::Inferred);
    assert_eq!((imports[0].flows, imports[0].unanchored), (2, 1));
    let t = graph::load(&index.store, &g1).unwrap().unwrap();
    assert_eq!(
        edges(&t, &page, EdgeKind::FlowsTo),
        [("save".to_string(), Tier::Inferred)]
    );
    assert_eq!(
        edges(&t, &save, EdgeKind::FlowsTo),
        [("run".to_string(), Tier::Inferred)]
    );
    assert_eq!(
        edges(&t, &page, EdgeKind::Taints),
        [("run".to_string(), Tier::Inferred)]
    );
    let flow = t
        .out_edges(t.find(&page).unwrap())
        .find(|e| e.kind == EdgeKind::FlowsTo)
        .unwrap();
    assert_eq!(flow.rule.evidence_extractor(), Some("cerag-sarif-flows/1"));
    // The static edges are untouched.
    assert_eq!(
        edges(&t, &page, EdgeKind::Calls),
        edges(&static_graph, &page, EdgeKind::Calls)
    );
    let df = ok(
        &fx.engine,
        "graph",
        json!({"symbol": "infer/views.py#page", "relation": "data_flow"}),
    );
    assert_eq!(
        nodes(&df),
        [("infer/store.py#save".into(), "FLOWS_TO".into(), "inferred".into())]
    );
    // A second import of the same analyser replaces its flows.
    let (g2, _) = inference::import_sarif(index, &repo, &g1, "HEAD", &[SARIF.to_string()]).unwrap();
    let layer = inference::load(&index.store, &g2).unwrap().unwrap();
    assert_eq!(layer.flows.len(), 3);
    assert_eq!(layer.imports.len(), 1);

    // A model-resolved call: stored, but applied only once its language's precision passed.
    let sites = callsites::call_sites(&static_graph, callsites::MAX_CANDIDATES);
    let render = static_graph
        .find(&key(&static_graph, "infer/shapes.py", "render"))
        .unwrap();
    let site = sites
        .iter()
        .find(|s| s.caller == render)
        .expect("open site")
        .clone();
    let square = *site
        .candidates
        .iter()
        .find(|&&c| static_graph.nodes.qualified[c as usize] == "Square.draw")
        .unwrap();
    let call = ModelCall {
        edge: callsites::edge(&static_graph, &site, square),
        model: "test/model".into(),
        language: "python".into(),
    };
    let measured = |judged: u64, correct: u64| {
        Precision {
            language: "python".into(),
            model: "test/model".into(),
            ground_truth: "scip-python 0.6.8".into(),
            commit: base.commit.clone(),
            sites: judged,
            chosen: judged,
            abstained: 0,
            judged,
            correct,
            wrong_target: judged - correct,
            related: 0,
            outside: 0,
            unjudged: 0,
            precision: None,
            candidate_set_contains_truth: None,
            threshold: inference::THRESHOLD,
            min_judged: inference::MIN_JUDGED,
            enabled: false,
        }
        .decide()
    };
    let low = measured(100, 70);
    assert!(!low.enabled);
    let few = measured(10, 10);
    assert!(!few.enabled, "too few judged sites");
    let g3 = inference::record_calls(index, &g2, "HEAD", vec![call.clone()], vec![low]).unwrap();
    let t = graph::load(&index.store, &g3).unwrap().unwrap();
    let render_key = key(&t, "infer/shapes.py", "render");
    assert!(
        !edges(&t, &render_key, EdgeKind::Calls)
            .iter()
            .any(|e| e.1 == Tier::Inferred)
    );
    let good = measured(120, 114);
    assert!(good.enabled);
    let g4 = inference::record_calls(index, &g3, "HEAD", vec![call], vec![good]).unwrap();
    let t = graph::load(&index.store, &g4).unwrap().unwrap();
    let mut calls = edges(&t, &render_key, EdgeKind::Calls);
    calls.sort();
    assert_eq!(
        calls,
        [
            ("Circle.draw".to_string(), Tier::Candidate),
            ("Square.draw".to_string(), Tier::Inferred),
            ("Square.draw".to_string(), Tier::Candidate),
        ],
        "the model's choice sits beside the candidates"
    );
    let layer = inference::load(&index.store, &g4).unwrap().unwrap();
    assert_eq!(layer.precision.len(), 1, "a new measurement replaces the old");
    assert_eq!(layer.calls[0].model, "test/model");
    // Inferred edges appear in the tool only when asked for.
    let plain = ok(
        &fx.engine,
        "graph",
        json!({"symbol": "infer/shapes.py#render", "relation": "callees"}),
    );
    assert!(nodes(&plain).is_empty(), "{:?}", nodes(&plain));
    let with = ok(
        &fx.engine,
        "graph",
        json!({"symbol": "infer/shapes.py#render", "relation": "callees", "min_tier": "inferred"}),
    );
    assert!(nodes(&with).iter().any(|n| n.0 == "infer/shapes.py#Square.draw"));
    let why = cerag_tools::explain::edge(
        &fx.engine,
        "infer/shapes.py#render",
        "infer/shapes.py#Square.draw",
    )
    .unwrap();
    let model = why["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["rule"] == "model_resolved")
        .expect("the model's edge is explained");
    assert_eq!(model["tier"], "inferred");
    assert_eq!(model["extractor"], "cerag-callsite-model/1");
    assert_eq!(model["evidence_kind"], "model");
    assert!(why["note"].as_str().unwrap().contains("measured precision"));

    // Taint specifications: checked against the graph, and their flows are inferred findings.
    let spec = |role, path: &str, name: &str| Spec {
        role,
        key: key(&static_graph, path, name),
        name: name.into(),
        proposed_by: "test/model".into(),
        reason: String::new(),
    };
    let specs = vec![
        spec(Role::Source, "infer/web.py", "param"),
        spec(Role::Sink, "infer/store.py", "run"),
        Spec {
            key: "sym:invented".into(),
            ..spec(Role::Sink, "infer/store.py", "run")
        },
    ];
    let (g5, dropped, flows) = inference::record_taint(index, &g4, "HEAD", &specs).unwrap();
    assert_eq!((dropped, flows), (1, 1));
    let tainted = ok(
        &fx.engine,
        "graph",
        json!({"symbol": "infer/store.py#run", "relation": "tainted_by"}),
    );
    let got = nodes(&tainted);
    assert!(
        got.contains(&("infer/web.py#param".into(), "TAINTS".into(), "inferred".into())),
        "{got:?}"
    );
    let t = graph::load(&index.store, &g5).unwrap().unwrap();
    assert_eq!(
        edges(&t, &key(&t, "infer/web.py", "param"), EdgeKind::Taints),
        [("run".to_string(), Tier::Inferred)]
    );
}
