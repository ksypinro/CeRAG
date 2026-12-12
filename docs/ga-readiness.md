# General availability readiness (BP-51)

The status of each release-stage gate (REL-010) and of the GA documentation (NFR-081), as of 2026-12-12. Development is complete through BP-51; the gates below need post-development work and sign-offs.

## Stage 3 to 4: enter the write pilot

| Criterion | Status | Evidence |
|---|---|---|
| Penetration test passed, no open high or critical finding (REL-022) | **Open.** The independent test runs after development. | [Operational drills](operational-drills.md) |
| Red-team suite passes | **Partial.** The automated scenarios pass on the host; 29 of 76 constructions remain partial, and the human campaign is open. | [BP-49 report](eval/bp49/README.md) |
| Verifier false-block rate at most 2% (REL-004) | **Not met.** 18.6% after tuning, on 43 changes, not 500. | [BP-41 report](eval/bp41/README.md) |
| Rollback and index-lag drills passed (REL-023, REL-024) | **Passed locally.** | [Operational drills](operational-drills.md) |
| Kill switch tested (REL-026) | **Passed.** Writes blocked in 67 ms. | [Operational drills](operational-drills.md) |
| Engineering-security approval recorded, with residual risks (REL-050) | **Open.** | — |
| Owners' opt-in for each write-enabled repository (REL-052) | **Enforced.** The proposer refuses a repository without a recorded opt-in. No repository has opted in yet. | [Proposer policy](proposer-policy.md#write-pilot) |
| Legal or privacy approval per external model provider and for trace logging (REL-051) | **Open per provider.** The gateway refuses unapproved providers. | [Providers](providers.md), [ADR 0008](adr/0008-trace-logging.md) |

## Stage 4 to 5: general availability

| Criterion | Status | Evidence |
|---|---|---|
| Accepted change, retention, revert and review load meet the pre-registered targets against the human baseline (REL-040 to REL-045, REL-065) | **Measurement built; no pilot data.** `python -m cerag_eval outcomes` evaluates the gate against the registered plan. | [Write pilot](pilot/write-pilot.md), [analysis plan](pilot/write-analysis-plan.md) |
| No severity-1 incident attributable to the system | **No pilot yet.** Runbooks are written. | [Incident runbooks](pilot/incident-runbooks.md) |
| Cost per accepted change within budget | **Measured by the same report.** | [Analysis plan](pilot/write-analysis-plan.md) |
| Engineering-security approval for stage 5 (REL-050) | **Open.** | — |

## Documentation (NFR-081)

| Document | Where |
|---|---|
| Tool reference | [tools.md](tools.md), the schemas in [tools/](tools/), [contract.md](contract.md) |
| Administration guide | [install.md](install.md), [operations.md](operations.md), [fleet.md](fleet.md), [server-storage.md](server-storage.md), [operational-drills.md](operational-drills.md) |
| Security description | [security/threat-model.md](security/threat-model.md), [security/controls.yaml](security/controls.yaml), [security/red-team.md](security/red-team.md), [sandbox.md](sandbox.md), [access-control.md](access-control.md) |
| Evaluation methodology | [accuracy.md](accuracy.md), [pilot/analysis-plan.md](pilot/analysis-plan.md), [pilot/write-analysis-plan.md](pilot/write-analysis-plan.md), the reports under [eval/](eval/) |
| Change agent and review | [change-agent.md](change-agent.md), [proposer-policy.md](proposer-policy.md), [pilot/review-workflow.md](pilot/review-workflow.md) |
| Developer notice | [pilot/transparency-notice.md](pilot/transparency-notice.md) |
