//! `context_pack` (BP-19): expansion by rule, budget fitting under every tokenizer, dependency
//! constraints, near-duplicates, snapshot tokens, formats and determinism.

mod fixture;

use cerag_catalog::{Index, ingest};
use cerag_tools::envelope::{Data, Envelope, Item};
use cerag_tools::tokens::ModelFamily;
use fixture::{call, engine, git, ok, opts, write};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const PRICING: &str = "def compute_total(items, rate):
    subtotal = 0
    for item in items:
        if item.active and item.quantity > 0:
            subtotal += item.price * item.quantity
        elif item.refund:
            subtotal -= item.price
    tax = subtotal * rate
    shipping = 5 if subtotal < 100 else 0
    return subtotal + tax + shipping


def rate_for(region):
    return 0.2 if region == 'eu' else 0.1
";

fn files() -> Vec<(&'static str, String)> {
    vec![
        ("app/__init__.py", String::new()),
        ("app/pricing.py", PRICING.to_string()),
        // A copy of the pricing code, kept for an old client.
        ("legacy/pricing_copy.py", format!("# old client\n{}", PRICING.replace("5 if", "7 if"))),
        (
            "app/store.py",
            "import os\n\n\nclass Store:\n    \"\"\"Persists carts.\"\"\"\n\n    def __init__(self):\n        self.url = os.environ.get('DATABASE_URL')\n        self.rows = []\n\n    def save(self, cart):\n        \"\"\"Saves a cart and returns its id.\"\"\"\n        self.rows.append(cart)\n        return len(self.rows)\n\n    def load(self, key):\n        return self.rows[key - 1]\n".to_string(),
        ),
        (
            "app/service.py",
            "from app.pricing import compute_total, rate_for\nfrom app.store import Store\n\n\ndef checkout(cart, region):\n    \"\"\"Prices a cart and stores it.\"\"\"\n    rate = rate_for(region)\n    total = compute_total(cart.items, rate)\n    if total <= 0:\n        raise ValueError('empty cart')\n    store = Store()\n    key = store.save(cart)\n    return key, total\n".to_string(),
        ),
        (
            "app/api.py",
            "from app.service import checkout\n\n\ndef handle(request):\n    cart = request.cart\n    region = request.headers.get('region', 'us')\n    key, total = checkout(cart, region)\n    return {'id': key, 'total': total}\n\n\ndef handle_batch(requests):\n    return [checkout(r.cart, 'us') for r in requests]\n".to_string(),
        ),
        (
            "tests/test_service.py",
            "from app.service import checkout\n\n\ndef test_checkout():\n    class Cart:\n        items = []\n    try:\n        checkout(Cart(), 'eu')\n    except ValueError:\n        pass\n".to_string(),
        ),
        (
            "docs/guide.md",
            "# Guide\n\n## Checkout\n\nThe [service](../app/service.py) prices a cart with `checkout`, then stores it.\n\n## Other\n\nNothing else.\n".to_string(),
        ),
        (
            "docker-compose.yml",
            "services:\n  web:\n    image: shop\n    environment:\n      DATABASE_URL: postgres://db/shop\n".to_string(),
        ),
        ("CODEOWNERS", "app/ @shop/team\n".to_string()),
    ]
}

fn build() -> (tempfile::TempDir, PathBuf, cerag_tools::Engine) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    for (p, t) in files() {
        write(&src, p, &t);
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let e = index(tmp.path(), &src);
    (tmp, src, e)
}

fn index(tmp: &Path, src: &Path) -> cerag_tools::Engine {
    let repo = cerag_git::Repo::open(src).unwrap();
    let idx = Index::open(tmp.join("idx")).unwrap();
    ingest(&repo, &idx.store, &idx.catalog, &opts("t")).unwrap();
    engine(idx, src, "t")
}

fn ctx(e: &Envelope) -> Vec<(&Item, &cerag_tools::envelope::ContextItem)> {
    e.results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Context(c) => Some((it, c)),
            _ => None,
        })
        .collect()
}

