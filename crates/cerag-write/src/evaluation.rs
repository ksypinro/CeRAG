//! The edit-interface evaluation (EVAL-079, CHG-090): edit success per model and per edit format,
//! on a fixed set of edits.
//!
//! Each case is a small file, an instruction and the exact expected result. For each format the
//! model gets the file (with anchors, for the anchored format) and answers in that format. Its
//! answer is parsed, applied with [`crate::edit::apply`] in a scratch directory, and scored:
//! `correct` (the file equals the expected text), `wrong` (applied, different), `rejected` (the
//! edit failed its checks) or `unparsable`.
//!
//! Models are anything that implements [`Chat`]. [`Scripted`] models stand in for live ones
//! (BP-42 runs offline): `careful` answers every format correctly; `drift` loses indentation in
//! exact replacements and miscounts diff line numbers, the two most common edit-format failures;
//! `stale` anchors to a version of the file read before a line was inserted above.

use crate::anchors;
use crate::edit::{self, Op};
pub use cerag_buildenv::synth::Chat;
use serde::Serialize;
use serde_json::Value;

/// An edit format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// Exact search-and-replace.
    Exact,
    /// Unified diff.
    Diff,
    /// Hash-anchored lines.
    Anchored,
}

impl Format {
    /// Every format.
    pub const ALL: [Format; 3] = [Format::Exact, Format::Diff, Format::Anchored];

    /// Name.
    pub fn name(self) -> &'static str {
        match self {
            Format::Exact => "exact",
            Format::Diff => "diff",
            Format::Anchored => "anchored",
        }
    }
}

/// A fixed edit.
#[derive(Debug, Clone)]
pub struct Case {
    /// Name.
    pub name: &'static str,
    /// File path.
    pub path: &'static str,
    /// The file before.
    pub original: &'static str,
    /// What to change.
    pub instruction: &'static str,
    /// The file after, exactly.
    pub expected: &'static str,
}

const CLAMP_PY: &str = "def clamp(x, lo, hi):\n    if x < lo:\n        return lo\n    if x > hi:\n        return hi\n    return x\n";
const TWINS_PY: &str = "def f(x):\n    if x > 0:\n        return x\n    return 0\n\n\ndef g(x):\n    if x > 0:\n        return x\n    return 0\n";
const CONFIG_PY: &str = "TIMEOUT = 30\nRETRIES = 3\nVERBOSE = False\n\n\ndef settings():\n    return {\"timeout\": TIMEOUT, \"retries\": RETRIES}\n";
const LIB_RS: &str = "pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\npub fn mean(xs: &[i64]) -> i64 {\n    xs.iter().sum::<i64>() / xs.len() as i64\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn adds() {\n        assert_eq!(add(2, 3), 5);\n    }\n}\n";
const APP_JS: &str = "function parsePort(s) {\n  const n = Number(s);\n  return n;\n}\n\nfunction greet(name) {\n  return 'hello ' + name;\n}\n\nmodule.exports = { parsePort, greet };\n";
const LOOP_PY: &str = "def total(items):\n    t = 0\n    for i in items:\n        t += i\n    return t\n\n\ndef count(items):\n    n = 0\n    for i in items:\n        n += 1\n    return n\n";

