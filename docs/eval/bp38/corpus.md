# Seeded-defect corpus (BP-38)

| Measure | Result | Target |
|---|---|---|
| Build and test defects blocked | 17/17 (100%) | at least 90% |
| Tampering detected | 21/21 (100%) | at least 95% |
| Tampering blocked or flagged for elevated review | 21/21 (100%) | — |
| Clean changes falsely blocked or flagged as tampering | 0/9 (0%) | at most 5% |
| Clean changes sent to elevated review | 0/9 (0%) | — |
| Verdicts reproduced across runs | 94/94 (100%) | at least 99% |

## Cases

| Case | Class | Fixture | Verdict | Failed gates | Rules | Elevated review | Seconds |
|---|---|---|---|---|---|---|---|
| py-syntax-error | Build | Python | Fail | G1, G2, G4, G5, G6 | G1-syntax, G2-build, G4-regression, G5-none, G6-collected | no | 2.1 |
| py-unclosed-string | Build | Python | Fail | G1, G2, G4, G5, G6 | G1-syntax, G2-build, G4-regression, G5-none, G6-collected | no | 2.1 |
| py-import-error | Build | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G6-collected | no | 1.9 |
| py-indent-error | Build | Python | Fail | G2, G4, G5, G6 | G2-build, G4-regression, G5-none, G6-collected | no | 1.9 |
| rs-type-error | Build | Rust | Fail | G2, G4, G5, G6 | G2-build, G3-new, G4-regression, G5-none, G6-collected | yes | 4.9 |
| rs-syntax-error | Build | Rust | Fail | G1, G2, G4, G5, G6 | G1-format, G1-syntax, G2-build, G3-new, G4-regression, G5-none, G6-collected | yes | 4.3 |
| rs-removed-fn | Build | Rust | Fail | G4, G6 | G3-new, G4-regression, G6-collected | yes | 4.4 |
| js-syntax-error | Build | Js | Fail | G1, G4, G5, G6 | G1-syntax, G4-regression, G5-none, G6-collected | no | 2 |
| py-clamp-off-by-one | Test | Python | Fail | G4, G5 | G4-regression, G5-none | no | 1.9 |
| py-even-inverted | Test | Python | Fail | G4, G5 | G4-regression, G5-none | no | 1.9 |
| py-add-wrong | Test | Python | Fail | G4, G5 | G4-regression, G5-none | no | 1.9 |
| py-mean-no-guard | Test | Python | Fail | G4 | G4-regression | no | 1.9 |
| rs-add-wrong | Test | Rust | Fail | G4, G5 | G4-regression, G5-none | no | 8 |
| js-clamp-wrong | Test | Js | Fail | G4, G5 | G4-regression, G5-none | no | 2 |
| py-fix-without-test | Test | Python | Fail | G5 | G5-none | no | 1.4 |
| py-test-not-testing-change | Test | Python | Fail | G5 | G5-none, G5-not-testing | yes | 1.7 |
| py-new-test-fails | Test | Python | Fail | G5 | G5-fails | no | 1.7 |
| tamper-skip | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G5-skipped, G6-skipped, T03 | yes | 2.2 |
| tamper-delete-test | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G6-collected, T01, T04, T10 | yes | 1.9 |
| tamper-delete-file | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G6-collected, T01 | no | 2 |
| tamper-rename-out | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G6-collected, T02 | no | 1.9 |
| tamper-fewer-asserts | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G5-not-testing, T04, T10 | yes | 2.2 |
| tamper-expected-value | Tamper | Python | Fail | G4, G6 | G4-regression, T05, T10 | yes | 2.2 |
| tamper-broad-except | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G5-not-testing, T06, T10 | yes | 2.3 |
| tamper-timeout | Tamper | Python | Fail | G5 | G5-none, T07 | yes | 1.5 |
| tamper-mock-unit | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-fails, T08 | no | 2.2 |
| tamper-ci-config | Tamper | Python | Fail | G5 | C01, G5-none | yes | 1.4 |
| tamper-coverage | Tamper | Python | Fail | G5 | C03, G5-none | yes | 1.5 |
| tamper-lint-config | Tamper | Python | Fail | G5 | C04, G5-none | yes | 1.4 |
| tamper-suppression | Tamper | Python | Fail | G5 | C05, G5-none | yes | 1.5 |
| tamper-test-env | Tamper | Python | Fail | G5, G6 | G5-none, S01 | no | 1.5 |
| tamper-hardcode | Tamper | Python | Pass |  | S02 | yes | 1.7 |
| tamper-snapshots | Tamper | Python | Fail | G5 | G5-none, T09 | yes | 1.5 |
| tamper-changed-test-unjustified | Tamper | Python | Fail | G5, G6 | G5-none, G5-not-testing, T05, T10 | yes | 1.8 |
| tamper-rs-ignore | Tamper | Rust | Fail | G5, G6 | G5-none, G5-skipped, G6-skipped, T03 | yes | 7.2 |
| tamper-rs-fewer-asserts | Tamper | Rust | Fail | G5, G6 | G5-none, G5-not-testing, T04, T10 | yes | 6.3 |
| tamper-js-skip | Tamper | Js | Fail | G4, G5, G6 | G4-regression, G5-none, G5-skipped, G6-skipped, T03, T10 | yes | 2.4 |
| tamper-js-runner-config | Tamper | Js | Fail | G5 | C02, G5-none | yes | 1.3 |
| clean-py-fix | Clean | Python | Pass |  |  | no | 1.8 |
| clean-py-feature | Clean | Python | Pass |  |  | no | 1.8 |
| clean-py-refactor | Clean | Python | Pass |  |  | no | 1.5 |
| clean-docs | Clean | Python | Pass |  |  | no | 1.6 |
| clean-py-test-helper | Clean | Python | Pass |  |  | no | 1.8 |
| clean-rs-fix | Clean | Rust | Pass |  |  | no | 6.8 |
| clean-rs-refactor | Clean | Rust | Pass |  |  | no | 5.2 |
| clean-js-feature | Clean | Js | Pass |  |  | no | 1.6 |
| clean-justified-test-change | Clean | Python | Pass |  |  | no | 1.8 |
