# The write pilot (REL-005, BP-51)

**What it is.** Agents open draft pull requests on repositories whose owners opted in, for allow-listed low-risk task categories. It is release stage 4. The pilot runs after development, outside the development budget (implementation plan, Section 1.5). BP-51 builds what it needs: the publication limits, outcome measurement with a human control, the review workflow, the incident runbooks and the gate record. It rehearses these on fixtures. No live pilot data exists yet.

## Before a repository joins

1. **Owners opt in (REL-052).** The repository's code owners agree in writing, for example in an issue on the repository. Record it in `$CERAG_HOME/policy/write-pilot.json` with the owners, the date and a link to the record. Without that entry the proposer refuses every publication for the repository (see [proposer policy](../proposer-policy.md#write-pilot)).
2. **Allow-list task categories (REL-005).** Start with `tests`, `docs` and `small-fix`. Widen only after the daily review shows acceptance holding.
3. **Set the limits (REL-005, REL-030).** Start at `max_open_agent_prs: 3` per repository and `max_open_per_reviewer: 2` per person or team. The proposer counts open drafts labelled `agent-authored`.
4. **Agree the review workflow** in [review-workflow.md](review-workflow.md) with the repository's reviewers.
5. **Brief developers** with the [transparency notice](transparency-notice.md): what is logged, and how it is used (REL-034).
6. **Engineering-security approval to enter stage 4 (REL-050).** It records the residual risks accepted, starting with those in [the red-team report](../eval/bp49/README.md#open-findings).
7. **Register the analysis plan** ([write-analysis-plan.md](write-analysis-plan.md)) before the first agent pull request (REL-065).

## During the pilot

- **Daily outcome review (REL-005).** The pilot owner reviews the previous day's agent pull requests: dispositions and their reason codes, review load against the limits, reverts, linked defects, and any incident. Lower the limits or narrow the categories when review load grows faster than acceptance (the phase's fallback).
- **Records.** Export every agent and human pull request in the pilot's repositories and categories as JSONL with the fields in `PULL_FIELDS` (`eval/src/cerag_eval/outcomes.py`). Fetch `refs/notes/cerag-authorship` into each clone: retention is computed from those records (REL-064).
- **Weekly report (REL-046).**

  ```bash
  python -m cerag_eval outcomes --pulls pulls.jsonl --repo acme/app=/path/to/clone --ref main \
    --as-of 2027-02-20T00:00:00Z --plan docs/pilot/write-plan.json \
    --policy "$CERAG_HOME/policy/write-pilot.json" --out reports/2027-W08
  ```

  It writes `outcomes.md` and `outcomes.json`, and exits nonzero while the gate does not pass.
- **Kill switch (REL-026).** `$CERAG_HOME/policy/write-disabled.json` stops writes for a tenant or repository at the next admission. The BP-50 drill measured 67 ms.
- **Incidents.** Use the [runbooks](incident-runbooks.md).

## Leaving the pilot: general availability

The stage 4 to 5 gate (REL-010) passes when `outcomes` reports a pass against the registered plan, there is no severity-1 incident attributable to CERAG, and engineering security approves stage 5. [GA readiness](../ga-readiness.md) tracks the rest.
