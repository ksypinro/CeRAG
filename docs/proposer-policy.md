# Proposal policy and review

A managed agent works in one pinned workspace. The controller validates action objects and tool arguments, binds the run scope and evaluates the bundled Cedar policy before dispatch. The agent can ask the controller to verify and queue a proposal. A separate operator command publishes the draft.

## Policy language

The versioned rules are in [v1.cedar](../crates/cerag-policy/policies/v1.cedar). Each `permit` or `forbid` has a unique `@id("…")`. Its scope lists `principal`, `action` and `resource` in that order. A scope slot can constrain the entity with `==`, for example `Service::"proposer"`. The optional `when` block accepts Boolean and string attributes, `!`, `&&`, `||`, parentheses, `==`, `!=` and `like` with a string containing `*` wildcards. Use `//` for line comments.

Evaluation is deterministic. A matching forbid denies the call. An evaluation error in an applicable rule denies the call, which is stricter than official Cedar, where the erroring policy is skipped and reported. A permit must match for an action to run. The controller records the policy version, principal, action, matching rules and reasons for denial in the run journal. Inspect the latest decision with `cerag run show ID policy_decision`. Invalid arguments fail schema validation before a policy decision.

| Caller | Authority |
| --- | --- |
| Managed agent or delegate | Only the tools allowed by its run and delegated scope. A proposal request invokes local verification and queueing. |
| Authenticated operator | Plan and proposal approvals, review, explicit rebase and CI result ingestion. Final approval requires code ownership. |
| Proposer | Push the attested patch under `cerag/`, open or refresh a draft, and set the label and reviewers. |

The no-trifecta rule forbids an external effect in a session that reads untrusted input and has sensitive access. The proposer handles a verified, structured candidate. Team review and approval use code ownership from the pinned base.

## Privileged values and detection

| Field | Admission |
| --- | --- |
| Push branch | The controller derives `cerag/<run-id>` from a validated run ID. |
| Pull request repository and base | Trusted intake names the repository and branch. The operator explicitly supplies the repository again. The signed binding and both base commits have to match. |
| Registry address | The live verifier has compiled registry addresses. It encodes package and version data as path segments and disables redirects. |
| Host command | The controller chooses the command and uses separate arguments and a validated Git ref. Model-requested executable tests run in the sandbox. |
| Generated link | Explicit links use a deterministic HTTPS host and character allow-list. Prose is escaped before Markdown rendering, including image syntax, HTML, mentions and autolink punctuation. |

Repository text, tool results and review comments are content. Trust and source provenance survive transformation. Approved context files appear in the run as convention data. The controller loads them from the pinned protected generation under the existing allow-list and ablation policy. Their text cannot change scope or capabilities.

The catalogue scan records a suspected-injection class and rule ID for matching files. Heuristics also scan run intake, loaded conventions, review feedback and tool results. The classifier hook accepts recorded replies via the trusted start configuration's `injection_classifier_replies` map. Keys identify the stage and operation, such as `ingestion:task` and `tool-result:open`. A recorded reply has one Boolean `suspected` field. Flags carry source and trust labels in the run journal and verification report. Both methods count as detection only.

## Operator identity and review

The operator authenticates with a signed JWT in a private file named by `CERAG_OPERATOR_TOKEN_FILE`. The control plane reads only its configured local JWKS. It validates issuer, audience, expiry, subject and the `cerag.operator` scope. Configure `$CERAG_HOME/policy/operators.json` with `issuer`, `audience`, `jwks` and a `subjects` object. Each subject maps to a code-host `login` and, optionally, a `teams` array of `@organization/team` names. Team membership in this file is operator-maintained.

Keep the control-plane home, journal, keys, policy files and operator credentials in the controller's account. Expose the managed tool interface to external agents. A shared shell account with access to the controller files defeats the local process boundary.

| Approval | Command and condition |
| --- | --- |
| Plan | `cerag run approve-plan ID` if `require_approval` is set or the plan exceeds its boundary checks. |
| Proposal | `cerag run approve-proposal ID` if `require_proposal_approval` is set. Approval is recorded against the current verification seal. |
| Merge review | `cerag run review ID approve` requires an authenticated owner for every changed path. Elevated review requires someone other than the requester. The approval is local evidence. Configure GitHub protection to require code owner review and dismiss stale approvals for the host merge. |

Use `cerag run review ID revise [REVIEW_TEXT_FILE]` to enter feedback in the same workspace lineage. The run stores the operator identity and labels the text as reviewed repository content for a code owner or external content for another operator. Reference mode receives the feedback with its next prompt.