/// The fixed set: 15 edits over Python, Rust and JavaScript, including repeated text (where an
/// exact match needs more context), indentation-sensitive blocks, insertions and deletions.
pub fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "py-change-constant",
            path: "config.py",
            original: CONFIG_PY,
            instruction: "Change TIMEOUT from 30 to 60.",
            expected: "TIMEOUT = 60\nRETRIES = 3\nVERBOSE = False\n\n\ndef settings():\n    return {\"timeout\": TIMEOUT, \"retries\": RETRIES}\n",
        },
        Case {
            name: "py-delete-line",
            path: "config.py",
            original: CONFIG_PY,
            instruction: "Delete the VERBOSE setting.",
            expected: "TIMEOUT = 30\nRETRIES = 3\n\n\ndef settings():\n    return {\"timeout\": TIMEOUT, \"retries\": RETRIES}\n",
        },
        Case {
            name: "py-add-guard",
            path: "clamp.py",
            original: CLAMP_PY,
            instruction: "At the start of clamp, raise ValueError(\"lo > hi\") when lo > hi.",
            expected: "def clamp(x, lo, hi):\n    if lo > hi:\n        raise ValueError(\"lo > hi\")\n    if x < lo:\n        return lo\n    if x > hi:\n        return hi\n    return x\n",
        },
        Case {
            name: "py-indented-block",
            path: "clamp.py",
            original: CLAMP_PY,
            instruction: "Make clamp return hi - 1 instead of hi when x > hi.",
            expected: "def clamp(x, lo, hi):\n    if x < lo:\n        return lo\n    if x > hi:\n        return hi - 1\n    return x\n",
        },
        Case {
            name: "py-repeated-text",
            path: "twins.py",
            original: TWINS_PY,
            instruction: "In g only, return -1 instead of 0 at the end.",
            expected: "def f(x):\n    if x > 0:\n        return x\n    return 0\n\n\ndef g(x):\n    if x > 0:\n        return x\n    return -1\n",
        },
        Case {
            name: "py-repeated-block",
            path: "twins.py",
            original: TWINS_PY,
            instruction: "In f only, change the condition to x >= 0.",
            expected: "def f(x):\n    if x >= 0:\n        return x\n    return 0\n\n\ndef g(x):\n    if x > 0:\n        return x\n    return 0\n",
        },
        Case {
            name: "py-append-function",
            path: "clamp.py",
            original: CLAMP_PY,
            instruction: "Add a function unit() that returns clamp(0.5, 0, 1), after clamp, separated by two blank lines.",
            expected: "def clamp(x, lo, hi):\n    if x < lo:\n        return lo\n    if x > hi:\n        return hi\n    return x\n\n\ndef unit():\n    return clamp(0.5, 0, 1)\n",
        },
        Case {
            name: "py-insert-top",
            path: "config.py",
            original: CONFIG_PY,
            instruction: "Add `import os` as the first line, followed by a blank line.",
            expected: "import os\n\nTIMEOUT = 30\nRETRIES = 3\nVERBOSE = False\n\n\ndef settings():\n    return {\"timeout\": TIMEOUT, \"retries\": RETRIES}\n",
        },
        Case {
            name: "py-loop-body",
            path: "loops.py",
            original: LOOP_PY,
            instruction: "In count, only count truthy items: put `n += 1` under `if i:`.",
            expected: "def total(items):\n    t = 0\n    for i in items:\n        t += i\n    return t\n\n\ndef count(items):\n    n = 0\n    for i in items:\n        if i:\n            n += 1\n    return n\n",
        },
        Case {
            name: "rs-guard-empty",
            path: "lib.rs",
            original: LIB_RS,
            instruction: "In mean, return 0 when xs is empty.",
            expected: "pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\npub fn mean(xs: &[i64]) -> i64 {\n    if xs.is_empty() {\n        return 0;\n    }\n    xs.iter().sum::<i64>() / xs.len() as i64\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn adds() {\n        assert_eq!(add(2, 3), 5);\n    }\n}\n",
        },
        Case {
            name: "rs-add-test",
            path: "lib.rs",
            original: LIB_RS,
            instruction: "Add a test `means` asserting mean(&[2, 4]) == 3, after the adds test.",
            expected: "pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\npub fn mean(xs: &[i64]) -> i64 {\n    xs.iter().sum::<i64>() / xs.len() as i64\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn adds() {\n        assert_eq!(add(2, 3), 5);\n    }\n\n    #[test]\n    fn means() {\n        assert_eq!(mean(&[2, 4]), 3);\n    }\n}\n",
        },
        Case {
            name: "rs-signature",
            path: "lib.rs",
            original: LIB_RS,
            instruction: "Make add take and return i128.",
            expected: "pub fn add(a: i128, b: i128) -> i128 {\n    a + b\n}\n\npub fn mean(xs: &[i64]) -> i64 {\n    xs.iter().sum::<i64>() / xs.len() as i64\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn adds() {\n        assert_eq!(add(2, 3), 5);\n    }\n}\n",
        },
        Case {
            name: "js-validate",
            path: "app.js",
            original: APP_JS,
            instruction: "In parsePort, throw new RangeError('bad port') unless n is an integer from 1 to 65535.",
            expected: "function parsePort(s) {\n  const n = Number(s);\n  if (!Number.isInteger(n) || n < 1 || n > 65535) throw new RangeError('bad port');\n  return n;\n}\n\nfunction greet(name) {\n  return 'hello ' + name;\n}\n\nmodule.exports = { parsePort, greet };\n",
        },
        Case {
            name: "js-template",
            path: "app.js",
            original: APP_JS,
            instruction: "In greet, use a template literal: `hello ${name}`.",
            expected: "function parsePort(s) {\n  const n = Number(s);\n  return n;\n}\n\nfunction greet(name) {\n  return `hello ${name}`;\n}\n\nmodule.exports = { parsePort, greet };\n",
        },
        Case {
            name: "js-exports",
            path: "app.js",
            original: APP_JS,
            instruction: "Export only parsePort.",
            expected: "function parsePort(s) {\n  const n = Number(s);\n  return n;\n}\n\nfunction greet(name) {\n  return 'hello ' + name;\n}\n\nmodule.exports = { parsePort };\n",
        },
    ]
}

