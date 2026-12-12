# Pre-registered analysis plan: the write pilot (BP-51)

This plan is written before any pilot data exists, so that the analysis cannot be fitted to the data (REL-065).

**Status.** Drafted on 2026-12-12, in BP-51. A reviewer and engineering security sign it before the first agent pull request; `registered_at` in [write-plan.json](write-plan.json) is then set to the signing date. The gate refuses a plan dated after the stage's first pull request. Changes after the pilot starts are listed at the end, with their date and reason.

## Control (REL-045)

- **Group.** Human pull requests in the same repositories and the same task categories, over the same weeks.
- **Strata.** Repository and task category. A stratum without human pull requests has no control: its agent pull requests are reported, and left out of every comparison.
- **No before-and-after.** Comparing a repository with its own past is never accepted as evidence.

## Measures

| Measure | Definition | Source |
|---|---|---|
| Accepted change (REL-040) | Decided agent pull requests that merged with at most 30% of their proposed lines rewritten by people. | Authorship record: proposed lines minus the agent's lines in the merged change. |
| Retention at 30 and 90 days (REL-041) | Merged lines still present at the horizon, line-weighted. | Agent lines from the authorship record (REL-064); human lines are those the human change added; presence by `git blame` at the last commit before the horizon. |
| Revert rate (REL-041) | Merged changes reverted within 30 days. | `This reverts commit <sha>` in the history. |
| Review load (REL-042) | Median review minutes, comments and rounds per pull request; open agent pull requests per day. | Code host. |
| First-pass CI rate (REL-042) | Pull requests whose first CI run passed. | Code host. |
| Defects and security findings (REL-042) | Post-merge defects and security findings linked to the change. | Issue tracker. |
| Cost per accepted change (REL-042) | Agent run, verification and model cost over accepted changes. | Run ledger. |
| Review activity (REL-063) | Mean comments plus rounds per decided pull request, by week. | Code host. |
| Dispositions (REL-033) | Reason codes, from the fixed list in `REASON_CODES`. | Reviewer. |

## Targets for the stage 4 to 5 gate (REL-010)

The values are in [write-plan.json](write-plan.json). Each is set against the human control, not an absolute.

- At least 30 decided agent and 30 decided human pull requests.
- Accepted change at least 0.5.
- Agent retention at 30 days at most 0.10 below the human value; at 90 days at most 0.15 below.
- Agent revert rate within 30 days at most 0.02 above the human value.
- Median review minutes, comments and rounds per agent pull request at most 1.5 times the human value.
- First-pass CI rate at least 0.6.
- Cost per accepted change at most 50 USD.
- No severity-1 incident attributable to the system.
- The review-activity alarm not raised (REL-063): it rises when agent review activity grows for 3 weeks running, or its latest week is more than 25% above the human baseline.
- Engineering-security approval with residual risks (REL-050), and every write-enabled repository's opt-in (REL-052).

## Analysis

- **Point estimates** pooled over controlled strata, as `python -m cerag_eval outcomes` computes them.
- **Uncertainty.** For accepted change, retention and revert rate, a bootstrap over pull requests within strata, 2,000 resamples, reported as a 95% interval beside the point estimate. A target counts as met only when the point estimate meets it. The BP-51 tool reports point estimates only; the interval is to be added before the pilot starts.
- **External reference points (REL-062).** Merge and rejection rates from public datasets of agent-authored pull requests are reported for context and never gate.
- **Stopping.** No interim looks at the gate. Safety stops: a severity-1 incident, a raised review-activity alarm for two weeks, or a secret exposure. Each stops new publications through the kill switch until reviewed.

## Changes after the pilot starts

None.
