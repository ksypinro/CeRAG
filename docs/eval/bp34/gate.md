# Read-only pilot gate (BP-34, release stage 2 to 3)

**Verdict: NOT RUN.**

The stage 2 to 3 gate (requirement.md Section 17.3) is measured in the pilot itself: at least 20 developers for four weeks. Under the development budget the pilot runs after development (implementation plan, Section 1.5), so none of the gate's criteria can be measured yet.

BP-34 built what the pilot needs and rehearsed, on fixtures, what can be rehearsed. This record lists both, so that the gate can be run as soon as the pilot is.

| Criterion | Status | What exists |
|---|---|---|
| Context precision and recall targets met in the pilot | Not measured | **Live measures:** context precision and recall against gold context (BP-19), and the utilisation of pack items (`python -m cerag_eval utilisation`, CTX-052). **Offline:** shadow recall of developer-touched files is 0.674 for B4 (BP-33). |
| Stale-answer rate at most 1% | Not measured | Live on the `cerag-operations` dashboard ("Stale-answer rate") and in the weekly utilisation report (REL-043). |
| Freshness objectives held for four consecutive weeks | Not measured | Freshness objectives and burn-rate alerts (BP-27), on the same dashboard. |
| No security incident | Not applicable before the pilot | **Context files and notes:** the poisoning controls for memory notes (C-24) and the loading policy for agent context files (C-03) are implemented and tested. **Captures:** sessions are recorded only with consent, redacted, kept 30 days (BP-33). |

## Rehearsed on fixtures (BP-34)

| What | Evidence |
|---|---|
| Compaction to cited state (CTX-071): citations rechecked, changed files flagged | `crates/cerag-tools/tests/state_pack.rs` |
| Memory notes: only authorised people or verified outcomes write; citations must resolve | `crates/cerag-tools/tests/notes.rs` |
| Memory-note poisoning: copied repository text, instruction phrasing and hidden characters refused | `notes.rs` `untrusted_text_never_becomes_a_note` |
| Notes: second-person review, expiry on changed evidence, log of every change, data-only serving behind a layer | `notes.rs` |
| Context files: inventory with path, size, author and protection; nothing loads by default; protected ref, allow-list, size, Unicode, ablation, change tasks only; working-tree edits ignored | `crates/cerag-tools/tests/context_files.rs` |
| Explored versus used, and the read-path outcomes | `eval/tests/test_utilisation.py` |
| Transparency notice (REL-034), onboarding, dashboard and weekly report (REL-046) | `docs/pilot/` |
| Pre-registered analysis plan: the controlled comparison, EVAL-073's three conditions, EVAL-082's ablation | `docs/pilot/analysis-plan.md` |

## To run the gate

1. Recruit at least 20 developers.
2. Have the analysis plan signed.
3. Run four weeks with the weekly reports.
4. Then fill this table from the dashboard and the reports.

The controlled comparison's model runs are BP-58's main run.

- Reviewer: _(to be signed)_
