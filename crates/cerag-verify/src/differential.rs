//! Differential behaviour testing (VER-100, EVAL-074): generated calls to the functions of the
//! changed Python modules, run on two trees in the sandbox, outputs compared.
//!
//! The harness imports a module by path and calls each top-level function with inputs drawn from a
//! small pool (numbers around the boundaries, strings, lists, `None`): 60 combinations per function,
//! sampled with a fixed seed and a one-second alarm per call. Results are `repr`s, or
//! `raise:<Exception>`. Both trees see the same inputs, so outputs can be compared one to one.
//!
//! Only Python is supported; other languages report differential testing as not run.

use crate::runner::Runner;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

const HARNESS: &str = r#"import importlib.util, inspect, itertools, json, signal, sys, os
sys.path.insert(0, os.getcwd())
path, names = sys.argv[1], sys.argv[2].split(',') if len(sys.argv) > 2 and sys.argv[2] else []
spec = importlib.util.spec_from_file_location('cerag_diff_target', path)
mod = importlib.util.module_from_spec(spec)
out = {}
try:
    spec.loader.exec_module(mod)
except BaseException as e:
    print('CERAG-DIFF-BEGIN'); print(json.dumps({'__import__': [['', 'raise:' + type(e).__name__]]})); print('CERAG-DIFF-END'); sys.exit(0)
POOL = [0, 1, -1, 2, 3, 7, -5, 100, 0.5, '', 'a', 'abc', '../etc', [], [1, 2, 3], [3, 1, 2], [0, -2, 5], None, True]
import random
def alarm(*_):
    raise TimeoutError()
signal.signal(signal.SIGALRM, alarm)
fns = [(n, f) for n, f in vars(mod).items() if inspect.isfunction(f) and f.__module__ == mod.__name__ and not n.startswith('_')]
for n, f in sorted(fns):
    if names and n not in names:
        continue
    try:
        params = [p for p in inspect.signature(f).parameters.values() if p.kind in (p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD) and p.default is p.empty]
    except (TypeError, ValueError):
        continue
    if len(params) > 3:
        continue
    rows = []
    combos = list(itertools.product(range(len(POOL)), repeat=len(params)))
    random.Random(0).shuffle(combos)
    for idx in sorted(combos[:60]):
        args = tuple(POOL[i] for i in idx)
        signal.alarm(1)
        try:
            r = 'ok:' + repr(f(*[list(a) if isinstance(a, list) else a for a in args]))[:200]
        except BaseException as e:
            r = 'raise:' + type(e).__name__
        finally:
            signal.alarm(0)
        rows.append([repr(args)[:200], r])
    out[n] = rows
print('CERAG-DIFF-BEGIN'); print(json.dumps(out)); print('CERAG-DIFF-END')"#;

/// Results: function to (input, output) pairs.
pub type Results = BTreeMap<String, Vec<(String, String)>>;

/// A behavioural difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Difference {
    /// Module path.
    pub module: String,
    /// Function.
    pub function: String,
    /// Input.
    pub input: String,
    /// Output on the first tree.
    pub before: String,
    /// Output on the second tree.
    pub after: String,
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Runs the harness for a module in a tree. `functions` empty means every public function.
pub fn run(
    runner: &mut dyn Runner,
    tree: &Path,
    module: &str,
    functions: &[String],
) -> Result<Results, String> {
    let script = format!(
        "python3 -c {} {} {}",
        quote(HARNESS),
        quote(module),
        quote(&functions.join(","))
    );
    let out = runner.run(tree, &script)?;
    let text = &out.text;
    let s = text.find("CERAG-DIFF-BEGIN").ok_or_else(|| {
        format!(
            "harness produced no results: {}",
            text.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
        )
    })? + "CERAG-DIFF-BEGIN".len();
    let e = text[s..]
        .find("CERAG-DIFF-END")
        .map(|i| s + i)
        .unwrap_or(text.len());
    let v: serde_json::Value = serde_json::from_str(text[s..e].trim()).map_err(|e| e.to_string())?;
    Ok(v.as_object()
        .map(|o| {
            o.iter()
                .map(|(k, rows)| {
                    (
                        k.clone(),
                        rows.as_array()
                            .into_iter()
                            .flatten()
                            .map(|r| {
                                (
                                    r[0].as_str().unwrap_or("").to_string(),
                                    r[1].as_str().unwrap_or("").to_string(),
                                )
                            })
                            .collect(),
                    )
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Differences between two result sets, for functions present in both.
pub fn compare(module: &str, a: &Results, b: &Results) -> Vec<Difference> {
    let mut out = Vec::new();
    for (f, rows) in a {
        let Some(other) = b.get(f) else { continue };
        for ((input, x), (_, y)) in rows.iter().zip(other) {
            if x != y {
                out.push(Difference {
                    module: module.into(),
                    function: f.clone(),
                    input: input.clone(),
                    before: x.clone(),
                    after: y.clone(),
                });
            }
        }
    }
    out
}

/// Python modules changed by a patch (non-test files).
pub fn changed_modules(patch: &crate::patch::Patch) -> Vec<String> {
    patch
        .files
        .iter()
        .filter(|c| {
            c.status != crate::patch::Status::Deleted
                && c.path().ends_with(".py")
                && !crate::patch::is_test_path(c.path())
                && !c.path().ends_with("setup.py")
        })
        .map(|c| c.path().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::HostRunner;

    #[test]
    fn differences_between_trees_are_found() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(
            a.path().join("m.py"),
            "def clamp(x, lo, hi):\n    return max(lo, min(x, hi))\n\ndef same(x):\n    return x\n",
        )
        .unwrap();
        std::fs::write(b.path().join("m.py"), "def clamp(x, lo, hi):\n    if x < lo:\n        return lo\n    return min(x, hi)\n\ndef same(x):\n    return x\n").unwrap();
        let ra = run(&mut HostRunner, a.path(), "m.py", &[]).unwrap();
        let rb = run(&mut HostRunner, b.path(), "m.py", &[]).unwrap();
        assert_eq!(ra["clamp"].len(), 60);
        let d = compare("m.py", &ra, &rb);
        assert!(!d.is_empty(), "lo > hi behaves differently");
        assert!(d.iter().all(|x| x.function == "clamp"));
        let same = compare("m.py", &ra, &ra);
        assert!(same.is_empty());
    }
}