fn find<'a>(e: &'a Envelope, name: &str) -> Option<&'a cerag_tools::envelope::ContextItem> {
    ctx(e).into_iter().map(|x| x.1).find(|c| c.name == name)
}

fn pack(e: &cerag_tools::Engine, args: Value) -> Envelope {
    ok(e, "context_pack", args)
}

#[test]
fn a_function_seed_brings_its_callees_callers_tests_types_and_docs() {
    let (_t, _s, e) = build();
    let r = pack(
        &e,
        json!({"task": "explain checkout", "seeds": ["app/service.py#checkout"], "budget_tokens": 6000}),
    );
    let h = r.pack.as_ref().unwrap();
    assert!(h.used_tokens <= 6000);
    let seed = find(&r, "checkout").expect("seed");
    assert_eq!((seed.level.as_str(), seed.category.as_str()), ("full", "seeds"));
    let callee = find(&r, "compute_total").expect("callee");
    assert_eq!(callee.category, "definitions");
    assert!(find(&r, "Store.save").is_some(), "{:#?}", ctx(&r));
    // Methods come with the enclosing type's signature (CTX-033).
    let store = find(&r, "Store").expect("enclosing type");
    assert_ne!(store.level, "name");
    // Call sites in the caller, as snippets.
    let site = ctx(&r)
        .into_iter()
        .find(|(_, c)| c.item_kind == "use" && c.path == "app/api.py")
        .expect("call site");
    assert!(site.1.text.contains("checkout("), "{}", site.1.text);
    assert!(
        site.0
            .reason
            .as_deref()
            .unwrap()
            .starts_with("CALLED_BY of app/service.py#checkout")
    );
    // The test that exercises it, and the documentation section that names it (T2).
    assert!(find(&r, "test_checkout").is_some(), "{:#?}", ctx(&r));
    assert!(
        ctx(&r)
            .iter()
            .any(|(_, c)| c.item_kind == "doc" && c.text.contains("checkout"))
    );
    // The text is the pack: prefix first, citations on every item, the summary last.
    let text = cerag_tools::render::envelope(&r);
    assert!(text.starts_with("# Context pack · t @ "), "{text}");
    assert!(text.contains("### app/service.py:5-13@"), "{text}");
    assert!(text.contains("snapshot s1-"));
    assert_eq!(text, h.text);
}

/// Hard constraints over every included item (CTX-033): members with their type's signature, call
/// sites with their callee's, tests with their subject's.
fn check_constraints(r: &Envelope) {
    let items = ctx(r);
    let shows = |path: &str, start: u32, end: u32| {
        items.iter().any(|(_, c)| {
            c.path == path
                && c.start_line <= start
                && c.end_line >= end
                && c.level != "name"
                && (c.start_line != start || c.end_line != end)
        })
    };
    for (it, c) in &items {
        if c.level == "name" {
            continue;
        }
        if c.item_kind == "method" && !shows(&c.path, c.start_line, c.end_line) {
            panic!("method {} without its type: {:#?}", it.citation, items);
        }
        if c.item_kind == "use" {
            let callee = it.reason.as_deref().unwrap().rsplit(" of ").next().unwrap();
            let shown = items
                .iter()
                .any(|(o, oc)| o.id.as_deref() == Some(callee) && oc.level != "name");
            assert!(shown, "call site {} without its callee {callee}", it.citation);
        }
        if c.category == "tests" {
            let subject = it.reason.as_deref().unwrap().rsplit(" of ").next().unwrap();
            let shown = items
                .iter()
                .any(|(o, oc)| o.id.as_deref() == Some(subject) && oc.level != "name");
            assert!(shown, "test {} without its subject {subject}", it.citation);
        }
    }
}

