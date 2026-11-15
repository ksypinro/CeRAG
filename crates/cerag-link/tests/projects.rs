//! The link step with the project graph (BP-17): `DOCUMENTS` edges, configuration-key uses, and file
//! projects.

mod common;

use cerag_cas::MemoryStore;
use cerag_link::model::Rule;
use cerag_link::{EdgeKind, LinkTable, Tier};

fn files() -> Vec<(String, String)> {
    let f = |p: &str, s: &str| (p.to_string(), s.to_string());
    vec![
        f(
            "README.md",
            "# Shop\n\nThe store lives in [store.py](src/store.py#L1) and the API in [docs](docs/api.md).\n\n## Usage\n\nCall `Store.save` after `parse_config`. See `src/web/app.js` and [the site](https://example.com).\nNot code: `make`, `x`.\n",
        ),
        f("docs/api.md", "# API\n\nBack to the [readme](../README.md).\n"),
        f(
            "src/store.py",
            "import os\n\n\nclass Store:\n    def save(self, item):\n        return os.environ[\"DATABASE_URL\"]\n\n\ndef parse_config(text):\n    return os.getenv(\"app.timeout\")\n",
        ),
        f(
            "src/web/app.js",
            "export function start() {\n  return process.env.PORT;\n}\n",
        ),
        f("src/web/package.json", r#"{ "name": "web", "version": "1.0.0" }"#),
        f(
            "pyproject.toml",
            "[project]\nname = \"shop\"\nversion = \"2.0\"\n",
        ),
        f(
            "docker-compose.yml",
            "services:\n  web:\n    environment:\n      - DATABASE_URL=x\n      - PORT=8080\n",
        ),
        f("application.yml", "app:\n  timeout: 30\n"),
    ]
}

fn docs_from(t: &LinkTable, path: &str) -> Vec<(String, &'static str, Tier, Rule, u32)> {
    let n = t.find(&cerag_link::model::file_key(path)).unwrap();
    let mut v: Vec<_> = t
        .out_edges(n)
        .filter(|e| e.kind == EdgeKind::Documents)
        .map(|e| {
            (
                t.nodes.qualified[e.dst as usize].clone(),
                if e.dst < t.files.len() as u32 {
                    "file"
                } else {
                    "symbol"
                },
                e.tier,
                e.rule,
                e.line,
            )
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

#[test]
fn documentation_links_and_code_spans() {
    let store = MemoryStore::default();
    let r = common::link_with_projects(&store, &files());
    let t = &r.table;
    let got = docs_from(t, "README.md");
    assert_eq!(
        got,
        [
            (
                "Store.save".to_string(),
                "symbol",
                Tier::Resolved,
                Rule::DocMention,
                7
            ),
            ("docs/api.md".into(), "file", Tier::Resolved, Rule::DocLink, 3),
            (
                "parse_config".into(),
                "symbol",
                Tier::Candidate,
                Rule::DocMention,
                7
            ),
            ("src/store.py".into(), "file", Tier::Resolved, Rule::DocLink, 3),
            (
                "src/web/app.js".into(),
                "file",
                Tier::Resolved,
                Rule::DocMention,
                7
            ),
        ],
        "external links and words that are not code are skipped"
    );
    assert_eq!(
        docs_from(t, "docs/api.md"),
        [("README.md".to_string(), "file", Tier::Resolved, Rule::DocLink, 3)]
    );
    assert_eq!(t.stats.docs_edges, 6);
}

#[test]
fn configuration_keys_used_by_code() {
    let store = MemoryStore::default();
    let r = common::link_with_projects(&store, &files());
    let t = &r.table;
    let mut uses: Vec<(String, String, u32)> = t
        .configures
        .iter()
        .map(|u| (u.key.clone(), t.nodes.qualified[u.node as usize].clone(), u.line))
        .collect();
    uses.sort();
    assert_eq!(
        uses,
        [
            ("DATABASE_URL".to_string(), "Store.save".to_string(), 6),
            ("PORT".into(), "start".into(), 2),
            ("app.timeout".into(), "parse_config".into(), 10),
        ]
    );
}

#[test]
fn files_belong_to_projects() {
    let store = MemoryStore::default();
    let r = common::link_with_projects(&store, &files());
    let t = &r.table;
    let of = |p: &str| {
        t.file_project(t.files.iter().position(|f| f == p).unwrap() as u32)
            .to_string()
    };
    assert_eq!(of("src/store.py"), "shop");
    assert_eq!(of("src/web/app.js"), "web");
    assert_eq!(of("README.md"), "shop");
    assert_eq!(t.stats.projects, 2);
}
