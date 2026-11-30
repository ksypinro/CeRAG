# CI data and runtime evidence

BP-47 adds CI jobs, test outcomes, coverage and call reports. See the
[phase checks](eval/bp47/README.md) for measured test selection and open items.

## Ingest a local job

```sh
cerag ci ingest --repo . --commit "$(git rev-parse HEAD)" \
  --run make-ci-001 --job unit --status failed --failing-step tests \
  --log local-ci.log --junit junit.xml --lcov lcov.info
```

The command resolves the commit in the repository and writes to the SQLite catalogue
under `$CERAG_HOME/index`. It uses the repository's local catalogue name by default.
Pass `--name` to select the same name used for indexing. Jobs with the same `--run`
and commit belong to one execution. The stored ID in this example is
`local:make-ci-001`. Omit `--run` for a new execution. Re-ingesting the same named
job in the same run replaces that job and its reports in one transaction.

Statuses are `queued`, `running`, `passed`, `failed`, `cancelled`, `skipped` and
`unknown`. A failed job can record its failing step and log excerpt. The catalogue
stores a redacted excerpt of up to 4 KiB with class `X`, run provenance and the
suspected prompt-injection flag.

| Input | Stored data |
| --- | --- |
| `--junit FILE` | Class, case, outcome, optional source path and elapsed milliseconds |
| `--lcov FILE` | Hit lines. An explicit `TN` identifies the test |
| `--cobertura FILE` | Hit lines keyed by class filename |
| `--jacoco FILE` | Hit lines keyed by package and source filename |
| `--sarif FILE` | Rule, severity, first physical location and redacted message |

`--reports DIR` scans immediate regular files. Recognized names include
`junit.xml`, `lcov.info`, `cobertura.xml`, `jacoco.xml` and files ending in
`.sarif`. Each input is capped at 4 MiB, and one job can attach up to 16 reports.
Supply repository-relative paths in coverage reports. JaCoCo paths can require a
source-root mapping before they identify files in a repository. XML parsing limits
node count and nesting and disables DTD processing and external resolution.

## Code-host CI

```sh
cerag ci sync --from github.com/owner/repo --commit SHA
cerag ci sync --from gitlab.example.com/owner/repo --commit SHA \
  --api https://gitlab.example.com/api/v4
```

GitHub supplies workflow runs, jobs, steps, job logs and check runs. Sync reads all listed attempts
within the bounds of 25 per run and 100 per commit. Job timestamps distinguish earlier failures
from later retries. Attach a case report to each attempt to include it in test history and flakiness.
Both providers validate and encode repository segments before an authenticated request.
GitLab supplies pipelines, jobs and traces. The providers share the issuer and
credential configuration used by `issues sync`, including `--token-env` for a
named token variable. Hosted sources return typed metadata and bounded, redacted
diagnostics. Raw bodies are excluded from the HTTP cache and errors. GitHub's
approved HTTPS log storage redirects receive no API credentials. Import file
reports separately. Hosted archive extraction, background scheduling, server
catalogue support and portable CI backup remain open.

Query jobs with `cerag builds --commit SHA` or `cerag builds --run local:make-ci-001`.
Filter by status or exact job name. For MCP, discover `builds` through the
`progressive` profile. Failed test names are shown for jobs with JUnit results.

## History

The catalogue matches exact JUnit class and case names and checks the source path
when present. `tests.include_history` uses the indexed case and its qualified module
name. Use `history_window` from 1 to 100 outcomes, with a default of 20. The tool
returns counts for the window and up to five recent statuses and durations. Each history outcome
flags suspected prompt injection in its CI text. Builds carry the same flag for their displayed CI text. File-level
test groups and provider-specific case names without a matching indexed case have
no history result.

The estimate compares adjacent pass/fail outcomes within each commit and job-name
group in the window. Flakiness is the number of pairs that disagree divided by the
number of pairs. Skipped outcomes are excluded from the comparison. The estimate is
absent when there are no comparable pairs. Changes to the external build environment
can also cause different outcomes for the same commit and job name.

## Runtime graph

```sh
cerag graph runtime --ref HEAD
cerag graph runtime --ref HEAD --test 'tests/test_api.py#Case.test_get'
cerag graph runtime --ref HEAD --from OLD_REF
```

The command attaches evidence after indexing. It uses a detached checkout and
a successful, applicable build-environment validation for instrumented runs.
When installation is needed, use a validated snapshot. The sandbox runs with
the network closed. A sample has a 120-second wall and CPU limit, a 4 MiB
per-file and retained output limit and an 8 MiB output kill limit. Python
caps recorded points and calls at 8,000. The combined attachment accepts up
to 200,000 points, with a 64 MiB source read budget.

| Runner | Evidence |
| --- | --- |
| Python unittest and pytest | Executed lines and calls from standard-library line tracing and profiling |
| JavaScript with Node's native test runner | V8 hit lines for the entire test file. A case selector is rejected. |
| Rust via Cargo and llvm-tools | Hit lines from one exact test selector or integration test binary |

CI coverage with an unambiguous test name contributes `COVERS` edges to the
executed file and overlapping symbols. Aggregate reports keep line ranges
without attributing them to individual tests. Use one report per case with
a test name for per-test CI coverage. The tests and impact tools rank cases
using these edges as inferred coverage. The Python report is generated inside
the test process. A claimed call must match indexed Python source and a
callee definition line. Plausible claims carry tier `inferred` and evidence
kind `reported`. Exact observed calls require independent collection and
remain open. Rebuild runtime attachments created before this review.

`--from` carries evidence from an indexed ancestor of the same repository.
Git hunks shift unchanged lines. Changed and deleted lines, moved paths and
coverage of changed test files are dropped. Call reports stay with the commit where they were collected. Use explicit samples on slow suites or collect
reports out of band and ingest their coverage.
