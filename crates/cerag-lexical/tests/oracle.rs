//! The planner never loses a match (BP-09 exit criterion: no false negatives against the oracle).
//!
//! 10,000 random regular expressions, each checked against random documents: whenever the real
//! expression (the `regex` crate, the engine ripgrep uses) matches a document, the planned trigram
//! query must accept the document's trigrams. Case-sensitive and case-insensitive.

use cerag_lexical::trigram::{plan_pattern, trigrams};
use cerag_testkit::secrets::Lcg;

fn atom(g: &mut Lcg, depth: u32) -> String {
    let lits = [
        "a", "b", "c", "ab", "abc", "bca", "foo", "Bar", "_", "1", "x", "AB", "é", ".", " ", "\\n",
    ];
    match g.next_u31() % if depth > 2 { 6 } else { 12 } {
        0..=2 => lits[(g.next_u31() as usize) % lits.len()].replace('.', "\\."),
        3 => ["[ab]", "[a-c]", "[A-Z]", "[^a]", "[xyz_]", "[0-9]"][(g.next_u31() % 6) as usize].into(),
        4 => [".", "\\w", "\\d", "\\s", "\\W"][(g.next_u31() % 5) as usize].into(),
        5 => ["\\b", "^", "$", "(?m:^)", ""][(g.next_u31() % 5) as usize].into(),
        6 | 7 => format!("({})", regex(g, depth + 1)),
        8 => format!("(?:{}|{})", regex(g, depth + 1), regex(g, depth + 1)),
        9 => format!("{}*", atom(g, depth + 1)),
        10 => format!("{}+", atom(g, depth + 1)),
        _ => format!(
            "{}{}",
            atom(g, depth + 1),
            ["?", "{2}", "{1,3}", "{0,2}"][(g.next_u31() % 4) as usize]
        ),
    }
}

fn regex(g: &mut Lcg, depth: u32) -> String {
    (0..1 + g.next_u31() % 4).map(|_| atom(g, depth)).collect()
}

fn doc(g: &mut Lcg) -> String {
    let n = (g.next_u31() % 40) as usize;
    g.string("abcxyzABCfo_Bar1 \né.", n)
}

#[test]
fn ten_thousand_random_regexes_never_lose_a_match() {
    let mut g = Lcg(2026);
    let (mut checked, mut matched, mut pruned) = (0u64, 0u64, 0u64);
    for i in 0..10_000u32 {
        let pattern = regex(&mut g, 0);
        let ci = i.is_multiple_of(3);
        let Ok(re) = regex::RegexBuilder::new(&pattern).case_insensitive(ci).build() else {
            continue;
        };
        let q = plan_pattern(&pattern, ci).unwrap_or_else(|e| panic!("{pattern}: {e}"));
        for _ in 0..40 {
            // Mix random documents with ones built from the pattern's own literals.
            let d = if g.next_u31().is_multiple_of(3) {
                let mut s = doc(&mut g);
                s.push_str(&pattern.replace(
                    ['\\', '(', ')', '[', ']', '?', '*', '+', '|', '^', '$', '{', '}'],
                    "",
                ));
                s
            } else {
                doc(&mut g)
            };
            checked += 1;
            let accepted = q.matches(&trigrams(d.as_bytes()));
            if re.is_match(&d) {
                matched += 1;
                assert!(
                    accepted,
                    "false negative: /{pattern}/ (ci={ci}) matches {d:?} but the plan {q:?} rejects it"
                );
            } else if !accepted {
                pruned += 1;
            }
        }
    }
    println!("checked {checked} pairs, {matched} matches, {pruned} non-matches pruned by the index");
    assert!(
        matched > 10_000 && pruned > 10_000,
        "the generator must exercise both sides"
    );
}
