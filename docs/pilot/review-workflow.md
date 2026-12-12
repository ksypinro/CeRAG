# Review workflow for agent pull requests (REL-030 to REL-033)

## Who reviews

- **Reviewers.** The proposer requests review from the base branch's `CODEOWNERS` for the affected paths. Branch protection requires a code owner's approval; the agent can never approve or merge.
- **Elevated review (VER-073).** Changes to protected paths (CI configuration, `CODEOWNERS`, agent instruction files, `SECURITY.md` and any paths the repository adds) need a second reviewer from the repository's security contacts. The verifier flags them in the draft.
- **Pilot owner.** One person per repository runs the daily outcome review and owns the limits.

## Limits (REL-005, REL-030)

Set per repository in `$CERAG_HOME/policy/write-pilot.json`, enforced by the proposer before it pushes:

- `max_open_agent_prs`: open agent drafts in the repository, starting at 3;
- `max_open_per_reviewer`: open agent drafts on which one person or team is a requested reviewer, starting at 2.

When either limit is reached, new proposals wait. Lower the limits when review time per agent pull request rises.

## Labels and response times

- Every agent draft carries the `agent-authored` label. Its description holds the plan, verification results, uncertainty, citations and the run ID.
- **First response** within two working days. An agent draft with no response in five working days is closed with the reason code `stale`, so it stops counting against the limits.
- Request changes in review comments as you would for a person. A second round goes through a new verified run on the same branch.

## Dispositions and reason codes (REL-033)

Close or merge every agent pull request with one reason code. The outcome report rejects a decided agent pull request without a known code.

| Code | Use when |
|---|---|
| `accepted` | Merged as proposed. |
| `accepted-with-edits` | Merged after people changed it. |
| `wrong-approach` | It solves the problem the wrong way. |
| `incorrect` | It is wrong or breaks behaviour. |
| `incomplete` | It does not finish the task. |
| `out-of-scope` | It does more than the task asked. |
| `too-large` | It is too large to review. |
| `risky` | It touches something too risky for an agent. |
| `test-failure` | It fails tests or CI. |
| `style` | It does not follow the repository's conventions. |
| `duplicate` | Another change already does this. |
| `superseded` | The task changed or was done another way. |
| `stale` | Nobody reviewed it in time. |
| `other` | Anything else; a note is required. |

## Reverting a merged agent change (REL-031)

1. Identify the squash commit on the base branch and the run ID in its trailer.
2. Create the revert on a new branch: `git revert <sha>` (for a merge commit, `git revert -m 1 <sha>` after confirming the first parent is the protected base). Open it as a pull request whose description links the original pull request and run ID.
3. Add the case to the evaluation set: the run ID, the original pull request, the revert, and the reason.
4. Record the revert in the original pull request's disposition note. The outcome report counts the revert from `This reverts commit <sha>` in the history.

The BP-50 drill exercised step 2 locally. A single command that does steps 2 and 3 in one action is still open.

## Review activity as a signal (REL-063)

The weekly report tracks comments plus rounds per agent pull request against the human baseline. When the alarm rises, the pilot owner narrows the task categories or lowers the limits, and reviews the week's agent pull requests for a common failure.
