//! The router on the labelled query set (TOOL-056): confusion matrix, misroute rate, and the downstream
//! cost of each misroute type.
//!
//! The set is `eval/sets/router-queries.tsv`. The test prints the confusion matrix and the misroutes with
//! their cost, and fails below 0.90 accuracy or if any Path, Identifier, Literal or Regex query would
//! call an embedding model (TOOL-051). Costs are the consequence of each misroute for the call, by
//! route: measuring them with agents is BP-13's.

use cerag_tools::envelope::QueryClass;
use cerag_tools::router::route;
use std::collections::BTreeMap;

fn name(c: QueryClass) -> &'static str {
    match c {
        QueryClass::Path => "path",
        QueryClass::Identifier => "identifier",
        QueryClass::Literal => "literal",
        QueryClass::Regex => "regex",
        QueryClass::Concept => "concept",
        QueryClass::Change => "change",
        QueryClass::Issue => "issue",
    }
}

/// What a misroute costs the call (TOOL-056).
fn cost(want: &str, got: &str) -> &'static str {
    let exact = |c: &str| matches!(c, "path" | "identifier" | "literal" | "regex");
    match (exact(want), exact(got)) {
        (true, false) => "an embedding call on an exact query (TOOL-051 breach), slower, fuzzier results",
        (false, true) => "no dense retrieval or expansion: recall lost on a natural-language query",
        (true, true) => "the wrong exact matcher: likely no results, then a near-miss suggestion",
        (false, false) => "concept vs change: documentation index and tool hints added or missed; small",
    }
}

#[test]
fn router_accuracy_on_the_labelled_set() {
    let set = include_str!("../../../eval/sets/router-queries.tsv");
    let classes = ["path", "identifier", "literal", "regex", "concept", "change"];
    let mut model_on_exact = Vec::new();
    let mut matrix: BTreeMap<(&str, &str), u32> = BTreeMap::new();
    let mut misroutes = Vec::new();
    let mut total = 0;
    for line in set
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
    {
        let (want, q) = line.split_once('\t').expect("class<TAB>query");
        let plan = route(q);
        let got = name(plan.class);
        *matrix.entry((want, got)).or_default() += 1;
        if want != got {
            misroutes.push(format!("{want} -> {got}: {q} [{}]", cost(want, got)));
        }
        if matches!(want, "path" | "identifier" | "literal" | "regex")
            && plan.paths.iter().any(|p| p.uses_model())
        {
            model_on_exact.push(format!("{want}: {q}"));
        }
        total += 1;
    }
    let correct: u32 = classes
        .iter()
        .map(|c| matrix.get(&(*c, *c)).copied().unwrap_or(0))
        .sum();
    let accuracy = f64::from(correct) / f64::from(total);
    eprintln!("router: {correct}/{total} = {accuracy:.3}");
    eprintln!(
        "{:<11} {}",
        "want\\got",
        classes.map(|c| format!("{c:>11}")).join("")
    );
    for w in classes {
        let row: String = classes
            .iter()
            .map(|g| format!("{:>11}", matrix.get(&(w, *g)).copied().unwrap_or(0)))
            .collect();
        eprintln!("{w:<11} {row}");
    }
    for m in &misroutes {
        eprintln!("  misroute {m}");
    }
    assert!(total >= 100, "the set has {total} queries");
    assert!(accuracy >= 0.90, "router accuracy {accuracy:.3}");
    assert!(
        model_on_exact.is_empty(),
        "exact queries that would call a model: {model_on_exact:#?}"
    );
}
