//! A learned query classifier (TOOL-054, BP-56), as a candidate to replace or augment the rules of
//! [`crate::router`] through the ablation gate (RET-040).
//!
//! Multinomial logistic regression over hashed features: lower-cased words, character trigrams, and
//! shape signals (separators, a known extension, quotes, regular-expression syntax, a stack frame,
//! identifier casing, the first word, length). Trained by full-batch gradient descent from zero
//! weights, so a run is deterministic.
//!
//! [`cross_validate`] compares, fold by fold on held-out queries: the rules alone; the classifier alone
//! (*replace*); and the rules with the classifier deciding only where the rules are not confident
//! (*augment*). Nothing here is wired into `search`: the decision record (`docs/eval/bp56/router.md`)
//! says whether it should be.

use crate::envelope::QueryClass;
use crate::router;
use serde::Serialize;
use std::collections::BTreeMap;

/// Hashed feature space.
const DIM: usize = 1 << 13;

/// The classes the router's labelled set uses (TOOL-050); issues are recognised by length.
pub const CLASSES: [QueryClass; 6] = [
    QueryClass::Path,
    QueryClass::Identifier,
    QueryClass::Literal,
    QueryClass::Regex,
    QueryClass::Concept,
    QueryClass::Change,
];

/// The set's name for a class.
pub fn class_name(c: QueryClass) -> &'static str {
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

/// A class from its name in the set.
pub fn class_of(name: &str) -> Option<QueryClass> {
    CLASSES.iter().copied().find(|c| class_name(*c) == name)
}

fn hash(s: &str) -> usize {
    (blake3::hash(s.as_bytes()).as_bytes()[..4]
        .iter()
        .fold(0u32, |h, b| (h << 8) | u32::from(*b)) as usize)
        % DIM
}

/// The hashed features of a query.
pub fn features(q: &str) -> Vec<usize> {
    let q = q.trim();
    let lower = q.to_lowercase();
    let mut f: Vec<String> = Vec::new();
    let words: Vec<&str> = lower.split_whitespace().collect();
    for w in &words {
        f.push(format!("w:{w}"));
    }
    if let Some(first) = words.first() {
        f.push(format!("first:{first}"));
    }
    let chars: Vec<char> = format!("^{lower}$").chars().collect();
    for t in chars.windows(3) {
        f.push(format!("c3:{}", t.iter().collect::<String>()));
    }
    let n = words.len();
    f.push(format!(
        "len:{}",
        match n {
            0..=1 => "1",
            2..=3 => "2-3",
            4..=7 => "4-7",
            _ => "8+",
        }
    ));
    let mut shape = |cond: bool, name: &str| {
        if cond {
            f.push(format!("s:{name}"));
        }
    };
    shape(q.contains('/') || q.contains('\\'), "separator");
    shape(
        q.rsplit(['/', '\\'])
            .next()
            .and_then(|b| b.rsplit_once('.'))
            .is_some_and(|(s, e)| {
                !s.is_empty() && e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric())
            }),
        "extension",
    );
    shape(
        ["\"", "'", "`"]
            .iter()
            .any(|d| q.len() >= 2 && q.starts_with(d) && q.ends_with(d)),
        "quoted",
    );
    shape(
        ["\\b", "\\d", "\\w", "\\s", ".*", "[", "]{", "(?", "|", "^", "$"]
            .iter()
            .any(|m| q.contains(m)),
        "regex",
    );
    shape(!router::frames(q, 1).is_empty(), "frame");
    shape(
        q.contains("::") || q.contains("->") || q.contains('#'),
        "qualified",
    );
    shape(q.contains('_'), "underscore");
    shape(
        q.chars().skip(1).any(char::is_uppercase) && q.chars().any(char::is_lowercase),
        "camel",
    );
    shape(q.chars().any(|c| c.is_ascii_digit()), "digit");
    shape(q.contains('?'), "question");
    shape(q.contains(':'), "colon");
    shape(n == 1, "one_token");
    f.into_iter().map(|s| hash(&s)).collect()
}

/// A trained classifier.
#[derive(Debug, Clone)]
pub struct Classifier {
    weights: Vec<[f32; 6]>,
    bias: [f32; 6],
}

/// Training settings.
#[derive(Debug, Clone, Copy)]
pub struct Train {
    /// Gradient steps over the whole set.
    pub epochs: usize,
    /// Step size.
    pub rate: f32,
    /// L2 penalty.
    pub l2: f32,
}

impl Default for Train {
    fn default() -> Self {
        Self {
            epochs: 300,
            rate: 0.5,
            l2: 1e-4,
        }
    }
}

fn softmax(z: [f32; 6]) -> [f32; 6] {
    let m = z.iter().copied().fold(f32::MIN, f32::max);
    let mut e = z.map(|x| (x - m).exp());
    let s: f32 = e.iter().sum();
    for x in &mut e {
        *x /= s;
    }
    e
}

