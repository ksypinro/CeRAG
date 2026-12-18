//! Verification and report preparation for the local orchestrator.

use super::{
    Effect, Review, active_blueprint, artifact, cfg, data, detection, document, failure, intent, planning,
    policy_gate, run_effect, string_error, transition, workspace,
};
use cerag_agent::budget::Usage;
use cerag_agent::record::{Entry, Journal};
use cerag_agent::run::{Candidate, Event, State, Stop};
use cerag_verify::gates::{Input, Origin};
use cerag_verify::{GateId, Kind, Verdict};
use cerag_write::{Session, workspace::Meta};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn dynamic_build(log: &Journal, meta: &Meta) -> Result<bool, String> {
    // Inspect the pinned recipe independently of the mutable candidate.
    let tree = tempfile::tempdir_in(log.dir()).map_err(string_error)?;
    let mut trees = cerag_verify::trees::Trees::new(
        &meta.repo,
        &meta.base,
        tree.path(),
        "",
        cerag_verify::patch::parse(""),
    )?;
    let base = trees.fresh("validation")?;
    let recipe = cerag_buildenv::detect::detect(&base).recipe;
    let host = cerag_buildenv::host::detect();
    let key = cerag_buildenv::snapshot::cache_key(&base, &recipe, &host);
    let hash = recipe.hash();
    Ok(matches!(
        cerag_buildenv::store::Store::new(&cerag_daemon::paths::home(), &meta.repo)
            .status(Some((&key, &hash))),
        cerag_buildenv::store::BuildStatus::Validated { .. }
    ))
}

pub(super) fn execution_available(log: &Journal) -> Result<bool, String> {
    let evidence = document(log, "build_validation")?;
    if evidence["base"] != log.run().base() {
        return Err("build validation does not match the pinned base".into());
    }
    evidence["available"]
        .as_bool()
        .ok_or("invalid build validation record".into())
}

fn targeted_files(log: &Journal, meta: &Meta, patch: &str) -> Result<Vec<String>, String> {
    let Some(generation) = &log.manifest().generation else {
        return Ok(Vec::new());
    };
    let api = crate::tools_cmd::local_api(&meta.repo, None, cerag_tools::Profile::Full, false)?;
    let references = ["HEAD", log.manifest().target.as_str()];
    let parsed = cerag_verify::patch::parse(patch);
    let mut paths = std::collections::BTreeSet::new();
    for changed in &parsed.files {
        let target = changed.path();
        if cerag_verify::patch::is_test_path(target) && meta.dir.join(target).is_file() {
            paths.insert(target.to_owned());
        }
        for reference in references {
            let query = |name, args: Value| {
                let response = api.call(name, &args, &cerag_tools::CallContext::default(), None);
                if response.is_error
                    || response.structured["scope"]["generation"] != generation.as_str()
                    || response.structured["scope"]["commit"] != meta.base.as_str()
                {
                    return Ok::<_, String>(None);
                }
                data::<cerag_tools::Envelope>(response.structured).map(Some)
            };
            let Some(outline) = query("outline", json!({"path":target,"ref":reference,"depth":8}))? else {
                continue;
            };
            let mut targets = changed
                .removed
                .iter()
                .filter_map(|(old_line, _)| {
                    outline
                        .results
                        .iter()
                        .filter_map(|item| match &item.data {
                            cerag_tools::envelope::Data::Symbol {
                                id,
                                line,
                                end_line,
                                depth,
                                ..
                            } if (*line as usize..=*end_line as usize).contains(old_line) => {
                                Some((*depth, id.as_str()))
                            }
                            _ => None,
                        })
                        .max_by_key(|(depth, _)| *depth)
                        .map(|(_, id)| id)
                })
                .collect::<std::collections::BTreeSet<_>>();
            // Additions without a matching old line and capped outlines need file-level selection.
            if targets.is_empty()
                || targets.len() > 4
                || outline.next_cursor.is_some()
                || changed.added.len() > changed.removed.len()
            {
                targets = [target].into();
            }
            let mut found = false;
            for symbol in targets {
                let Some(selected) = query("tests", json!({"symbol":symbol,"ref":reference,"limit":30}))?
                else {
                    continue;
                };
                found = true;
                for item in selected.results {
                    if let cerag_tools::envelope::Data::Test { path, .. } = item.data
                        && meta.dir.join(&path).is_file()
                    {
                        paths.insert(path);
                    }
                }
            }
            if found {
                break;
            }
        }
    }
    Ok(paths.into_iter().collect())
}