#[test]
fn the_budget_is_never_exceeded_and_constraints_always_hold() {
    let (_t, _s, e) = build();
    let mut checked = 0;
    for budget in [500u64, 650, 800, 1000, 1300, 1800, 2500, 4000, 8000, 16000] {
        for family in ["generic", "claude", "gpt", "gemini"] {
            for format in ["markdown", "tagged", "json"] {
                for class in ["T1", "T2", "T3", "T6"] {
                    let r = pack(
                        &e,
                        json!({"seeds": ["app/service.py#checkout"], "budget_tokens": budget, "model_family": family,
                               "format": format, "task_class": class}),
                    );
                    let h = r.pack.as_ref().unwrap();
                    let fam: ModelFamily = serde_json::from_value(json!(family)).unwrap();
                    let measured = cerag_tools::tools::FamilyTokenizer::new(fam);
                    let n = cerag_context::Tokenizer::count(&measured, &h.text);
                    assert_eq!(n, h.used_tokens, "{family} {format} {budget}");
                    assert!(n <= budget, "{family} {format} {class}: {n} > {budget}");
                    check_constraints(&r);
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 480);
}

#[test]
fn caller_supplied_tokenizers_bound_the_pack_too() {
    let (_t, _s, e) = build();
    // A tokenizer much stricter than the estimates, and one that counts words.
    let strict = cerag_context::tokens::Callback {
        count: |s: &str| s.len() as u64 / 2 + 1,
        name: "strict".into(),
    };
    let words = cerag_context::tokens::Callback {
        count: |s: &str| s.split_whitespace().count() as u64,
        name: "words".into(),
    };
    for budget in [500u64, 900, 2000, 6000] {
        for tok in [&strict as &dyn cerag_context::Tokenizer, &words] {
            let r = cerag_tools::tools::context_pack_with(
                &e,
                &Default::default(),
                &json!({"seeds": ["app/service.py#checkout"], "budget_tokens": budget, "task_class": "T3"}),
                Some(tok),
            )
            .unwrap();
            let h = r.pack.as_ref().unwrap();
            assert_eq!(h.tokenizer, tok.name());
            assert_eq!(tok.count(&h.text), h.used_tokens);
            assert!(
                h.used_tokens <= budget,
                "{}: {} > {budget}",
                tok.name(),
                h.used_tokens
            );
            check_constraints(&r);
        }
    }
}

#[test]
fn small_budgets_list_what_did_not_fit_with_handles() {
    let (_t, _s, e) = build();
    let r = pack(
        &e,
        json!({"seeds": ["app/service.py#checkout"], "budget_tokens": 700, "task_class": "T3"}),
    );
    let h = r.pack.as_ref().unwrap();
    let omitted: Vec<&Item> = r
        .results
        .iter()
        .filter(|i| matches!(i.data, Data::Candidate(_)))
        .collect();
    assert!(!omitted.is_empty(), "{h:#?}");
    assert!(h.text.contains("omitted, best first"));
    for o in &omitted {
        assert!(h.text.contains(&o.citation), "{}", o.citation);
        let opened = ok(&e, "open", json!({"target": o.citation}));
        assert!(!opened.results.is_empty(), "{}", o.citation);
    }
    // The manifest accounts for every candidate: included items and excluded ones, each with a reason.
    let m = pack(
        &e,
        json!({"seeds": ["app/service.py#checkout"], "budget_tokens": 700, "task_class": "T3", "manifest": true}),
    );
    let mh = m.pack.as_ref().unwrap();
    let included = ctx(&m).len() as u64;
    let excluded: Vec<&cerag_tools::envelope::PackCandidate> = m
        .results
        .iter()
        .filter_map(|i| match &i.data {
            Data::Candidate(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(included, mh.included);
    assert_eq!(included + excluded.len() as u64, mh.candidates);
    assert!(excluded.iter().any(|c| c.excluded == "budget"));
    assert!(excluded.iter().all(|c| !c.excluded.is_empty()));
}

#[test]
fn packs_are_byte_identical_over_a_thousand_repeats() {
    let (_t, _s, e) = build();
    let args = json!({"task": "change checkout", "seeds": ["app/service.py#checkout"], "budget_tokens": 3000, "task_class": "T6"});
    let first = pack(&e, args.clone());
    let first_json = serde_json::to_string(&first).unwrap();
    for _ in 0..999 {
        let r = pack(&e, args.clone());
        assert_eq!(r.pack.as_ref().unwrap().text, first.pack.as_ref().unwrap().text);
        assert_eq!(serde_json::to_string(&r).unwrap(), first_json);
    }
}

#[test]
fn near_duplicates_are_collapsed_and_listed_for_change_tasks() {
    let (_t, _s, e) = build();
    let r = pack(
        &e,
        json!({"seeds": ["app/pricing.py#compute_total"], "budget_tokens": 4000, "task_class": "T3"}),
    );
    let seed = find(&r, "compute_total").unwrap();
    assert!(
        seed.similar
            .iter()
            .any(|c| c.starts_with("legacy/pricing_copy.py:")),
        "{:?}",
        seed.similar
    );
    let text = &r.pack.as_ref().unwrap().text;
    assert!(
        text.contains("similar code at 1 other location: legacy/pricing_copy.py:"),
        "{text}"
    );
    // T2 lists nothing that was not collapsed.
    let r2 = pack(
        &e,
        json!({"seeds": ["app/pricing.py#compute_total"], "budget_tokens": 4000, "task_class": "T2"}),
    );
    assert!(find(&r2, "compute_total").unwrap().similar.is_empty());
}

#[test]
fn snapshot_tokens_carry_the_session_and_report_changes() {
    let (tmp, src, e) = build();
    let a = pack(
        &e,
        json!({"seeds": ["app/service.py#checkout"], "budget_tokens": 2000}),
    );
    let ha = a.pack.as_ref().unwrap();
    assert_eq!(ha.session_tokens, ha.used_tokens);
    let b = pack(
        &e,
        json!({"seeds": ["app/store.py#Store"], "budget_tokens": 2000, "snapshot": ha.snapshot}),
    );
    let hb = b.pack.as_ref().unwrap();
    assert!(!hb.generation_changed);
    assert_eq!(hb.session_tokens, ha.used_tokens + hb.used_tokens);
    assert!(hb.text.contains("in 2 packs"), "{}", hb.text);
    // A forged token is ignored, with a note.
    let f = pack(
        &e,
        json!({"seeds": ["app/store.py#Store"], "budget_tokens": 2000, "snapshot": "s1-AAAA.00"}),
    );
    assert!(f.notes.iter().any(|n| n.contains("not valid")));
    // A new commit changes the service: a later pack names the change.
    write(
        &src,
        "app/service.py",
        &files()[4]
            .1
            .replace("raise ValueError('empty cart')", "return None, 0"),
    );
    git(&src, &["commit", "-qam", "two"]);
    drop(e);
    let e2 = {
        let repo = cerag_git::Repo::open(&src).unwrap();
        let idx = Index::open(tmp.path().join("idx")).unwrap();
        ingest(&repo, &idx.store, &idx.catalog, &opts("t")).unwrap();
        engine(idx, &src, "t")
    };
    let c = pack(
        &e2,
        json!({"seeds": ["app/api.py#handle"], "budget_tokens": 2000, "snapshot": ha.snapshot}),
    );
    let hc = c.pack.as_ref().unwrap();
    assert!(hc.generation_changed);
    let changed: Vec<&str> = c
        .results
        .iter()
        .filter(|i| i.reason.as_deref() == Some("changed since the earlier snapshot"))
        .map(|i| i.citation.as_str())
        .collect();
    assert_eq!(hc.changed as usize, changed.len());
    assert!(
        changed.iter().any(|c| c.starts_with("app/service.py@")),
        "{changed:?}"
    );
    assert!(!changed.iter().any(|c| c.starts_with("app/pricing.py")));
    assert!(
        hc.text
            .contains("changed since the earlier snapshot:\n- app/service.py@"),
        "{}",
        hc.text
    );
    // A review of that commit: the changed definition is the seed, with its callers and tests.
    let d = pack(
        &e2,
        json!({"seeds": ["diff:HEAD~1"], "task_class": "T4", "budget_tokens": 4000}),
    );
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("the diff from HEAD~1 changes 1 files")),
        "{:?}",
        d.notes
    );
    let seed = d
        .results
        .iter()
        .find(|i| i.id.as_deref() == Some("app/service.py#checkout"))
        .expect("seed");
    assert_eq!(seed.reason.as_deref(), Some("diff: body"));
    assert!(
        ctx(&d)
            .iter()
            .any(|(_, c)| c.item_kind == "use" && c.path == "app/api.py")
    );
    assert!(ctx(&d).iter().any(|(_, c)| c.category == "tests"));
    assert!(
        ctx(&d).iter().any(|(_, c)| c.item_kind == "owner"),
        "{:#?}",
        ctx(&d)
    );
    let err = call(&e2, "context_pack", json!({"seeds": ["diff:nosuchrev"]})).unwrap_err();
    assert!(err.message.contains("no commit"), "{}", err.message);
}

#[test]
fn formats_carry_the_same_items_and_are_well_formed() {
    let (_t, _s, e) = build();
    let base = json!({"seeds": ["app/service.py#checkout"], "budget_tokens": 3000});
    let mut cites = Vec::new();
    for f in ["markdown", "tagged", "json"] {
        let mut a = base.clone();
        a["format"] = json!(f);
        let r = pack(&e, a);
        let text = &r.pack.as_ref().unwrap().text;
        let items: Vec<String> = r.results.iter().map(|i| i.citation.clone()).collect();
        for c in &items {
            assert!(text.contains(c.as_str()), "{f}: {c}");
        }
        match f {
            "json" => {
                let v: Value = serde_json::from_str(text).expect("valid JSON");
                assert!(v["files"].as_array().is_some_and(|a| !a.is_empty()));
                assert!(v["summary"].as_array().is_some());
            }
            "tagged" => {
                assert!(text.starts_with("<context repo=\"t\""));
                assert!(text.trim_end().ends_with("</context>"));
                // Content lines never begin with a tag.
                for l in text.lines().filter(|l| l.starts_with('<')) {
                    assert!(
                        [
                            "<context",
                            "<file",
                            "</file",
                            "<item",
                            "</item",
                            "<similar",
                            "<summary",
                            "</summary",
                            "</context"
                        ]
                        .iter()
                        .any(|t| l.starts_with(t)),
                        "{l}"
                    );
                }
            }
            _ => {}
        }
        cites.push(items);
    }
    assert!(cites.windows(2).all(|w| w[0].len() == w[1].len()), "{cites:?}");
}

#[test]
fn focus_files_that_hold_everything_give_a_near_empty_pack() {
    let (_t, _s, e) = build();
    let r = pack(
        &e,
        json!({"seeds": ["app/store.py#Store.load"], "focus": ["app/store.py"], "task_class": "T1", "budget_tokens": 1000}),
    );
    let h = r.pack.as_ref().unwrap();
    assert!(h.near_empty, "{h:#?}");
    assert!(ctx(&r).iter().all(|(_, c)| c.level == "name"));
    assert!(h.text.contains("no other context is needed"));
    // Without the focus, the same call shows the code.
    let r = pack(
        &e,
        json!({"seeds": ["app/store.py#Store.load"], "task_class": "T1", "budget_tokens": 1000}),
    );
    assert!(!r.pack.as_ref().unwrap().near_empty);
    assert_eq!(find(&r, "Store.load").unwrap().level, "full");
}

#[test]
fn the_router_seeds_a_task_without_seeds() {
    let (_t, _s, e) = build();
    let r = pack(&e, json!({"task": "compute_total", "budget_tokens": 2000}));
    assert!(
        r.notes.iter().any(|n| n.starts_with("no seeds were given")),
        "{:?}",
        r.notes
    );
    assert!(find(&r, "compute_total").is_some_and(|c| c.category == "seeds"));
}

#[test]
fn configuration_keys_and_owners_are_seeds_and_items() {
    let (_t, _s, e) = build();
    let r = pack(
        &e,
        json!({"seeds": ["key:DATABASE_URL"], "budget_tokens": 2000, "task_class": "T5"}),
    );
    let items = ctx(&r);
    assert!(
        items
            .iter()
            .any(|(_, c)| c.path == "docker-compose.yml" && c.category == "seeds"),
        "{items:#?}"
    );
    assert!(
        items
            .iter()
            .any(|(_, c)| c.path == "app/store.py" && c.item_kind == "use"),
        "{items:#?}"
    );
    let r = pack(
        &e,
        json!({"seeds": ["app/service.py#checkout"], "budget_tokens": 6000, "task_class": "T3"}),
    );
    assert!(
        ctx(&r)
            .iter()
            .any(|(_, c)| c.item_kind == "owner" && c.text.contains("@shop/team"))
    );
}

#[test]
fn rules_are_data_and_bad_seeds_are_actionable_errors() {
    let (_t, _s, mut e) = build();
    let no_calls = cerag_context::rules::DEFAULT.replace(
        "    - { edge: CALLS,           render: signature, max: 12, priority: 0.6 }\n",
        "",
    );
    e.context_rules = Some(std::sync::Arc::new(
        cerag_context::Rules::parse(&no_calls).unwrap(),
    ));
    // Without the CALLS step, callees arrive only as used symbols at signature level (CTX-033).
    for class in ["T1", "T2"] {
        let r = pack(
            &e,
            json!({"seeds": ["app/service.py#checkout"], "budget_tokens": 4000, "task_class": class}),
        );
        assert!(
            !r.results
                .iter()
                .any(|i| i.reason.as_deref().is_some_and(|x| x.starts_with("CALLS of")))
        );
        let callee = r
            .results
            .iter()
            .find(|i| i.id.as_deref() == Some("app/pricing.py#compute_total"));
        if let Some(c) = callee {
            assert!(c.reason.as_deref().unwrap().starts_with("used by"), "{c:?}");
            assert!(matches!(&c.data, Data::Context(x) if x.level == "signature"));
        }
    }
    assert!(r_has_rules_hash(&e, &no_calls));
    let err = call(&e, "context_pack", json!({"seeds": ["app/servic.py"]})).unwrap_err();
    assert!(err.message.contains("is not a symbol id"), "{}", err.message);
    assert!(
        err.accepted.iter().any(|a| a == "app/service.py"),
        "{:?}",
        err.accepted
    );
    let err = call(&e, "context_pack", json!({})).unwrap_err();
    assert_eq!(err.parameter.as_deref(), Some("task"));
}

fn r_has_rules_hash(e: &cerag_tools::Engine, rules: &str) -> bool {
    let r = pack(
        e,
        json!({"seeds": ["app/service.py#checkout"], "budget_tokens": 1000}),
    );
    r.pack.unwrap().rules == format!("1/{}", cerag_context::Rules::parse(rules).unwrap().hash)
}

/// The pack with the run-specific parts replaced: commit labels, the pack id and the snapshot token.
fn normalised(text: &str, label: &str) -> String {
    let re_pack = regex::Regex::new(r"p-[0-9a-f]{16}").unwrap();
    let re_snap = regex::Regex::new(r"s1-[A-Za-z0-9_-]+\.[0-9a-f]{32}").unwrap();
    let t = text.replace(label, "COMMIT");
    let t = re_pack.replace_all(&t, "p-PACK");
    re_snap.replace_all(&t, "s1-SNAPSHOT").into_owned()
}

#[test]
fn golden_packs_for_fixture_tasks() {
    let (_t, _s, e) = build();
    let cases = [
        (
            "t2-explain-checkout.md",
            json!({"task": "explain checkout", "seeds": ["app/service.py#checkout"], "task_class": "T2", "budget_tokens": 3000}),
        ),
        (
            "t3-impact-compute-total.txt",
            json!({"seeds": ["app/pricing.py#compute_total"], "task_class": "T3", "budget_tokens": 2500, "format": "tagged"}),
        ),
        (
            "t5-database-url.md",
            json!({"task": "why is DATABASE_URL ignored", "seeds": ["key:DATABASE_URL"], "task_class": "T5", "budget_tokens": 1500}),
        ),
        (
            "t6-change-store-save.json",
            json!({"seeds": ["app/store.py#Store.save"], "task_class": "T6", "budget_tokens": 2000, "format": "json", "model_family": "claude"}),
        ),
    ];
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/context");
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    for (name, args) in cases {
        let r = pack(&e, args);
        let label = r.scope.commit.as_deref().unwrap()[..7].to_string();
        let got = normalised(&r.pack.as_ref().unwrap().text, &label);
        let path = dir.join(name);
        if update {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &got).unwrap();
            continue;
        }
        let want =
            std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("{name}: run with UPDATE_GOLDEN=1"));
        assert_eq!(
            got, want,
            "{name} changed; rerun with UPDATE_GOLDEN=1 and review the diff"
        );
    }
}

#[test]
fn native_anthropic_blocks_carry_every_item_and_their_citations_map_back_to_lines() {
    let (_t, src, e) = build();
    let r = pack(
        &e,
        json!({"seeds": ["app/service.py"], "budget_tokens": 4000, "native": "anthropic"}),
    );
    let header = r.pack.as_ref().unwrap();
    let native = header.native.as_ref().expect("native output");
    assert_eq!(native["format"], "anthropic.search_result");
    let blocks = native["blocks"].as_array().unwrap();
    assert_eq!(blocks.len() as u64, header.included);
    let map = cerag_context::native::from_value(native).unwrap();
    let mut multi = 0;
    for (i, b) in blocks.iter().enumerate() {
        assert_eq!(b["type"], "search_result");
        assert_eq!(b["citations"]["enabled"], true);
        let content = b["content"].as_array().unwrap();
        assert!(!content.is_empty());
        // A citation of the whole result resolves to lines whose text, read from the repository at
        // those lines, contains what the block shows (exact items) or lies within the item's span.
        let c = json!({"type": "search_result_location", "search_result_index": i, "start_block_index": 0,
                       "end_block_index": content.len(), "cited_text": content[0]["text"]});
        let got = cerag_context::native::resolve(&map, &c).unwrap();
        assert!(got.grounded, "{got:?} {b}");
        let source = b["source"].as_str().unwrap();
        if content.len() == 1 {
            assert_eq!(got.citation, source);
            continue;
        }
        // Several blocks: the item is shown in full, so the cited lines read from the repository
        // equal the blocks' text.
        multi += 1;
        let (path, rest) = got.citation.split_once(':').unwrap();
        let span = rest.split('@').next().unwrap();
        let (a, z) = span.split_once('-').unwrap();
        let (a, z): (usize, usize) = (a.parse().unwrap(), z.parse().unwrap());
        let file = std::fs::read_to_string(src.join(path)).unwrap();
        let lines: Vec<&str> = file.lines().collect();
        let shown: Vec<&str> = content.iter().map(|t| t["text"].as_str().unwrap()).collect();
        assert_eq!(lines[a - 1..z].join("\n"), shown.join("\n"));
        // A citation of the second block alone starts BLOCK_LINES lines further down.
        let c2 = json!({"type": "search_result_location", "search_result_index": i, "start_block_index": 1,
                        "end_block_index": 2, "cited_text": content[1]["text"]});
        let second = cerag_context::native::resolve(&map, &c2).unwrap();
        assert!(second.citation.starts_with(&format!(
            "{path}:{}-",
            a + cerag_context::native::BLOCK_LINES as usize
        )));
    }
    assert!(
        multi > 0,
        "no item was split into blocks: {:?}",
        r.results
            .iter()
            .map(|i| (&i.citation, i.data.clone()))
            .collect::<Vec<_>>()
    );
    let plain = pack(&e, json!({"seeds": ["app/service.py"], "budget_tokens": 4000}));
    assert!(plain.pack.unwrap().native.is_none());
    assert!(
        call(
            &e,
            "context_pack",
            json!({"seeds": ["app/service.py"], "native": "gemini"})
        )
        .is_err()
    );
}