An operator can also import a trusted host export with `cerag run review ID revise --comments FILE`. Provide a JSON array of objects with author, association and text. Owner, member and collaborator associations carry the reviewed repository class. Other associations carry the external class. The journal records the original author and the importing operator.

External mode reads feedback through `cerag run show ID review_feedback`. The next proposal has to pass verification again. Host-originated review and CI events currently require operator entry.

## Proposer

Set `proposal_repo` to an explicit `owner/name` and `target` to the local base branch in the trusted start file. Include an optional `tenant`, which defaults to `local`. Managed verification signs the patch and binds the run ID, tenant, repository, target, stored plan, report digest and verification time. The proposer uses `$CERAG_HOME/keys/attestation.pub.pem` as its trust anchor and refuses a seal older than 24 hours. It checks that the current proposal, checkpoint and independently verified base agree.

The proposer materializes the patch using Git's index inside a temporary bare repository. It enforces 400 changed lines and 20 files using the staged Git statistics and refuses binary changes. It pushes a single ref with a lease. The draft carries the description, stored plan, gate results, elevated-risk flags, uncertainty, citations, similar code, run ID and private journal reference. An optional `$CERAG_HOME/policy/trace-url.json` with `base` and `hosts` adds an allow-listed link to a trace viewer run by the controller. The commit has a run ID and an agent authorship trailer. Reviewers come from base-branch `CODEOWNERS` for the affected paths. Configure user or team entries for the drill. If the host refuses the reviewer request, for example because the only code owner wrote the pull request, the published result records `reviewers.requested: false` with the error. Branch protection still requires the code owner's review.

Only the proposer loads `$CERAG_HOME/policy/proposer.secrets` in its control-plane account. Set its mode to 0600. A repository-specific entry uses the name `github-write:owner/name` and the broker's bearer credential format. Each upstream request obtains a 60-second repository grant. The configured GitHub token has its own upstream expiration. Keep the fine-grained token scoped to the selected repository, with Contents and Pull requests write. Host rules must forbid the token from pushing to the base branch, approving or bypassing review. The separate read broker rejects the write credential namespace.

## Write switch

The controller rereads `$CERAG_HOME/policy/write-disabled.json` before each write admission. To change it, write a sibling temporary file and rename it over the live file. An absent file enables writes. A file the controller cannot parse or read causes a write refusal.

| JSON key | Value |
| --- | --- |
| `tenants` | Array of disabled tenant names. |
| `repositories` | Object mapping each tenant to disabled canonical local repository paths or code-host `owner/name` names. |

A disabled tenant or repository blocks workspace writes, verification and queueing, operator writes and proposer pushes, drafts and metadata writes. Managed reads can continue when no recovery write is outstanding. A request that was already sent can finish. The next write admission sees the switch. The live drill checklist is in the [BP-45 evidence](eval/bp45/README.md).

## Write pilot

From BP-51 the proposer publishes only to repositories in `$CERAG_HOME/policy/write-pilot.json`, and only for a task category that file allows. `cerag propose drill RUN --repo OWNER/NAME --category NAME --host …` names the category. The checks run after write admission and before anything reaches the host, so a refusal pushes no branch and opens no draft. A missing file, a missing repository entry or an incomplete opt-in refuses every publication.

| JSON key, per repository | Value |
| --- | --- |
| `opt_in.owners` | The repository owners who opted in to write actions (REL-052). |
| `opt_in.recorded_at` | Date the opt-in was recorded. |
| `opt_in.reference` | Where the opt-in is recorded, for example an issue or a signed form. |
| `task_categories` | Allow-listed task categories, starting with low-risk work such as `tests`, `docs` and `small-fix` (REL-005). |
| `max_open_agent_prs` | Most open agent drafts in the repository (REL-005). |
| `max_open_per_reviewer` | Most open agent drafts any one requested reviewer or team carries (REL-030). |

Open agent drafts are the host's open pull requests labelled `agent-authored`; a reviewer's load counts the drafts on which that person or team (`team:slug`) is a requested reviewer. Updating the proposal's own draft does not count against the limits. GitHub lists one page of 100 open pull requests; a full page refuses publication instead of undercounting. A reviewer who has already submitted a review leaves GitHub's requested list and stops counting. The published result records the category and the opt-in. The review workflow is in [docs/pilot/review-workflow.md](pilot/review-workflow.md).