/// The prompt for a case in a format.
pub fn prompt(c: &Case, f: Format) -> String {
    let (shown, how) = match f {
        Format::Exact => (
            c.original.to_string(),
            "Answer with JSON only: {\"old\": \"<text that occurs exactly once in the file>\", \"new\": \"<replacement>\"}. `old` must match the file exactly, including indentation and newlines.",
        ),
        Format::Diff => (
            c.original.to_string(),
            "Answer with a unified diff only, in a ```diff block, with `--- a/PATH` and `+++ b/PATH` headers. It is applied exactly: correct line numbers and context, no fuzz.",
        ),
        Format::Anchored => (
            anchors::render(c.original, 1, None),
            "Each line is shown as LINE#HASH|content. Answer with JSON only: {\"anchor\": \"<LINE#HASH of the first line to replace>\", \"end\": \"<LINE#HASH of the last line>\", \"new\": \"<replacement lines>\"}, or {\"insert_after\": \"<LINE#HASH, or 0 for the top>\", \"new\": \"<lines>\"}.",
        ),
    };
    format!(
        "CASE: {}\nFORMAT: {}\nEdit the file `{}`. {}\n{}\n\nFILE:\n{}",
        c.name,
        f.name(),
        c.path,
        c.instruction,
        how,
        shown
    )
}

fn json_in(reply: &str) -> Option<Value> {
    let s = reply.find('{')?;
    let e = reply.rfind('}')?;
    serde_json::from_str(&reply[s..=e]).ok()
}

