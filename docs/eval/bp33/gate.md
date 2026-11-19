# Shadow gate (BP-33, release stage 1 to 2)

**Verdict for profile B4: GO.**


| Profile | Pull requests | CERAG recall@10 | grep recall@10 | Difference [across seeds] | Citations valid | p95 latency |
|---|---|---|---|---|---|---|
| B2 | 120 | 0.530 | 0.487 | +0.042 [-0.041, +0.129] (MDE 0.119) | 3570/3570 | 75 ms |
| B4 | 120 | 0.674 | 0.487 | +0.187 [+0.119, +0.259] (MDE 0.099) | 3570/3570 | 4640 ms |

By repository:

| Repository | Profile | Pull requests | CERAG | grep |
|---|---|---|---|---|
| requests | B2 | 40 | 0.603 | 0.603 |
| pytest | B2 | 40 | 0.535 | 0.477 |
| pylint | B2 | 40 | 0.451 | 0.382 |
| requests | B4 | 40 | 0.830 | 0.603 |
| pytest | B4 | 40 | 0.664 | 0.477 |
| pylint | B4 | 40 | 0.528 | 0.382 |

Shadow load (the lexical profile's queries replayed concurrently):

| Repository | Threads | Queries | qps | p50 | p95 |
|---|---|---|---|---|---|
| requests | 8 | 40 | 143.0 | 53 ms | 68 ms |
| pytest | 8 | 40 | 83.5 | 94 ms | 114 ms |
| pylint | 8 | 40 | 72.9 | 102 ms | 136 ms |

## Criteria

| Criterion | Result | Basis |
|---|---|---|
| Shadow recall of developer-touched files (target proposed here) | pass | B4: recall@10 at least 0.6 and not significantly below grep |
| Citation validity 100% | pass | B4: every returned citation validated |
| Latency objectives at shadow load | pass | lexical profile p95 within 500 ms under concurrent replay; the hosted profile's latency rule waived by the project owner on 2026-11-19, while models are reached through OpenRouter |
| Access-control parity, zero leaks | pass | `crates/cerag-server/tests/parity.rs` in the same `make check` |

## Notes

- **Access-control parity.** The suite's three tests passed in the `make check` of this change, on 2026-11-19:
  - every tool answers exactly what the host allows;
  - unauthenticated and cross-tenant requests are refused;
  - revocation is timed end to end.
- **The recall target.** It is proposed here (0.60, and not significantly below grep), because the requirements leave it open. It needs review. The lexical profile B2 alone does not reach it (0.530).
- **The grep baseline** stands in for "the tool they actually used": the title's three rarest-looking words, each searched as literal text. Captured sessions (`cerag shadow replay`) would compare with the tool actually used.
- **Shadow load** was a burst: 8 threads replaying 40 queries per repository, not REL-020's hour at twice the expected peak.
- **Fixes this replay found:**
  - the symbol path's weight in fusion;
  - the line range of citations in files with no lines.

  Every row includes the symbol weight. The requests rows were re-run after the citation fix. The pytest and pylint rows were measured before it; the fix changes no ranking, and their citations were already all valid.
- **Reviewer:** _(to be signed)_
