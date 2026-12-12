# What CERAG logs during the pilot (REL-034)

This notice is for every developer in the read-only pilot. Please read it before you opt in.

## What is recorded

Nothing is recorded unless your repository's owner has turned capture on (`cerag capture enable --by NAME`). The capture record names who turned it on and when. When capture is on, CERAG records, for your sessions in that repository:

- **The CERAG tool calls your agent makes.** These are the tool name and its arguments, such as search queries. Secrets are replaced with markers before anything is stored.
- **The files each call returned:** paths only, never their content.
- **The files your session then opens or edits.** These come from CERAG's own `open` calls and, if your agent is set up for it, from its hooks (`cerag capture event`).
- **Queries your agent makes with other tools,** such as grep or a file search, if its hooks report them, with the paths they returned.

The following are never recorded:
- file content;
- your prompts or the agent's answers;
- anything from a repository that has not turned capture on.

## Where it goes

- **Storage.** Captured sessions stay on your machine, in `~/.cerag/capture/`. The files can be read only by your account.
- **Sharing.** They are not uploaded, and they never train a model for anyone else (ADR 0008).

## How it is used

Sessions are replayed against CERAG to measure whether its results contain the files you went on to use, compared with the tool you used (shadow replay, REL-002). Aggregate results go into the weekly pilot report. The report shows rates and examples of failures, never your identity.

## How long it is kept

- **Default retention: 30 days.** Older sessions are deleted automatically. This was decided on 2026-11-19, pending the privacy review.
- **Deleting now.** `cerag capture disable` deletes every session of the repository immediately. `cerag capture purge` deletes sessions past retention.

## The write pilot (BP-51)

When your repository joins the write pilot, CERAG also records, for its agent pull requests and for human pull requests in the same repositories and task categories:

- **Authorship of each line an agent change merges:** which lines the agent wrote and which a reviewer changed, as a Git note on the merged commit (`refs/notes/cerag-authorship`).
- **Review measures from the code host:** review time, comments, rounds, first-pass CI, the disposition and its reason code, and later reverts and linked defects.
- **Whether merged lines are still present** 30 and 90 days later, from Git history.

Human pull requests are the comparison group: the report compares agent changes with human changes in aggregate, by repository and task category. It never ranks or reports individual developers. The pre-registered plan says exactly what is computed ([write-analysis-plan.md](write-analysis-plan.md)).

## Questions

Ask the pilot owner, or read `docs/eval/bp33/README.md` and ADR 0008. Your feedback on CERAG is welcome in the pilot channel. It is collected but is not a gate (REL-044).
