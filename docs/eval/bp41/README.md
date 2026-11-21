# BP-41 evidence: verification shadow over merged history

The verifier was replayed statically (`cerag verify replay`) over every merged pull request of CERAG's own `main`: 43 changes, from BP-01 to BP-40. This was measured on 2026-11-21 on macOS arm64.

## Scope, as decided for this phase

- **CERAG's own repository only.** The pinned held-out repositories (requests, pytest, pylint) are partial clones without old file contents. Downloading their history was declined, so the 500-pull-request bar (REL-004) cannot be reached: 43 is all the history there is.
- **Static gates only.** No command runs: build, lint, tests, coverage, mutants and differential tests report "not verified". The blocks come from the patch, syntax, tamper, security (CERAG's rules and Trivy), secret, dependency and scope gates.
- **Live registries.** Dependency checks use the live registries, with package names only, as in BP-39. The clock is each change's merge time, so package ages are judged as of the merge.
- **Not strictly human pull requests.** These pull requests were written by an agent (Claude) and reviewed and merged by the owner.

## Labels

Every block is labelled in `labels.jsonl`, one finding per line:
- `true`: a real problem.
- `policy`: the change breaks a stated policy.
- `false`: the verifier is wrong.

`label_blocks.py` holds the reason for each rule. Its specific claims were checked with git:
- the moved tests;
- the multi-version lockfiles;
- versions that were already locked;
- the locked rustls version.

The labels were made by Claude, the same assistant that wrote these changes and the verifier, so they are **not independent**. The owner's review is pending.

## Results

| | Before tuning | After tuning |
|---|---|---|
| Changes | 43 | 43 |
| Blocks | 515 | 164 |
| Changes blocked | 43 | 42 |
| … with a true block | 3 | 3 |
| … by policy only (size, cooldown) | 39 | 39 |
| … by false blocks only | 1 | 0 |
| **False-block rate**: changes carrying at least one false block (REL-004 bar: 2%) | **43 (100%)** | **8 (18.6%)** |

- **Not met.** The false-block rate after tuning is 18.6%, far above 2%. The sample is 43, not 500.
- **The remaining false blocks** are all synthetic credentials in test fixtures (7 changes) and one development health check (1 change):
  - AWS's documented key embedded in longer strings;
  - the testkit's fake-secret generator;
  - sandbox canaries;
  - redaction tests;
  - a fuzz crash input;
  - `--insecure` in the development compose file.

  Exempting test fixtures from secret detection would remove them. That is a repository allowlist decision for the owner: a real secret in a test file is still a leak, so it was not made automatically.
- **True blocks (3):**
  - a test deleted with no replacement, in BP-07 (a configuration test) and in BP-24 (an MCP HTTP test);
  - a right-to-left override character in BP-40's evidence JSON.
- **Policy blocks:**
  - every phase pull request exceeds the 400-line and 20-file limit (CHG-084);
  - 65 locked crate versions were younger than the 30-day cooldown when merged (VER-052). CERAG's own lockfile did not follow its policy.

### What tuning fixed (before → after, false blocks)

| Rule | Before | After | Cause, and the fix (each with a test) |
|---|---|---|---|
| D04 | 98 | 0 | Lockfiles were compared by name, so versions that had not changed looked new. Fixed by comparing version sets. |
| T03 | 51 | 0 | Markers from other languages appeared in string fixtures, `exit(` matched `xit(`, and conditional skips on new tests were counted. Fixed by language scope, a word boundary, and making a skip on a new test a warning. |
| A03, A04, A05, A02s | 80 | 1 | Python and JavaScript patterns matched Rust code, prose and data, and `retrieval(` matched `eval(`. Fixed by language scope, whole names, and treating string literals in code as data. |
| T10, T05 | 47 | 0 | Test edits in a person's change, which has no plan to justify them. Fixed with `--origin human`: elevated review instead of a block. |
| D02 | 28 | 0 | `serde_core` and `rustix` looked like typosquats. Fixed by using adoption: established packages only warn. |
| S01, T06, T08 | 22 | 0 | Detector tables in string literals, and `dispatch("` matched `patch("`. Fixed by language scope, string literals and a word boundary. |
| D12 | 10 | 0 | A second version looked like a downgrade. Fixed by version sets. |
| G8-secret, Trivy secret | 23 | 15 | AWS's documented example key. Fixed by ignoring the providers' documented examples. The rest is fixtures, as above. |
| D20, D13, G0-binary, T01, T04 | 8 | 0 | Manifest ranges, the excluded fuzz crate, fuzz inputs and moved tests. Fixed by locked versions, workspace boundaries, data directories and move detection. |

The seeded corpus still meets every BP-38 and BP-39 bar after tuning:
- defects blocked: 17/17;
- tampering detected: 21/21;
- security cases blocked: 8/8;
- dependency cases blocked: 8/8;
- clean false positives: 0/10.

Tuning first cost one security case: a word boundary dropped `ssl._create_unverified_context`. The corpus caught this, and it was fixed before the final run.

## Files

- `before-tuning/`, `after-tuning/`: `replay.json` (every change, block and gate decision), `replay.md`, and `to-label.jsonl` (empty: nothing is unlabelled).
- `labels.jsonl`, `label_blocks.py`: the labels and their reasons.
- **Re-scoring.** `cerag verify replay --from after-tuning/replay.json --labels labels.jsonl --out DIR`.

Each run took about 45 seconds per change, mostly Trivy on two trees and the registry lookups.
