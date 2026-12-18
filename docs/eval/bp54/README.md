# BP-54: precision of inferred edges, per language

The exit criterion: report the precision of inferred edges per language before any of them is
enabled. Model-resolved calls (GRA-091) are applied to a language's graph only when at least 50 sites
are judged against compiler-grade ground truth and precision reaches 0.90.

## Method

- **Corpus:** `aho-corasick` 1.1.5, a public crate from the evaluation corpus
  (`eval/data/crates/repo`), copied into a fresh repository and indexed on its own.
- **Ground truth:** `rust-analyzer scip .` (rust-analyzer 1.99.0), run offline.
- **Sites:** every open call site with 2 to 12 candidates: 1,045 sites, 5.0 candidates each on
  average. `cerag graph infer sites` counts them.
- **Judging:** each chosen edge is judged at its site by the method of
  [accuracy.md](../../accuracy.md):
  - **correct:** the target is the definition SCIP names;
  - **wrong target:** another definition in the repository;
  - **related:** a definition linked to the target by `OVERRIDES`;
  - **outside:** the call goes to the standard library, a dependency or a local;
  - **unjudged:** SCIP records nothing at the site.
- **Precision:** correct over judged.
- **Candidate sets:** at the open sites whose true target is in the repository, the candidate set
  holds it 98% of the time. A model that chose perfectly among the candidates, and abstained
  everywhere else, would reach precision near 1.0.

```
cerag index .            # in the corpus copy
rust-analyzer scip . --output aho.scip
cerag graph infer calls --model baseline/same-file --scip aho.scip --report baseline-same-file.json
cerag graph infer calls --model deepseek/deepseek-v4.1-flash --cap 0.10 --ledger spend.jsonl \
  --scip aho.scip --report deepseek-v4.1-flash.json
```

## Results (Rust)

| Resolver | Sites | Chosen | Abstained | Judged | Correct | Wrong target | Outside | Precision | Enabled |
|---|---|---|---|---|---|---|---|---|---|
| `baseline/same-file` (no model: the candidate in the calling file, else the first) | 1,045 | 1,045 | 0 | 665 | 275 | 200 | 190 | 0.414 | no |
| `deepseek/deepseek-v4.1-flash` | 1,045 | 744 | 301 | 466 | 362 | 48 | 56 | 0.777 | no |

Reports: [baseline-same-file.json](baseline-same-file.json),
[deepseek-v4.1-flash.json](deepseek-v4.1-flash.json). The model run made 1,029 calls (16 prompts
were identical) and cost $0.0262 against a $0.10 cap ([spend.jsonl](spend.jsonl)). No reply was
refused or failed. Of the 744 chosen edges, 236 fall at sites where SCIP records nothing and are
unjudged.

The baseline is the bar a model must clear, and it fails the gate by a wide margin. Of its errors,
190 come from calls whose target is outside the repository, such as a standard-library method with
the same name as one in the crate. That is where a model must abstain.

The model nearly doubles the baseline's precision, mostly by abstaining (301 sites): calls leaving
the repository drop from 190 to 56 and wrong targets from 200 to 48. It still fails the gate (0.777
against 0.90), so model-resolved calls are not enabled for Rust. Most remaining errors are again
calls to the standard library or a dependency that the model attributed to a same-named method in
the crate. A stronger model, or candidates annotated with receiver types, would be the next things
to measure.

## Not measured

- **Other languages:** they have no SCIP indexer on the development machine (scip-python,
  scip-typescript, scip-java and scip-go are not installed). They are not measured, so not enabled.
- **SARIF flows:** no analyser is installed (CodeQL, Joern, Semgrep), so analyser flows are tested
  only with hand-written SARIF. Their tier follows the analyser's documented guarantee, not a
  measurement.
- **Inferred taint:** there is no labelled corpus of sources and sinks. Taint flows are findings for
  review, never proof, and the gate never treats their absence as evidence of safety.
