# Managed change runs

BP-43 adds a local controller to the write profile. The controller pins a Git commit, validates a plan, and prepares one private workspace per run. It records each lifecycle transition and its reason.

| Mode | Entry points |
| --- | --- |
| Recorded replies | `cerag run start ID CONFIG.json`, then `cerag run drive ID REPLIES.json` |
| External agent | `cerag run start ID CONFIG.json`, `cerag run action ID ACTION.json`, `cerag write TOOL JSON --run ID`, or `cerag mcp --write --run ID` |
| Operator | `cerag run status ID`, `cerag run approve-plan ID`, `cerag run cancel ID`, `cerag run resume ID`, `cerag run review ID approve|reject|revise` |
| Recorded CI | `cerag run ci-result ID EVENT.json` |
| Replay | `cerag run replay ID` |

BP-45 requires operator authentication for approval, review, rebase and CI events. Keep external agents off the controller account and expose only the managed tools. See [proposal policy and review](proposer-policy.md) for operator setup and publication.

The start file gives `mode` (`reference` or `external`), `task`, `requester`, `repository`, and `target`. Optional fields include `defect`, `require_approval`, `ci`, `allow_draft`, `generation`, `acceptance`, a protected-ref `conventions` policy, and `blueprint_file` for an operator-supplied YAML file. The run retains that file’s validated contents. The tool profile for a managed run is scoped to the assigned workspace. The original BP-42 profile remains available through its standalone entry points.

Recorded replies are a JSON array of strings. Each string contains one action object. A plan action looks like this:

```json
{"op":"plan","args":{"paths":["src/lib.rs"]}}
```

The other actions are `reproduce` (defect runs), `tool` (with `name` and `args`), `review` (with a summary and optional gate claims), `diagnose` (with the current failure digest, explanation and repair target), `acceptance` (with an existing item ID and a new status), `delegate_open` (with permitted paths and one requested path), and `escalate` (with the blocking reason). The acceptance item's original text is owned by intake.

## Blueprint and candidate checks

Version 1 YAML uses `blueprint`, `version`, `tools`, and ordered `nodes`. A deterministic node selects a typed `do` action. An agent node has a `goal` and an `output` contract. Check and verify nodes can use a bounded `on_fail` edge back to edit, through diagnosis. Both bundled blueprints require plan validation, workspace preparation, formatting where available, preliminary checks, self-review, and independent verification before a verified proposal. The defect blueprint also requires a reproduction observation.

Checks and self-review belong to one base and patch digest. An edit invalidates the prior evidence. A moved target pauses the run. Use `cerag run rebase ID COMMIT` to approve the exact target commit. A conflict keeps the last checkpoint and the old base. A successful rebase sends the candidate back through checks. Builds without applicable validation follow the static path and require explicit local draft permission. A static draft stays outside verified proposals and CI. `cerag run report ID` shows the latest independent report and claim discrepancies. Preliminary checks can use file-level selections from the pinned index and a validated `test_targeted` recipe. They use the wider base test command when targeted execution is unavailable. Reports include local base test history where observed. A flaky classification never removes tests from the gate.

A run can reserve up to two CI rounds. Each result must identify the reserved run, round, proposal and candidate. A failed first round returns to diagnosis. A second candidate needs its own checks and verification. A failed second round stops the run. CI events in this phase are local inputs.

`cerag verify ci-event` is the standalone BP-40 adapter and is not bound to a run reservation. Managed runs use `cerag run ci-result`.

## Budgets, records and recovery

The controller meters admitted steps, tool calls, locally measured tokens, sandbox command time, and cost. It tracks wall time spent inside admitted operations, and CI wait measured when a result arrives. It records the first 80% warning for each configured, nonzero dimension. An exhausted dimension stops new work. Recorded replies use conservative byte-based token estimates and no paid calls. An external client's model usage is unobserved.

An operation is admitted when its reservation fits the remaining budget. If its measured usage reaches a limit, its effect is kept and journaled, the run stops with that dimension, and the call returns the budget error.

The local bundle under `$CERAG_HOME/runs/ID` contains the manifest, a synced JSONL journal and private content-addressed blobs. Treat it as sensitive workspace data. The latest checkpoint includes the base-relative patch and a Git snapshot commit. Cancellation stops further admission and can interrupt the local sandbox. Resume restores the committed checkpoint and preserves prior accounting and failure history.

Journal replay validates the stored action identities, request hashes and artifact digests and reports the reduced lifecycle. It performs no workspace, model, signing or CI actions. It cannot simulate a different service or prompt. The evaluation notes record which paths were exercised.
