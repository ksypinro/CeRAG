//! Router v0 on the labelled query set (TOOL-056): confusion matrix and misroute rate.
//!
//! The set is `eval/sets/router-queries.tsv`. The test prints the confusion matrix and fails below 0.90
//! accuracy. Downstream cost per misroute type is measured with agents in BP-13.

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
    }
}

#[test]
fn router_accuracy_on_the_labelled_set() {
    let set = include_str!("../../../eval/sets/router-queries.tsv");
    let classes = ["path", "identifier", "literal", "regex", "concept"];
    let mut matrix: BTreeMap<(&str, &str), u32> = BTreeMap::new();
    let mut misroutes = Vec::new();
    let mut total = 0;
    for line in set
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
    {
        let (want, q) = line.split_once('\t').expect("class<TAB>query");
        let got = name(route(q).class);
        *matrix.entry((want, got)).or_default() += 1;
        if want != got {
            misroutes.push(format!("{want} -> {got}: {q}"));
        }
        total += 1;
    }
    let correct: u32 = classes
        .iter()
        .map(|c| matrix.get(&(*c, *c)).copied().unwrap_or(0))
        .sum();
    let accuracy = f64::from(correct) / f64::from(total);
    eprintln!("router v0: {correct}/{total} = {accuracy:.3}");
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
}
