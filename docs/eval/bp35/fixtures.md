# Environment-setup evaluation (EVAL-080)

## Per language

| Language | Repositories | Detected recipe validated | Synthesised | Success |
|---|---|---|---|---|
| go (fixture) | 1 | 0 | 0 | 0/1 |
| java (fixture) | 1 | 0 | 0 | 0/1 |
| javascript (fixture) | 1 | 1 | 0 | 1/1 |
| rust (fixture) | 1 | 1 | 0 | 1/1 |

## Per repository

| Repository | Language | Commit | Route | Tests (passed/failed/skipped) | Attempts | Minutes | Why not |
|---|---|---|---|---|---|---|---|
| rust-hello | rust | 2683c444c | detected recipe | 1/0/0 | — | 0.0 |  |
| js-hello | javascript | a0e5453e6 | detected recipe | 1/0/0 | — | 0.0 |  |
| go-hello | go | d5eb93d87 | failed | — | — | 0.0 | go is not installed here |
| java-hello | java | e19addc82 | failed | — | — | 0.0 | java is not installed here |
