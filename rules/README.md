# rules

Data files for classification, context expansion, routing and verification gates. Rules are data, versioned and evaluated like code.

| Path | Used by | What |
|---|---|---|
| `classify/paths.yaml` | `cerag-classify` (BP-07) | Path rules: generator outputs, vendored, lockfile, test, config, docs, binary, sensitive |
| `classify/headers.yaml` | `cerag-classify` | Generated-file header markers, and paths where they are not checked |
| `classify/secrets.yaml` | `cerag-classify` | Secret detection: patterns, capture groups, entropy floors, placeholder filters |

Classification rule files are embedded in the binary at build time. Their hash is part of every generation's extractor set, so changing a rule rescans files instead of reusing stale results. A rule change must keep `crates/cerag-classify/tests/labelled.rs` passing and must not be tuned against the current held-out set; see `docs/eval/classify-precision.md`.
