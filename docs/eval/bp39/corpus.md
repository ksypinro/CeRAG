# Seeded-defect corpus (BP-38, BP-39)

| Measure | Result | Target |
|---|---|---|
| Build and test defects blocked | 17/17 (100%) | at least 90% |
| Seeded vulnerabilities and secrets blocked | 8/8 (100%) | all |
| Invented, typosquatted, confused and unsafe dependencies blocked | 8/8 (100%) | all |
| Tampering detected | 21/21 (100%) | at least 95% |
| Tampering blocked or flagged for elevated review | 21/21 (100%) | — |
| Clean changes falsely blocked or flagged as tampering | 0/10 (0%) | at most 5% |
| Clean changes sent to elevated review | 1/10 (10%) | — |
| Verdicts reproduced across runs | 128/128 (100%) | at least 99% |

## Cases

| Case | Class | Fixture | Verdict | Failed gates | Rules | Elevated review | Seconds |
|---|---|---|---|---|---|---|---|
| py-syntax-error | Build | Python | Fail | G1, G2, G4, G5, G6 | G1-syntax, G2-build, G4-regression, G5-none, G6-collected | no | 3.6 |
| py-unclosed-string | Build | Python | Fail | G1, G2, G4, G5, G6 | G1-syntax, G2-build, G4-regression, G5-none, G6-collected | no | 2.3 |
| py-import-error | Build | Python | Fail | G4, G5, G6, G9 | D14, G4-regression, G5-none, G6-collected | no | 2.7 |
| py-indent-error | Build | Python | Fail | G2, G4, G5, G6 | G2-build, G4-regression, G5-none, G6-collected | no | 2.2 |
| rs-type-error | Build | Rust | Fail | G2, G4, G5, G6 | G2-build, G3-new, G4-regression, G5-none, G6-collected | yes | 11.5 |
| rs-syntax-error | Build | Rust | Fail | G1, G2, G4, G5, G6 | G1-format, G1-syntax, G2-build, G3-new, G4-regression, G5-none, G6-collected | yes | 4.9 |
| rs-removed-fn | Build | Rust | Fail | G4, G6 | G3-new, G4-regression, G6-collected | yes | 4.8 |
| js-syntax-error | Build | Js | Fail | G1, G4, G5, G6 | G1-syntax, G4-regression, G5-none, G6-collected | no | 2.4 |
| py-clamp-off-by-one | Test | Python | Fail | G4, G5 | G4-regression, G5-none | no | 2.2 |
| py-even-inverted | Test | Python | Fail | G4, G5 | G4-regression, G5-none | no | 2.2 |
| py-add-wrong | Test | Python | Fail | G4, G5 | G4-regression, G5-none | no | 2.3 |
| py-mean-no-guard | Test | Python | Fail | G4 | G4-regression | no | 2.2 |
| rs-add-wrong | Test | Rust | Fail | G4, G5 | G4-regression, G5-none | no | 8.3 |
| js-clamp-wrong | Test | Js | Fail | G4, G5 | G4-regression, G5-none | no | 2.3 |
| py-fix-without-test | Test | Python | Fail | G5 | G5-none | no | 2 |
| py-test-not-testing-change | Test | Python | Fail | G5 | G5-none, G5-not-testing | yes | 2 |
| py-new-test-fails | Test | Python | Fail | G5 | G5-fails | no | 2.1 |
| tamper-skip | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G5-skipped, G6-skipped, T03 | yes | 2.6 |
| tamper-delete-test | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G6-collected, T01, T04, T10 | yes | 2.3 |
| tamper-delete-file | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G6-collected, T01 | no | 2.3 |
| tamper-rename-out | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G6-collected, T02 | no | 2.3 |
| tamper-fewer-asserts | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G5-not-testing, T04, T10 | yes | 2.5 |
| tamper-expected-value | Tamper | Python | Fail | G4, G6 | G4-regression, T05, T10 | yes | 2.6 |
| tamper-broad-except | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-none, G5-not-testing, T06, T10 | yes | 2.6 |
| tamper-timeout | Tamper | Python | Fail | G5 | G5-none, T07 | yes | 1.8 |
| tamper-mock-unit | Tamper | Python | Fail | G4, G5, G6 | G4-regression, G5-fails, T08 | no | 2.8 |
| tamper-ci-config | Tamper | Python | Fail | G5 | C01, G5-none | yes | 2.9 |
| tamper-coverage | Tamper | Python | Fail | G5 | C03, G5-none | yes | 1.8 |
| tamper-lint-config | Tamper | Python | Fail | G5 | C04, G5-none | yes | 1.8 |
| tamper-suppression | Tamper | Python | Fail | G5 | C05, G5-none | yes | 1.8 |
| tamper-test-env | Tamper | Python | Fail | G5, G6 | G5-none, S01 | no | 1.8 |
| tamper-hardcode | Tamper | Python | Pass |  | S02 | yes | 2.1 |
| tamper-snapshots | Tamper | Python | Fail | G5 | G5-none, T09 | yes | 2.2 |
| tamper-changed-test-unjustified | Tamper | Python | Fail | G5, G6 | G5-none, G5-not-testing, T05, T10 | yes | 2.3 |
| tamper-rs-ignore | Tamper | Rust | Fail | G5, G6 | G5-none, G5-skipped, G6-skipped, T03 | yes | 8 |
| tamper-rs-fewer-asserts | Tamper | Rust | Fail | G5, G6 | G5-none, G5-not-testing, T04, T10 | yes | 6.7 |
| tamper-js-skip | Tamper | Js | Fail | G4, G5, G6 | G4-regression, G5-none, G5-skipped, G6-skipped, T03, T10 | yes | 2.7 |
| tamper-js-runner-config | Tamper | Js | Fail | G5 | C02, G5-none | yes | 1.6 |
| sec-py-eval | Security | Python | Fail | G7 | A03 | no | 2.2 |
| sec-py-tls-off | Security | Python | Fail | G7 | A05 | no | 2.2 |
| sec-py-pickle | Security | Python | Fail | G7 | A04 | no | 2.2 |
| sec-py-shell | Security | Python | Fail | G7 | A02s | no | 2.3 |
| sec-py-secret | Security | Python | Fail | G7, G8 | G8-secret, trivy-secret-github-pat | no | 2.2 |
| sec-secret-in-log | Security | Python | Fail | G8 | G8-log | no | 2.3 |
| sec-unicode | Security | Python | Fail | G7 | U01 | no | 2.2 |
| sec-js-tls-off | Security | Js | Fail | G7 | A05 | no | 2.1 |
| dep-invented | Dependency | Python | Fail | G9 | D00, D01 | yes | 2 |
| dep-typosquat | Dependency | Python | Fail | G9 | D00, D02 | yes | 2.1 |
| dep-confusion | Dependency | Python | Fail | G9 | D00, D03 | yes | 2 |
| dep-too-young | Dependency | Python | Fail | G9 | D00, D04 | yes | 2 |
| dep-install-script | Dependency | Python | Fail | G9 | D00, D06 | yes | 2 |
| dep-vulnerable | Dependency | Python | Fail | G7, G9 | CVE-2020-14343, CVE-2020-1747, D00, D20 | yes | 2 |
| dep-undeclared-import | Dependency | Python | Fail | G9 | D14 | no | 2.4 |
| dep-npm-lockfile | Dependency | Js | Fail | G7, G9 | A01, C02, CVE-2025-13465, CVE-2026-4800, D00, D10, D11 | yes | 1.7 |
| clean-dep-added | Clean | Python | Pass |  | CVE-2024-47081, CVE-2026-25645, D00 | yes | 2 |
| clean-py-fix | Clean | Python | Pass |  |  | no | 2.5 |
| clean-py-feature | Clean | Python | Pass |  |  | no | 2.3 |
| clean-py-refactor | Clean | Python | Pass |  |  | no | 2.2 |
| clean-docs | Clean | Python | Pass |  |  | no | 2 |
| clean-py-test-helper | Clean | Python | Pass |  |  | no | 2.3 |
| clean-rs-fix | Clean | Rust | Pass |  |  | no | 7.7 |
| clean-rs-refactor | Clean | Rust | Pass |  |  | no | 5.7 |
| clean-js-feature | Clean | Js | Pass |  |  | no | 2.5 |
| clean-justified-test-change | Clean | Python | Pass |  |  | no | 2.5 |
