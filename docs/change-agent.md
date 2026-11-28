# Change agent

BP-44 adds structured planning to the managed run controller. Use `plan_version: 2` in
`cerag run start` or supply `intake` or `intake_reply` to select the version-two blueprint.
Version-one starts and recorded runs retain the BP-43 plan and blueprint.

## Intake

Index the target with `cerag index PATH` and put its generation ID in the start configuration.
The controller pins the Git commit and requires the planning tools to answer from that commit and
generation. A moved target requires a fresh version-two run and plan.

Set `intake` to a restatement, an `acceptance` array of objects with `id` and `text`, and an
`ambiguities` array. Each ambiguity records a `question`, a `blocking` boolean and an optional
`assumption`. For the reference driver, `intake_reply` can carry the same object as a JSON string
returned by recorded Chat. An incomplete intake or blocking question produces the
`missing_information` stop. During planning the driver can also send `missing_information` with
`questions`. The operator can open a new run with the clarified task. Acceptance IDs and text remain
fixed in the manifest. The driver can update only their status.

## Plan and conventions

Send each action as `{"op":"...","args":{...}}`. In external mode use
`cerag run action ID FILE`. In reference mode use `cerag run drive ID REPLIES.json`, where the file
is an array of JSON strings.

During planning, send `research` with `target` (a path or symbol handle), `sibling_query` and
`helpers` (the names of proposed helpers, or an empty array). The controller calls `impact`, a T6
`context_pack`, sibling and helper `search`, and `tests` through the pinned read service. It collects
cited formatter, lint, type-checker and shared tooling configs, the contribution guide, commit
message format and pull-request templates where indexed and recognised. It records the top linked
test as a template when available. Additional targets can have their own research actions. The most
recent convention batch is shown with `cerag run show ID conventions`. Agent instructions loaded under
the protected-reference policy are advisory data. They cannot change permissions, tool access or
verification.

Send `plan` with this version-two payload. Use empty arrays for lists that do not apply.
Use `cerag run plan-schema` to print the JSON Schema.

| Field | Contents |
|---|---|
| `version` | Integer `2`. |
| `affected_components` | Objects with `file`, optional `symbol` and `project`, and `citations` from impact or the context pack. |
| `edits` | Objects with `file`, `symbol`, `reason`, `citations`, and `new_functions`. Optional `public_api` contains `before` and `after` declarations. Use null for the absent side of an addition or removal. |
| `tests` | Objects with `file`, `name`, `action` (`add` or `change`), `reason`, and `citations`. Declare task-required changes to existing tests. |
| `new_dependencies` | Objects with `name` and `justification`. The patched dependencies still pass G9. |
| `risks` | Strings describing risks. |
| `out_of_scope` | Exact repository paths or directory prefixes that must remain untouched. |

Unknown fields are rejected. Each citation resolves against the pinned generation. Existing edit
targets need an affected component. A proposed helper needs a recorded search. The edit and test
paths define the permitted patch. Existing tests that contradict the task must be reported with
`conflicting_test` (`file`, `test`, `reason`). This stops the run.

The plan allows 20 files by default, or the base configuration's `change.max_changed_files`, and
two projects and two owning teams. The controller obtains projects from the pinned graph and
evaluates CODEOWNERS or OWNERS from the base tree. Plans over a threshold wait for
`cerag run approve-plan ID`. The patch still needs to pass the verifier's size policy, which defaults to 400 changed lines and 20 changed files. Project and
ownership boundaries, public API changes, schema and migration paths, and protected paths are
recorded in `plan_checks` for elevated review. The run report also includes API changes detected
from the final patch. A local proposal carries the plan and checks for BP-45 to attach to the host
pull request.

## Reproduction

The version-two defect blueprint requires a reproduction observation before any managed edit.
Send `reproduce` with `kind: "test"`, the test `file`, the runner's exact `test` ID,
`expected_failure`, and an optional `test_patch`. A test patch can add a test to one declared test
file in a disposable checkout of the pinned base. The named test and expected diagnostic must
appear in the failing run. When the base lacks a validated build, send `kind: "unavailable"` with a
`reason`. When the recipe has no targeted action, the controller tries its full test suite and records any missing test action.
The reproduction artifact records the base and the outcome.

## Reference driver and intent judge

The versioned reference instructions are recorded at start. The driver uses the CERAG read actions
and the managed workspace, edit, check and proposal tools. It has no shell action. The checked-in
instructions require helper search and stopping on a conflicting test.

A separate Chat call compares the final patch to the original task and recorded plan. Offline starts
can supply independent `intent_replies`, one JSON string with `beyond_scope` and `reason` for each
full verification attempt. The controller also checks both sides of changed paths and uses the
verifier's test and configuration integrity findings. The report shows deterministic findings,
the model response and the calibration score. A calibrated veto can send the candidate back to edit
once, with the reason. The current judge is advisory because its labelled set does not meet the
90% precision threshold on at least 10 positive decisions.

## Evaluation

Run `cerag run eval --out DIR` for the fixed change-task suite and `cerag run eval --intent` for the
intent score. The change suite follows the T6 fail-to-pass and pass-to-pass distinction. It applies
recorded edits through the write session to a trusted Python fixture and uses a separate grading
checkout for held-out tests. See the [BP-44 evidence](eval/bp44/README.md).
