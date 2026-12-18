# BP-56: advanced retrieval and verification research

BP-56 evaluates the remaining research-stage techniques, each behind a flag or an opt-in command:
- RET-065 and RET-068: reasoning rerank, query decomposition and hypothetical code;
- TOOL-054 and CTX-076: learned router and budget policy;
- CHG-097: parallel candidates;
- VER-102 and VER-109: property, fuzz and formal checks;
- CTX-078: native citations;
- INC-094: merge-queue overlays.

The exit criterion is a decision record for each technique.

**Scope (decided 2026-12-18).** The paid trial spent $0.0220.
- **Model calls.** Only the reasoning trial (56.1) may call a model: OpenRouter, public data only (SWE-bench
  Lite issues and public crates), capped at $0.25, ledger `spend.jsonl`.
- **Downloads.** Hypothesis 6.177.1 was installed into a scratch virtualenv for the G14 test. No other
  downloads were made.

| Technique | Record | Decision |
|---|---|---|
| Reasoning rerank (RET-065) | `reasoning.md` | **enable**: it runs whenever a chat model is attached, and none is by default. It passes the gate on both sets (issues MRR@10 0.299 to 0.505, crates 0.294 to 0.470) at $0.00015 per query or less, and adds 1.7 s per search at p50. |
| Query decomposition, hypothetical code (RET-068) | `reasoning.md` | **keep off**: inconclusive, both slightly negative |
| Learned router (TOOL-054) | `router.md` | **reject**: 0.750 accuracy against the rules' 0.985 (augment arm 0.924) on 132 labelled queries |
| Learned budget policy (CTX-076) | `budget-policy.md` | built, **not enabled**: per-class reserves and a tuner exist, but there is no utilisation data |
| Parallel candidates (CHG-097) | `candidates.md` | **enable** `cerag verify select`, chosen by execution evidence only; not wired into change runs |
| Property, fuzz and formal checks (VER-102, VER-109) | `property-checks.md` | **enable** G14, blocking, where a harness covers the change; only Hypothesis run for real |
| Native citations (CTX-078) | `citations.md` | **enable** opt-in `native: "anthropic"`: `search_result` blocks whose citations map back to lines |
| Merge-queue overlays (INC-094) | `merge-queue.md` | **enable** `cerag queue`; not yet driven by the server |

## Runs

`runs/` is git-ignored, as in earlier phases: the rows stay on the machine that ran them. The records and
`gate/` carry the numbers.

- `runs/issues-free/`: today's free I2 baseline on 29 SWE-bench Lite issues.
- `runs/router/router.json`: cross-validation of the learned router.
- `runs/issues/`, `runs/crates/`: the paid 56.1 trial ($0.0220 of the $0.25 cap, `spend.jsonl`); gate records in `gate/`.