impl Classifier {
    /// Trains on labelled queries.
    pub fn train(examples: &[(QueryClass, String)], t: &Train) -> Self {
        let mut c = Classifier {
            weights: vec![[0.0; 6]; DIM],
            bias: [0.0; 6],
        };
        let data: Vec<(usize, Vec<usize>)> = examples
            .iter()
            .filter_map(|(k, q)| Some((CLASSES.iter().position(|c| c == k)?, features(q))))
            .collect();
        if data.is_empty() {
            return c;
        }
        let n = data.len() as f32;
        for _ in 0..t.epochs {
            let mut gw: BTreeMap<usize, [f32; 6]> = BTreeMap::new();
            let mut gb = [0f32; 6];
            for (y, fs) in &data {
                let p = c.probs(fs);
                for k in 0..6 {
                    let d = p[k] - if k == *y { 1.0 } else { 0.0 };
                    gb[k] += d;
                    for i in fs {
                        gw.entry(*i).or_insert([0.0; 6])[k] += d;
                    }
                }
            }
            for (i, g) in gw {
                for (w, gk) in c.weights[i].iter_mut().zip(g) {
                    *w -= t.rate * (gk / n + t.l2 * *w);
                }
            }
            for (b, gk) in c.bias.iter_mut().zip(gb) {
                *b -= t.rate * gk / n;
            }
        }
        c
    }

    fn probs(&self, fs: &[usize]) -> [f32; 6] {
        let mut z = self.bias;
        for i in fs {
            for (k, zk) in z.iter_mut().enumerate() {
                *zk += self.weights[*i][k];
            }
        }
        softmax(z)
    }

    /// The most likely class and its probability.
    pub fn predict(&self, q: &str) -> (QueryClass, f32) {
        let p = self.probs(&features(q));
        let (k, v) = p
            .iter()
            .enumerate()
            .fold((0, f32::MIN), |b, (k, v)| if *v > b.1 { (k, *v) } else { b });
        (CLASSES[k], v)
    }
}

/// The rules' class for a query, as the labelled set names classes (Issue counts as Change).
pub fn rules_class(q: &str) -> (QueryClass, bool) {
    let plan = router::route(q);
    let class = if plan.class == QueryClass::Issue {
        QueryClass::Change
    } else {
        plan.class
    };
    (class, plan.confident)
}

/// Held-out accuracy of each arm, overall and per class.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    /// Queries.
    pub queries: usize,
    /// Folds.
    pub folds: usize,
    /// Correct, by arm (`rules`, `learned`, `augment`).
    pub correct: BTreeMap<String, usize>,
    /// Correct by arm and class, with the class's size.
    pub by_class: BTreeMap<String, BTreeMap<String, (usize, usize)>>,
    /// Queries the rules route with low confidence.
    pub unconfident: usize,
    /// Per query: (want, rules, learned, augment).
    pub rows: Vec<(String, String, String, String, String)>,
}

/// K-fold cross-validation (`folds` interleaved folds, so every query is held out once). Under
/// *augment* the classifier decides only where the rules are not confident and it is at least
/// `threshold` sure.
pub fn cross_validate(examples: &[(QueryClass, String)], folds: usize, threshold: f32, t: &Train) -> Report {
    let mut r = Report {
        queries: examples.len(),
        folds,
        ..Report::default()
    };
    for arm in ["rules", "learned", "augment"] {
        r.correct.insert(arm.into(), 0);
        let mut m = BTreeMap::new();
        for c in CLASSES {
            m.insert(class_name(c).to_string(), (0, 0));
        }
        r.by_class.insert(arm.into(), m);
    }
    for fold in 0..folds {
        let train: Vec<(QueryClass, String)> = examples
            .iter()
            .enumerate()
            .filter(|(i, _)| i % folds != fold)
            .map(|(_, e)| e.clone())
            .collect();
        let model = Classifier::train(&train, t);
        for (i, (want, q)) in examples.iter().enumerate() {
            if i % folds != fold {
                continue;
            }
            let (rules, confident) = rules_class(q);
            let (learned, p) = model.predict(q);
            let augment = if !confident && p >= threshold {
                learned
            } else {
                rules
            };
            if !confident {
                r.unconfident += 1;
            }
            for (arm, got) in [("rules", rules), ("learned", learned), ("augment", augment)] {
                let ok = got == *want;
                *r.correct.get_mut(arm).expect("arm") += usize::from(ok);
                let e = r
                    .by_class
                    .get_mut(arm)
                    .expect("arm")
                    .get_mut(class_name(*want))
                    .expect("class");
                e.0 += usize::from(ok);
                e.1 += 1;
            }
            r.rows.push((
                q.clone(),
                class_name(*want).into(),
                class_name(rules).into(),
                class_name(learned).into(),
                class_name(augment).into(),
            ));
        }
    }
    r
}

/// The labelled router set (`class<TAB>query` lines; `#` comments).
pub fn parse_set(text: &str) -> Vec<(QueryClass, String)> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let (c, q) = l.split_once('\t')?;
            Some((class_of(c)?, q.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_learns_separable_shapes() {
        let ex: Vec<(QueryClass, String)> = [
            (QueryClass::Path, "src/main.rs"),
            (QueryClass::Path, "lib/util.py"),
            (QueryClass::Path, "a/b/c.go"),
            (QueryClass::Concept, "how is the cache invalidated"),
            (QueryClass::Concept, "where are retries configured"),
            (QueryClass::Concept, "how does login work"),
        ]
        .into_iter()
        .map(|(c, q)| (c, q.to_string()))
        .collect();
        let m = Classifier::train(&ex, &Train::default());
        assert_eq!(m.predict("pkg/server/handler.ts").0, QueryClass::Path);
        assert_eq!(m.predict("how are sessions stored").0, QueryClass::Concept);
    }
}
