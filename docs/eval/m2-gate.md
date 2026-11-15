# M2 gate record (BP-21)

**Stage M2, Graph and context.** It delivers references, the call graph, tests, owners, history,
impact, the repository map, `context_pack` and citation validation (BP-14 to BP-20).

**The gate (implementation plan, stage M2):**
- **Offline:** graph accuracy targets met for six Tier 1 languages, and context recall at least 0.85
  and precision at least 0.50 at 16,000 tokens against gold context.
- **Live check at BP-58:** answer quality on T2 and T3.

## Verdict: offline gate not met

| Criterion | Status | Evidence |
|---|---|---|
| GRA-081 for six Tier 1 languages: `resolved` precision ≥ 0.95, recall ≥ 0.85 | **Not met.** Three languages measured; none meets both. Rust precision 0.978, recall 0.839. Python precision 0.986, recall 0.764. JavaScript precision 0.920, recall 0.627. Six more Tier 1 languages are not measured. | `docs/accuracy.md`, `docs/eval/accuracy/` |
| Context recall ≥ 0.85, precision ≥ 0.50 at 16k against gold context, on T2 and T3 | **Not measured.** It needs labelled T2 and T3 tasks with gold context, from the pilot repositories (D12). | — |
| A measured gain over lexical-only on impact analysis (BP-21 exit) | **Met** for all three measured languages. Impact F1 against the lexical baseline: Rust 0.843 against 0.268, Python 0.894 against 0.585, JavaScript 0.430 against 0.255. | `docs/accuracy.md` |
| T2 and T3 answer quality for profiles B2 and B2 with packs | **Deferred:** model runs are under the cost cap, and move to BP-58. | — |

## What it would take

1. **Recall.** Raise recall at `resolved` tier for method calls, which the candidate tier already
   finds (any-tier recall: Rust 0.903, Python 0.913, JavaScript 0.942). The gap is type inference for
   receivers, which is what precise indexing (Phase 2b, GRA-026) supplies.
2. **JavaScript.** Follow CommonJS `require` bindings to the export they name.
3. **Coverage.** Measure the remaining Tier 1 languages. That needs Go, a Java runtime, and scip-clang
   or a clangd-based extractor, plus samples from the pilot repositories (D12).
4. **Context criterion.** Label T2 and T3 tasks with gold context, then run the context recall and
   precision measurement.

The tuning above must be evaluated on samples other than the three used here, so that the gate is not
tuned against its own measurement.