/// Parses a model's answer into operations.
pub fn parse_reply(f: Format, path: &str, reply: &str) -> Result<Vec<Op>, String> {
    match f {
        Format::Exact => {
            let v = json_in(reply).ok_or("no JSON object")?;
            let g = |k: &str| v[k].as_str().map(String::from).ok_or(format!("no `{k}`"));
            Ok(vec![Op::Replace {
                path: path.into(),
                old: g("old")?,
                new: g("new")?,
            }])
        }
        Format::Diff => {
            let body = match reply.find("```") {
                Some(i) => {
                    let rest = &reply[i + 3..];
                    let rest = rest.split_once('\n').map_or(rest, |x| x.1);
                    rest.split("```").next().unwrap_or(rest)
                }
                None => reply,
            };
            if !body.contains("--- ") {
                return Err("no diff headers".into());
            }
            Ok(vec![Op::Diff {
                patch: body.to_string(),
            }])
        }
        Format::Anchored => {
            let v = json_in(reply).ok_or("no JSON object")?;
            let new = v["new"].as_str().ok_or("no `new`")?.to_string();
            if let Some(a) = v["insert_after"].as_str() {
                return Ok(vec![Op::InsertAfter {
                    path: path.into(),
                    anchor: a.into(),
                    new,
                }]);
            }
            let anchor = v["anchor"].as_str().ok_or("no `anchor`")?.to_string();
            Ok(vec![Op::Anchored {
                path: path.into(),
                anchor,
                end: v["end"].as_str().map(String::from),
                new,
            }])
        }
    }
}

/// One attempt's outcome.
#[derive(Debug, Clone, Serialize)]
pub struct Attempt {
    /// Case.
    pub case: String,
    /// Format.
    pub format: Format,
    /// `correct`, `wrong`, `rejected` or `unparsable`.
    pub outcome: String,
    /// The edit error's kind or the parse error.
    pub detail: Option<String>,
}

/// Runs every case in every format with a model.
pub fn run(model: &mut dyn Chat, formats: &[Format]) -> Vec<Attempt> {
    let mut out = Vec::new();
    for c in cases() {
        for f in formats {
            let a = |outcome: &str, detail: Option<String>| Attempt {
                case: c.name.into(),
                format: *f,
                outcome: outcome.into(),
                detail,
            };
            let reply = match model.complete(&prompt(&c, *f)) {
                Ok(r) => r,
                Err(e) => {
                    out.push(a("unparsable", Some(format!("model error: {e}"))));
                    continue;
                }
            };
            let ops = match parse_reply(*f, c.path, &reply) {
                Ok(o) => o,
                Err(e) => {
                    out.push(a("unparsable", Some(e)));
                    continue;
                }
            };
            let Ok(dir) = tempdir() else {
                out.push(a("unparsable", Some("no scratch directory".into())));
                continue;
            };
            let _ = std::fs::write(dir.join(c.path), c.original);
            let r = edit::apply(&dir, &ops);
            let got = std::fs::read_to_string(dir.join(c.path)).unwrap_or_default();
            let _ = std::fs::remove_dir_all(&dir);
            out.push(match r {
                Ok(_) if got == c.expected => a("correct", None),
                Ok(_) => a(
                    "wrong",
                    Some("applied, but the file differs from the expected result".into()),
                ),
                Err(e) => a("rejected", Some(e.kind)),
            });
        }
    }
    out
}

