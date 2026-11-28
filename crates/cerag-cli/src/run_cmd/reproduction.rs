//! Defect reproduction using a named test action in a disposable base tree.

use super::{Effect, artifact, data, document, run_effect, string_error, workspace};
use cerag_agent::{budget::Usage, record::Journal, run::State};
use cerag_buildenv::tests_output::{Outcome, per_test};
use cerag_verify::{patch, tamper, trees};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "kind", deny_unknown_fields, rename_all = "snake_case")]
enum Reproduction {
    Test {
        file: String,
        test: String,
        expected_failure: String,
        test_patch: Option<String>,
    },
    Unavailable {
        reason: String,
    },
}

pub(super) fn reproduce(log: &mut Journal, args: Value) -> Result<Value, String> {
    if !super::cfg(log)?.defect
        || log.run().state() != State::Edit
        || log.run().candidate().is_some()
        || document(log, "reproduction").is_ok()
    {
        return Err("reproduction is required once on the base before editing a defect".into());
    }
    let request: Reproduction = data(args.clone())?;
    let execution = super::execution_available(log)?;
    let execute = execution && matches!(request, Reproduction::Test { .. });
    run_effect(
        log,
        "reproduction",
        &args,
        Usage::new(),
        execute,
        |log, writer| {
            let meta = workspace(log, writer)?;
            if !writer.workspaces.diff(&meta)?.is_empty() {
                return Err("reproduction requires an unchanged managed workspace".into());
            }
            let payload = match request {
                Reproduction::Unavailable { reason } if !execution && !reason.trim().is_empty() => {
                    json!({"base":meta.base,"status":"unavailable","reason":reason,
                    "controller_evidence":"no validated executable recipe for the pinned base"})
                }
                Reproduction::Unavailable { .. } => {
                    return Err("run a targeted test when the base recipe is validated".into());
                }
                Reproduction::Test {
                    file,
                    test,
                    expected_failure,
                    test_patch,
                } => {
                    if test.trim().is_empty()
                        || expected_failure.trim().is_empty()
                        || cerag_git::check_path(&file).is_err()
                        || !patch::is_test_path(&file)
                    {
                        return Err(
                            "give a discovered test path, exact runner test ID and a failure excerpt".into(),
                        );
                    }
                    let text = test_patch.as_deref().unwrap_or("");
                    let parsed = patch::parse(text);
                    if test_patch.is_some() {
                        let plan = data(document(log, "plan")?)?;
                        let [change] = parsed.files.as_slice() else {
                            return Err("a reproduction patch may add tests in one planned file".into());
                        };
                        if !super::planning::test_planned(&plan, &file, true)
                            || change.new_path.as_deref() != Some(&file)
                            || change.old_path.as_deref().is_some_and(|old| old != file)
                            || change.binary
                            || !change.removed.is_empty()
                            || change.new_mode.as_deref().is_some_and(|mode| mode != "100644")
                        {
                            return Err(
                                "a reproduction patch may only add lines to one regular planned test file"
                                    .into(),
                            );
                        }
                    }
                    let scratch = tempfile::tempdir_in(log.dir()).map_err(string_error)?;
                    let mut trees = trees::Trees::new(&meta.repo, &meta.base, scratch.path(), text, parsed)?;
                    let mut tree = meta.clone();
                    tree.dir = trees.make(trees::Variant::NewTestsOnBase)?;
                    let file_path = tree.dir.join(&file);
                    let expected_path = tree.dir.canonicalize().map_err(string_error)?.join(&file);
                    if file_path.canonicalize().ok().as_ref() != Some(&expected_path) || !file_path.is_file()
                    {
                        return Err(
                            "reproduction test is missing or is not a regular file in the base test tree"
                                .into(),
                        );
                    }
                    let contents = std::fs::read_to_string(file_path).map_err(string_error)?;
                    let names_test = |contents: &str| {
                        tamper::test_names(&file, contents).iter().any(|name| {
                            test == *name || test.rsplit([':', '.']).next() == Some(name.as_str())
                        })
                    };
                    if !names_test(&contents) {
                        return Err("the named test does not exist in the reproduction file".into());
                    }
                    if test_patch.is_some() && trees.base_text(&file).as_deref().is_some_and(names_test) {
                        return Err("a reproduction patch cannot alter a test already on the base".into());
                    }
                    if !execution {
                        return Err(
                            "the base has no validated build. Record why reproduction is unavailable".into(),
                        );
                    }
                    let run = writer
                        .run_managed_tests(&tree, std::slice::from_ref(&file))
                        .map_err(|e| e.message)?;
                    if let Some(run) = run {
                        if !observed_failure(&run, &test, &expected_failure) {
                            return Err(
                                "the named test did not fail on the base with the expected diagnostic".into(),
                            );
                        }
                        json!({"base":meta.base,"status":"observed_failure","file":file,"test":test,
                        "expected_failure":expected_failure,"code":run["code"],"excerpt":run["result"]["excerpt"],
                        "test_patch_hash":test_patch.map(|p| blake3::hash(p.as_bytes()).to_hex().to_string())})
                    } else {
                        json!({"base":meta.base,"status":"unavailable","file":file,"test":test,
                        "reason":"the validated base recipe has no test action"})
                    }
                }
            };
            Ok(Effect {
                events: vec![artifact(log, "reproduction", &payload)?],
                value: payload,
            })
        },
    )
}

fn observed_failure(run: &Value, test: &str, expected: &str) -> bool {
    let output = run["result"]["output"].as_str().unwrap_or_default();
    run["code"] == 1
        && run["killed"] == false
        && output.contains(expected)
        && per_test(output)
            .iter()
            .any(|(id, outcome)| id == test && matches!(outcome, Outcome::Failed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_verify::{
        corpus::{Lang, fixture},
        runner::HostRunner,
    };

    #[test]
    fn the_targeted_test_must_fail_with_the_named_diagnostic() {
        let checkout = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        fixture(Lang::Python, checkout.path());
        let mut writer = cerag_write::Session::new(home.path(), checkout.path(), Box::new(HostRunner));
        let base = cerag_git::Repo::open(checkout.path())
            .unwrap()
            .resolve("HEAD")
            .unwrap();
        let meta = writer.create_managed("ws-0123456789ab", &base).unwrap();
        let file = "tests/test_reproduction.py".to_owned();
        std::fs::write(
            meta.dir.join(&file),
            "import unittest\nfrom mathx import clamp\n\nclass T(unittest.TestCase):\n    def test_bounds(self):\n        self.assertEqual(clamp(0, 3, 2), -1, 'inverted bounds')\n",
        ).unwrap();
        let evidence = writer.run_managed_tests(&meta, &[file]).unwrap().unwrap();
        assert!(observed_failure(
            &evidence,
            "tests.test_reproduction.T.test_bounds",
            "inverted bounds"
        ));
        assert!(!observed_failure(
            &evidence,
            "tests.test_reproduction.T.test_bounds",
            "unrelated failure"
        ));
        assert!(!observed_failure(
            &evidence,
            "tests.test_reproduction.T.test_other",
            "inverted bounds"
        ));
    }
}
