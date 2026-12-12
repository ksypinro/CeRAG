# BP-51 write pilot and general availability

**Status on 2026-12-12.** Development work for the write pilot is complete and rehearsed offline. The pilot itself, its outcomes and the GA gate need repositories that opt in, reviewers and post-development budget (implementation plan, Section 1.5). Spending was $0. [Phase card](../../../implementation-plan.md#bp-51) · [GA readiness](../../ga-readiness.md)

## What BP-51 adds

| Deliverable | Requirement | Where |
|---|---|---|
| Owners' opt-in, allow-listed task categories, and open-draft limits per repository and per reviewer, enforced by the proposer before it pushes | REL-005, REL-030, REL-052 | `crates/cerag-cli/src/propose_cmd.rs`; [proposer policy](../../proposer-policy.md#write-pilot) |
| Outcome measurement with a human control: accepted change, retention from authorship records, reverts, guardrails, review-activity alarm, reason codes, external reference points | REL-033, REL-040 to REL-042, REL-045, REL-062 to REL-064 | `eval/src/cerag_eval/outcomes.py`; `python -m cerag_eval outcomes` |
| The stage 4 to 5 gate, against a pre-registered plan dated before the stage | REL-010, REL-050, REL-052, REL-065 | `outcomes.gate`; [plan](../../pilot/write-analysis-plan.md), [targets](../../pilot/write-plan.json) |
| Write-pilot guide and daily outcome review | REL-005 | [write-pilot.md](../../pilot/write-pilot.md) |
| Review workflow, reason codes and revert procedure | REL-030, REL-031, REL-033 | [review-workflow.md](../../pilot/review-workflow.md) |
| Incident runbooks: secret exposure, harmful change, cross-tenant disclosure, sandbox escape | REL-032 | [incident-runbooks.md](../../pilot/incident-runbooks.md) |
| What developers are told the write pilot records | REL-034 | [transparency notice](../../pilot/transparency-notice.md) |
| Documentation map and gate status | NFR-081, REL-010 | [ga-readiness.md](../../ga-readiness.md) |

## Offline rehearsal

**Proposer limits.** `propose_cmd::exercise_fake` publishes a verified proposal to a fake host, then checks that the pilot refuses, before anything is pushed or sent:

- a task category that is not allow-listed;
- a reviewer who already carries the per-reviewer limit of open agent drafts;
- a repository at its open-draft limit;
- a repository with no recorded opt-in.

Updating the proposal's own draft does not count against the limits, and a closed draft stops counting. `github_lists_open_agent_drafts_and_refuses_a_full_page` checks the GitHub listing against a scripted client: only `agent-authored` drafts count, teams count as `team:slug`, and a full page of 100 open pull requests refuses rather than undercounting.

**Outcomes.** `eval/tests/test_outcomes.py` builds a dated Git repository with squash merges, authorship notes, a later human edit, a revert and two human controls, and checks every measure by hand:

| Measure | Agent | Human |
|---|---|---|
| Accepted change | 1 of 3 decided (20% rewritten passes; 75% fails) | merge rate 2 of 2 |
| Retention at 30 days | 6 of 13 lines (two agent lines rewritten; one change reverted) | 12 of 14 lines |
| Retention at 90 days | pending on 2027-02-20 | pending |
| Revert rate within 30 days | 1 of 2 | 0 of 2 |
| Cost per accepted change | 6.00 USD | — |

An agent pull request in a category without human pull requests is reported and left out of the comparison. The gate fails while 90-day retention is not measurable, passes once it is, and fails on a plan dated after the first pull request, a missing engineering-security approval, a missing opt-in, an unknown reason code or an agent merge without an authorship record.

## Verification

```bash
export PATH=/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:$PATH CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0
cargo fmt --all -- --check
cargo clippy --offline --locked -p cerag-cli --all-targets -- -D warnings
cargo test --offline --locked -p cerag-cli
CERAG_EVAL_CACHE="$PWD/target/bp51/eval-cache" PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests
```

## Open

- **The write pilot itself (REL-005).** Opted-in repositories, reviewers and the stage 3 to 4 gate first: the penetration test, the red-team human campaign, the verifier false-block rate (18.6% in BP-41, against 2%) and engineering-security approval.
- **Outcomes against the human baseline (REL-040 to REL-045)** and the stage 4 to 5 gate need pilot data.
- **Bootstrap intervals** in the outcome report, as the plan specifies.
- **One-action revert (REL-031).** The revert procedure is written and was drilled in BP-50; a single command that opens the revert pull request linked to the run and adds the case to the evaluation set is not built.
- **External reference datasets (REL-062).** The report carries them when the plan lists them; none are selected yet.
- **Signatures.** The analysis plan, the engineering-security approvals for stages 4 and 5 (REL-050) and each repository's opt-in.