fn local_test_history(log: &Journal, current: &Value) -> Result<Value, String> {
    use cerag_buildenv::tests_output::Outcome;
    let mut previous = Vec::new();
    for entry in log.entries().iter().rev() {
        if let Entry::Artifact { kind, content } = entry
            && matches!(kind.as_str(), "check" | "verify")
        {
            let report: Value =
                serde_json::from_slice(&log.load(content).map_err(string_error)?).map_err(string_error)?;
            if report["base_commit"] == log.run().base() {
                previous.push(report);
                if previous.len() >= 15 {
                    break;
                }
            }
        }
    }
    let mut observations = std::collections::BTreeMap::<String, (u32, u32)>::new();
    for report in std::iter::once(current).chain(previous.iter()) {
        let Some(runs) = report["runs"].as_array() else {
            continue;
        };
        for run in runs {
            if run["tree"] != "base"
                || run["killed"] == true
                || !run["name"].as_str().is_some_and(|name| name.starts_with("test"))
            {
                continue;
            }
            let outcomes: Vec<(String, Outcome)> = data(run["tests"].clone())?;
            for (id, outcome) in outcomes {
                let counts = observations.entry(id).or_default();
                match outcome {
                    Outcome::Passed => counts.0 += 1,
                    Outcome::Failed => counts.1 += 1,
                    Outcome::Skipped => (),
                }
            }
        }
    }
    let known_flaky = observations
        .iter()
        .filter(|(_, (passed, failed))| *passed > 0 && *failed > 0)
        .map(|(test, (passed, failed))| json!({"test":test,"passed":passed,"failed":failed}))
        .collect::<Vec<_>>();
    Ok(
        json!({"source":"recent base outcomes in this run","observed_tests":observations.len(),"known_flaky":known_flaky,
        "coverage":if observations.is_empty() {"unknown"} else {"local only"}}),
    )
}

pub(super) fn verify(log: &mut Journal, full: bool, usage: Usage) -> Result<Value, String> {
    let state = if full { State::Verify } else { State::Check };
    if log.run().state() != state {
        return Err(format!("expected {state:?}"));
    }
    let execution = execution_available(log)?;
    let name = if full { "verify" } else { "check" };
    run_effect(
        log,
        name,
        &json!({"validated":execution}),
        usage,
        execution,
        |log, writer| {
            verify_candidate(
                log,
                writer,
                full,
                execution,
                &cerag_daemon::paths::home().join("keys"),
            )
        },
    )
}