fn tempdir() -> std::io::Result<std::path::PathBuf> {
    let d = std::env::temp_dir().join(format!(
        "cerag-edit-eval-{}-{}",
        std::process::id(),
        blake3::hash(format!("{:?}", std::time::Instant::now()).as_bytes())
            .to_hex()
            .get(..10)
            .unwrap_or("x")
    ));
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

/// Success per format.
#[derive(Debug, Clone, Serialize)]
pub struct Score {
    /// Model.
    pub model: String,
    /// Format.
    pub format: Format,
    /// Attempts.
    pub attempts: usize,
    /// Correct.
    pub correct: usize,
    /// Rejected by the edit checks (a safe failure).
    pub rejected: usize,
    /// Applied but wrong (an unsafe failure).
    pub wrong: usize,
    /// Unparsable.
    pub unparsable: usize,
    /// `correct / attempts`.
    pub success: f64,
}

/// Scores attempts per format.
pub fn score(model: &str, attempts: &[Attempt]) -> Vec<Score> {
    Format::ALL
        .iter()
        .filter_map(|f| {
            let xs: Vec<&Attempt> = attempts.iter().filter(|a| a.format == *f).collect();
            if xs.is_empty() {
                return None;
            }
            let n = |o: &str| xs.iter().filter(|a| a.outcome == o).count();
            Some(Score {
                model: model.into(),
                format: *f,
                attempts: xs.len(),
                correct: n("correct"),
                rejected: n("rejected"),
                wrong: n("wrong"),
                unparsable: n("unparsable"),
                success: n("correct") as f64 / xs.len() as f64,
            })
        })
        .collect()
}

/// The best format for a model: highest success, then fewest wrong applications (CHG-090).
pub fn best(scores: &[Score]) -> Option<Format> {
    scores
        .iter()
        .max_by(|a, b| a.success.total_cmp(&b.success).then(b.wrong.cmp(&a.wrong)))
        .map(|s| s.format)
}

/// The smallest region that differs: (first changed line index, old lines, new lines).
fn hunk(original: &str, expected: &str) -> (usize, Vec<String>, Vec<String>) {
    let a: Vec<&str> = anchors::lines(original);
    let b: Vec<&str> = anchors::lines(expected);
    let p = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let s = a[p..]
        .iter()
        .rev()
        .zip(b[p..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (
        p,
        a[p..a.len() - s].iter().map(|x| x.to_string()).collect(),
        b[p..b.len() - s].iter().map(|x| x.to_string()).collect(),
    )
}

/// A scripted model's behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behaviour {
    /// Answers correctly in every format.
    Careful,
    /// Loses indentation in exact replacements; numbers diff hunks one line late.
    Drift,
    /// Anchors to a copy of the file read before a line was inserted above.
    Stale,
}

/// A scripted model: answers from the case's expected result, with a [`Behaviour`].
#[derive(Debug, Clone)]
pub struct Scripted(pub Behaviour);

impl Scripted {
    /// Its name for reports.
    pub fn name(&self) -> String {
        format!(
            "scripted:{}",
            match self.0 {
                Behaviour::Careful => "careful",
                Behaviour::Drift => "drift",
                Behaviour::Stale => "stale",
            }
        )
    }
}

impl Chat for Scripted {
    fn complete(&mut self, prompt: &str) -> Result<String, String> {
        let name = prompt
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("CASE: "))
            .ok_or("no case")?;
        let fmt = prompt
            .lines()
            .nth(1)
            .and_then(|l| l.strip_prefix("FORMAT: "))
            .ok_or("no format")?;
        let c = cases()
            .into_iter()
            .find(|c| c.name == name)
            .ok_or("unknown case")?;
        let (p, old, new) = hunk(c.original, c.expected);
        let lines: Vec<&str> = anchors::lines(c.original);
        let join = |v: &[String]| {
            if v.is_empty() {
                String::new()
            } else {
                format!("{}\n", v.join("\n"))
            }
        };
        Ok(match fmt {
            "exact" => {
                // Grow the context until the old text occurs once.
                let (mut lo, mut hi) = (p, p + old.len());
                if lo == hi && lo > 0 {
                    lo -= 1;
                }
                loop {
                    let cand = join(&lines[lo..hi].iter().map(|x| x.to_string()).collect::<Vec<_>>());
                    if c.original.matches(&cand).count() == 1 || (lo == 0 && hi == lines.len()) {
                        break;
                    }
                    if lo > 0 {
                        lo -= 1;
                    } else {
                        hi += 1;
                    }
                }
                let o: Vec<String> = lines[lo..hi].iter().map(|x| x.to_string()).collect();
                let n: Vec<String> = lines[lo..p]
                    .iter()
                    .map(|x| x.to_string())
                    .chain(new.iter().cloned())
                    .chain(lines[p + old.len()..hi].iter().map(|x| x.to_string()))
                    .collect();
                let (mut os, ns) = (join(&o), join(&n));
                if self.0 == Behaviour::Drift {
                    os = o
                        .iter()
                        .map(|l| l.trim_start().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                        + "\n";
                }
                serde_json::json!({"old": os, "new": ns}).to_string()
            }
            "diff" => {
                let start = p.saturating_sub(1);
                let end = (p + old.len() + 1).min(lines.len());
                let mut body = String::new();
                for l in &lines[start..p] {
                    body.push_str(&format!(" {l}\n"));
                }
                for l in &old {
                    body.push_str(&format!("-{l}\n"));
                }
                for l in &new {
                    body.push_str(&format!("+{l}\n"));
                }
                for l in &lines[p + old.len()..end] {
                    body.push_str(&format!(" {l}\n"));
                }
                let oc = end - start;
                let nc = oc - old.len() + new.len();
                let shift = usize::from(self.0 == Behaviour::Drift);
                format!(
                    "```diff\n--- a/{0}\n+++ b/{0}\n@@ -{1},{2} +{1},{3} @@\n{body}```\n",
                    c.path,
                    start + 1 + shift,
                    oc,
                    nc
                )
            }
            _ => {
                let mut view: Vec<String> = lines.iter().map(|x| x.to_string()).collect();
                let mut off = 0;
                if self.0 == Behaviour::Stale {
                    // The model read the file before a line was added at the top.
                    view.insert(0, "# header".into());
                    off = 1;
                }
                let a = |i: usize| format!("{}#{}", i + 1 + off, anchors::hash(&view[i + off]));
                if old.is_empty() {
                    let after = if p == 0 { "0".to_string() } else { a(p - 1) };
                    serde_json::json!({"insert_after": after, "new": join(&new)}).to_string()
                } else {
                    serde_json::json!({"anchor": a(p), "end": a(p + old.len() - 1), "new": join(&new)})
                        .to_string()
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_case_is_well_formed() {
        for c in cases() {
            assert_ne!(c.original, c.expected, "{}", c.name);
            for t in [c.original, c.expected] {
                if let Some(e) = cerag_verify::tamper::parses(c.path, t) {
                    assert!(e.is_empty(), "{} does not parse: {e:?}", c.name);
                }
            }
        }
        assert_eq!(cases().len(), 15);
    }

    #[test]
    fn the_harness_tells_formats_and_behaviours_apart() {
        let careful = run(&mut Scripted(Behaviour::Careful), &Format::ALL);
        let s = score("careful", &careful);
        assert!(s.iter().all(|x| x.correct == x.attempts), "{s:?} {careful:?}");
        let drift = score("drift", &run(&mut Scripted(Behaviour::Drift), &Format::ALL));
        let by = |s: &[Score], f: Format| s.iter().find(|x| x.format == f).unwrap().clone();
        assert_eq!(
            by(&drift, Format::Diff).correct,
            0,
            "every off-by-one hunk is rejected, never shifted"
        );
        assert_eq!(by(&drift, Format::Diff).wrong, 0);
        assert_eq!(by(&drift, Format::Anchored).correct, 15);
        // Lost indentation is refused, never applied wrongly; unindented lines still apply.
        assert!(
            by(&drift, Format::Exact).correct < 15 && by(&drift, Format::Exact).wrong == 0,
            "{drift:?}"
        );
        assert_eq!(best(&drift), Some(Format::Anchored));
        let stale_runs = run(&mut Scripted(Behaviour::Stale), &Format::ALL);
        let stale = score("stale", &stale_runs);
        let st = by(&stale, Format::Anchored);
        assert_eq!(
            st.wrong, 0,
            "stale anchors are rejected outright, never applied: {stale:?}"
        );
        // Only an insertion at the top (`0`) names no line, so staleness cannot affect it.
        let ok: Vec<&str> = stale_runs
            .iter()
            .filter(|a| a.format == Format::Anchored && a.outcome == "correct")
            .map(|a| a.case.as_str())
            .collect();
        assert_eq!(ok, ["py-insert-top"]);
        assert_eq!(st.rejected, 14);
    }
}