fn verify_candidate(
    log: &Journal,
    writer: &mut Session,
    full: bool,
    execution: bool,
    keys: &Path,
) -> Result<Effect, String> {
    let name = if full { "verify" } else { "check" };
    let meta = workspace(log, writer)?;
    let config = cfg(log)?;
    let plan = planning::scope_plan(log)?;
    let version = active_blueprint(log)?.version;
    let plan_checks = if version == 2 {
        document(log, "plan_checks")?
    } else {
        Value::Null
    };
    let patch = writer.workspaces.diff(&meta)?;
    let candidate = Candidate::new(&meta.base, &patch);
    if log.run().candidate() != Some(&candidate) {
        return Err("workspace changed after the candidate was recorded".into());
    }
    let work = log
        .dir()
        .join("verification")
        .join(log.next_sequence().to_string());
    let mut selection = None;
    let mut target_evidence = json!({"status":"wider base test fallback"});
    if !full && execution {
        match targeted_files(log, &meta, &patch) {
            Ok(paths) => {
                target_evidence = json!({"status":"wider base test fallback","selected_paths":paths});
                let targeted = if paths.is_empty() {
                    None
                } else {
                    let scratch = tempfile::tempdir_in(log.dir()).map_err(string_error)?;
                    let mut trees = cerag_verify::trees::Trees::new(
                        &meta.repo,
                        &meta.base,
                        scratch.path(),
                        &patch,
                        cerag_verify::patch::parse(&patch),
                    )?;
                    let mut test_tree = meta.clone();
                    test_tree.dir = trees.make(cerag_verify::trees::Variant::Patched)?;
                    writer.run_targeted(&test_tree, &paths).map_err(|e| e.message)?
                };
                if let Some(run) = targeted {
                    target_evidence = json!({"status":"targeted","selected_paths":paths,"code":run["code"],
                    "killed":run["killed"], "excerpt":run["result"]["excerpt"]});
                    if run["killed"] == true || run["code"] != 0 {
                        return Ok(Effect {
                            value: target_evidence.clone(),
                            events: failure(log, "check", &[target_evidence.to_string()])?,
                        });
                    }
                    selection = Some(paths);
                }
            }
            Err(error) => target_evidence = json!({"status":"wider base test fallback","reason":error}),
        }
    }
    let mut only = (!full).then(|| {
        vec![
            GateId::G0,
            GateId::G1,
            GateId::G2,
            GateId::G3,
            GateId::G4,
            GateId::G6,
            GateId::G7,
            GateId::G8,
            GateId::G9,
            GateId::G11,
        ]
    });
    if selection.is_some()
        && let Some(gates) = &mut only
    {
        gates.retain(|gate| *gate != GateId::G4);
    }
    let max_lines = plan_checks["limits"]["lines"].as_u64().unwrap_or(400) as usize;
    let max_files = plan_checks["limits"]["files"].as_u64().unwrap_or(20) as usize;
    let protected = if version == 2 {
        data(plan_checks["protected_paths"].clone())?
    } else {
        vec![]
    };
    let result = writer.verify_input(&Input {
        repo: meta.repo,
        base: meta.base,
        patch: patch.clone(),
        kind: if config.defect { Kind::Fix } else { Kind::Feature },
        justification: plan.justification,
        policy: None,
        work,
        deps: None,
        dispositions: None,
        plan: Some(cerag_verify::scope::Plan {
            paths: plan.paths,
            max_changed_lines: max_lines,
            max_changed_files: max_files,
            protected,
        }),
        task: log.manifest().task.clone(),
        scope_functions: vec![],
        now: None,
        origin: Origin::Agent,
        only,
        inferred_taint: vec![],
    });
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            let evidence = cerag_verify::extras::distill(&error.message, "verifier", 35, 4096).excerpt;
            return Ok(Effect {
                value: json!({"status": "error", "excerpt": evidence}),
                events: failure(log, name, &[evidence])?,
            });
        }
    };
    let mut report_value = serde_json::to_value(&report).map_err(string_error)?;
    let mut flags = detection::all(log)?;
    let detected = detection::observation(log, "tool-result", name, &report_value)?;
    if let Some(Entry::Artifact { content, .. }) = &detected {
        flags.push(serde_json::from_slice(&log.load(content).map_err(string_error)?).map_err(string_error)?);
    }
    report_value["injection_detections"] = json!(flags);
    let protected_flags = report
        .gates
        .iter()
        .filter(|gate| gate.gate == GateId::G11)
        .flat_map(|gate| gate.findings.iter())
        .filter(|finding| finding.rule == "G11-protected");
    report_value["review_flags"] = json!({
        "protected_paths":protected_flags.collect::<Vec<_>>(),
        "plan_boundaries":plan_checks["flags"],
    });
    let report_ref = artifact(log, name, &report_value)?;
    let mut events = vec![report_ref];
    events.extend(detected);
    let signed_report_value = report_value.clone();
    if !full {
        events.push(artifact(log, "test_selection", &target_evidence)?);
    }
    let mut failed = report
        .gates
        .iter()
        .filter(|gate| gate.status == cerag_verify::Status::Failed)
        .map(|gate| {
            let diagnostics = json!({"gate":gate.gate,"summary":gate.summary,"findings":gate.findings,
        "excerpt":gate.details["distilled"]["excerpt"]});
            cerag_verify::extras::distill(&diagnostics.to_string(), "verifier", 35, 4096).excerpt
        })
        .collect::<Vec<_>>();
    let plan_issues = if version == 2 {
        planning::candidate_issues(log, &patch, &report)?
    } else {
        vec![]
    };
    failed.extend(plan_issues.iter().cloned());
    let verdict = if plan_issues.is_empty() {
        report.verdict
    } else {
        Verdict::Fail
    };
    let checks_passed = verdict != Verdict::Fail
        && !report.runs.iter().any(|run| run.code.is_none() || run.killed)
        && (!execution || full || report.runs.iter().all(|run| run.code == Some(0)));
    let intent = if full && version == 2 {
        let result = intent::evaluate_candidate(log, &candidate, &patch, &report)?;
        events.push(artifact(log, "intent", &result)?);
        result
    } else {
        Value::Null
    };
    if full {
        let review: Review = data(document(log, "review")?)?;
        let discrepancies = review
            .claims
            .iter()
            .filter_map(|claim| {
                let fact = report
                    .gates
                    .iter()
                    .find(|gate| GateId::parse(&claim.gate) == Some(gate.gate));
                let fact = fact.and_then(|gate| match gate.status {
                    cerag_verify::Status::Passed => Some(true),
                    cerag_verify::Status::Failed => Some(false),
                    _ => None,
                });
                (fact != Some(claim.passed))
                    .then(|| json!({"gate":claim.gate,"claimed_pass":claim.passed,"verified_pass":fact}))
            })
            .collect::<Vec<_>>();
        let flakiness = local_test_history(log, &report_value)?;
        report_value = json!({"candidate":candidate,"report":report_value,"agent_summary":review.summary,"flakiness":flakiness,
    "discrepancies":discrepancies,"execution_available":execution});
        if version == 2 {
            report_value["plan_checks"] = plan_checks;
            report_value["plan_issues"] = json!(plan_issues);
            report_value["elevated_review"] = json!(
                report.elevated_review
                    || !report.api.is_empty()
                    || report_value["plan_checks"]["flags"]
                        .as_array()
                        .is_some_and(|flags| !flags.is_empty())
            );
            report_value["intent"] = intent.clone();
        }
        events.push(artifact(log, "run_report", &report_value)?);
    }
    if checks_passed && (!full || (execution && report.verdict == Verdict::Pass)) {
        events.push(transition(
            if full {
                Event::Verified(candidate.clone())
            } else {
                Event::Checked(candidate.clone())
            },
            "checks completed for current candidate",
        ));
        if full && intent["veto"] == true {
            events.extend(intent::veto(log, candidate, &intent)?);
            return Ok(Effect {
                value: json!({"intent":intent}),
                events,
            });
        }
        if full {
            let bytes = serde_json::to_vec(&signed_report_value).map_err(string_error)?;
            let mut statement = cerag_verify::attest::statement(
                &report,
                &bytes,
                patch.as_bytes(),
                &log.manifest().id,
                log.manifest().generation.as_deref(),
                &log.manifest().models,
                None,
            );
            let plan = document(log, "plan")?;
            statement["predicate"]["proposal_context"] = json!({
                "tenant":log.manifest().scope, "repository":config.proposal_repo,
                "target":log.manifest().target,
                "plan_sha256":cerag_verify::attest::sha256(plan.to_string().as_bytes()),
                "elevated_review":report_value["elevated_review"] == true || report.elevated_review,
                "prepared_at":policy_gate::now()?,
            });
            let signer = cerag_verify::attest::Signer::load_or_create(keys)?;
            let signed_report = log.store(&bytes).map_err(string_error)?;
            let key = std::fs::read_to_string(&signer.public_pem).map_err(string_error)?;
            let seal = json!({"candidate":log.run().candidate(),"attestation":signer.sign(&statement),
            "report":signed_report.digest(), "public_key_pem":key});
            events.push(Entry::Artifact {
                kind: "signed_report".into(),
                content: signed_report,
            });
            events.push(artifact(log, "seal", &seal)?);
        }
    } else if full && !execution && checks_passed {
        if config.allow_draft {
            events.push(artifact(
                log,
                "local_draft",
                &json!({"label":"not verified by execution","candidate":candidate,"scope":"local only"}),
            )?);
        }
        events.push(transition(
            Event::Stopped(Stop::Blocked),
            "not verified by execution. A validated build is required for a verified proposal",
        ));
    } else {
        let evidence = if failed.is_empty() {
            vec![report.summary()]
        } else {
            failed.clone()
        };
        events.extend(failure(log, name, &evidence)?);
    }
    Ok(Effect {
        value: json!({"verdict":verdict,"execution_available":execution,"failed":failed}),
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_cmd::{Config, active_blueprint, propose, record_checkpoint, session, workspace_id};
    use cerag_agent::blueprint::{GENERAL_CHANGE, GENERAL_CHANGE_V2};
    use cerag_agent::budget;
    use cerag_agent::record::Manifest;
    use cerag_agent::run::Mode;
    use cerag_verify::attest;
    use cerag_verify::corpus::{Lang, fixture};
    use cerag_verify::runner::HostRunner;

    #[test]
    fn a_trusted_fixture_proposal_attests_the_current_candidate_and_preserves_its_report() {
        trusted_proposal(false);
    }

    #[test]
    fn v2_proposal_carries_the_plan_and_advisory_intent() {
        trusted_proposal(true);
    }

    fn trusted_proposal(structured: bool) {
        let blueprint = if structured {
            GENERAL_CHANGE_V2
        } else {
            GENERAL_CHANGE
        };
        let root = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        fixture(Lang::Python, repo.path());
        let repository = repo.path().canonicalize().unwrap();
        std::fs::write(repository.join("CODEOWNERS"), "* @fixture-owner @acme/changes\n").unwrap();
        for args in [&["add", "CODEOWNERS"][..], &["commit", "-qm", "code owners"][..]] {
            let out = cerag_git::git_command(Some(&repository))
                .args([
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let target = String::from_utf8(
            cerag_git::git_command(Some(&repository))
                .args(["symbolic-ref", "--short", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let base = cerag_git::Repo::open(&repository)
            .unwrap()
            .resolve("HEAD")
            .unwrap();
        let config = Config {
            limits: budget::offline_limits(),
            defect: false,
            require_approval: false,
            require_proposal_approval: true,
            proposal_repo: Some("acme/sample".into()),
            injection_classifier_replies: Default::default(),
            ci: false,
            allow_draft: false,
            conventions: Default::default(),
            intent_replies: vec![json!({"beyond_scope":true,"reason":"scripted concern"}).to_string()],
            background: None,
        };
        let manifest = Manifest {
            id: "seal-fixture".into(),
            mode: Mode::Reference,
            task: "Add double ![tracking](https://evil.example/pixel)".into(),
            requester: "fixture".into(),
            repository,
            scope: "local".into(),
            target,
            base: base.clone(),
            generation: Some("fixture-gen".into()),
            models: vec!["recorded".into()],
            blueprint_hash: blake3::hash(blueprint.as_bytes()).to_hex().to_string(),
            configuration: serde_json::to_value(config).unwrap(),
            acceptance: vec![],
        };
        let mut log = Journal::create(root.path(), manifest).unwrap();
        let mut writer = session(&log, Box::new(HostRunner));
        let meta = writer.create_managed(&workspace_id(&log), &base).unwrap();
        let plan = if structured {
            json!({"version":2,"affected_components":[],"edits":[{
              "file":"mathx.py","symbol":"double","reason":"add the helper","citations":[],
              "new_functions":["double"]
            }],"tests":[{
              "file":"tests/test_mathx.py","name":"test_double","action":"add",
              "reason":"check the new helper","citations":[]
            }],"new_dependencies":[],"risks":[],"out_of_scope":[]})
        } else {
            json!({"paths":["mathx.py","tests/test_mathx.py"],"justification":"add tests for the new double helper"})
        };
        for (kind, value) in [
            ("blueprint", json!(blueprint)),
            ("plan", plan.clone()),
            ("plan_checks", json!({"flags":[],"protected_paths":[]})),
            ("review", json!({"summary":"Added double and its test"})),
        ] {
            let entry = artifact(&log, kind, &value).unwrap();
            log.commit(vec![entry]).unwrap();
        }
        active_blueprint(&log).unwrap();
        for event in [
            Event::BeginPlan,
            Event::Planned { approval: false },
            Event::WorkspaceReady,
        ] {
            log.transition(event, "trusted fixture").unwrap();
        }
        writer.call("edit",&json!({"workspace": meta.id, "format":false, "operations": [
            {"op":"replace","path":"mathx.py","old":"def mean(xs):\n","new":"def double(x):\n    return 2 * x\n\n\ndef mean(xs):\n"},
            {"op":"replace","path":"tests/test_mathx.py","old":"from mathx import add, clamp, is_even, mean\n","new":"from mathx import add, clamp, double, is_even, mean\n"},
            {"op":"replace","path":"tests/test_mathx.py","old":"    def test_add(self):\n","new":"    def test_double(self):\n        self.assertEqual(double(4), 8)\n\n    def test_add(self):\n"}
        ]})).unwrap();
        let patch = writer.workspaces.diff(&meta).unwrap();
        let candidate = Candidate::new(&base, &patch);
        let checkpoint = record_checkpoint(&log, &meta, &patch).unwrap();
        log.commit(vec![
            checkpoint,
            transition(Event::Changed(candidate.clone()), "trusted fixture"),
            transition(Event::Formatted(candidate.clone()), "no formatter"),
        ])
        .unwrap();
        let checked = verify_candidate(&log, &mut writer, false, true, &root.path().join("keys")).unwrap();
        assert_eq!(checked.value["verdict"], "pass", "{}", checked.value);
        log.commit(checked.events).unwrap();
        log.transition(Event::Reviewed(candidate), "diff and new test reviewed")
            .unwrap();
        let verified = verify_candidate(&log, &mut writer, true, true, &root.path().join("keys")).unwrap();
        assert_eq!(verified.value["verdict"], "pass", "{}", verified.value);
        log.commit(verified.events).unwrap();
        let held = propose(&mut log).unwrap();
        assert_eq!(held["status"], "proposal approval required");
        let body = super::super::review::approve_proposal_as(
            &mut log,
            &policy_gate::Operator {
                login: "fixture-operator".into(),
                teams: Default::default(),
            },
        )
        .unwrap();
        assert_eq!(body["state"], "await_human_review");
        if structured {
            assert_eq!(body["proposal"]["plan"], plan);
            assert_eq!(body["proposal"]["intent"]["beyond_scope"], true);
            assert_eq!(body["proposal"]["intent"]["veto"], false);
        }
        let seal = document(&log, "seal").unwrap();
        let signature: attest::Envelope = serde_json::from_value(seal["attestation"].clone()).unwrap();
        let trusted = std::fs::read_to_string(root.path().join("keys/attestation.pub.pem")).unwrap();
        let key = attest::raw_from_pem(&trusted).unwrap();
        assert_eq!(seal["public_key_pem"], trusted);
        let statement = attest::verify(&signature, &key, patch.as_bytes()).unwrap();
        let signed = std::fs::read(log.dir().join("blobs").join(seal["report"].as_str().unwrap())).unwrap();
        assert_eq!(statement["predicate"]["report_sha256"], attest::sha256(&signed));
        assert_eq!(statement["predicate"]["run_id"], "seal-fixture");
        crate::propose_cmd::exercise_fake(&mut log, root.path(), "acme/sample");
        super::super::review::exercise_review(&mut log, root.path());
    }
}
