# Build environments (BP-35)

CERAG learns how to build and test each repository, and proves it by doing so in the sandbox (`docs/sandbox.md`). When nobody wrote a recipe down, it works one out. The code is in the crate `cerag-buildenv`. The commands are `cerag buildenv …`.

## Detection (ING-070)

A recipe has these fields:
- toolchain versions and the package manager;
- the commands `install`, `build`, `test`, `test_targeted`, `lint`, `format_check` and `typecheck`;
- required services and the registries the install step may reach.

Sources are read in the order below. For each field, the first source that has it wins, and the recipe records where every field came from.

1. **`.cerag.yaml`**, its `build:` section.
2. **CI workflow definitions**, from GitHub Actions and `.gitlab-ci.yml`.
   - Run steps are classified by the commands they run.
   - Steps that use secrets are dropped.
   - Jobs with service containers are skipped, and their services are recorded.
   - `setup-*` actions give toolchain versions, including from a build matrix. Pre-release and PyPy entries are left out.
3. **Development containers:** the image, the features, and the create commands.
4. **Tool-version files:** `.tool-versions`, `.python-version`, `.nvmrc`, `rust-toolchain(.toml)`, `go.mod` and others.
5. **Ecosystem conventions.** Cargo, npm, pnpm, Yarn, Bun, pip, uv, Poetry, Go, Maven, Gradle, and a Makefile's `test` target.

Detection reads files only and never runs repository code.

```bash
cerag buildenv detect --repo DIR
```

## Validation (ING-071) and build status (ING-073)

```bash
cerag buildenv validate --repo DIR [--rev REV] [--project RELATIVE_DIR] [--offline] [--loopback] [--synthesize] [--snapshot]
```

The recipe runs in a scratch clone at the commit (`$CERAG_HOME/buildenv/<repo>/work`), never in your checkout. It runs in two phases:
- **Install** goes through the egress proxy to the recipe's registries only, with package-manager scripts off.
- **Build and test** run with the network closed.

It succeeds when tests ran and behaved: at least one test ran, and the command passed or at most 2% of tests failed. Installation alone is never success.

Results are stored per commit range in `$CERAG_HOME/buildenv/<repo>/validations.jsonl`. A validation holds until the toolchain, the lockfiles, the install command or the recipe change.

`cerag buildenv status`, and the `build` field of the `index_status` tool, report one of these states:

| State | Meaning |
|---|---|
| validated | A recipe validated and still holds. |
| stale | Something changed since the recipe validated. |
| build unavailable | No recipe validated. Precise indexing and test execution are off, and tools say so. |
| unknown | Not validated yet. |

**Local servers.** Many test suites start servers on localhost, and the sandbox refuses that by default. On macOS the loopback interface is shared with your machine, so letting tests serve there also lets them reach services you run on localhost. `--loopback` allows it for one run, when you accept that.

For precise indexing of a nested project, `--project RELATIVE_DIR` runs detection and validation
at that project root. The report and scratch clone belong to that scope. See
[Precise graph and live navigation](precise-graph.md).

## Snapshots (ING-072)

`--snapshot` keeps a validated environment under `$CERAG_HOME/buildenv/snapshots/<key>/`. The key hashes the toolchain versions, the lockfiles and the install command. A snapshot holds:
- the workspace's dependency directories (`.venv`, `node_modules`);
- the sandbox home's package caches;
- a `Containerfile` that rebuilds the same environment as an image.

Virtual environments hold absolute paths, so they are restored only into the same scratch path. Caches are restored anywhere. Precise indexers, agent runs and verification reuse snapshots.

## Synthesis (ING-090)

With `--synthesize`, a proposer tries one command at a time in the sandbox when the detected recipe does not validate:
1. The environment (the workspace without `.git`, and the sandbox home) is snapshotted before each command.
2. After a failure, the environment is restored, so failed attempts leave nothing behind.
3. Commands that work are kept.
4. Synthesis succeeds only on a test command whose tests behave.

The output is the recipe and a container definition. There are two proposers:
- **Rule-based** (the default): ordered candidates per ecosystem, built from the repository's files and the detected hints.
- **Model-based**: asks a model for each next command, showing it the files, the hints and every attempt with the end of its output, labelled as untrusted data. Under the development budget it is exercised on recorded replies only.

## Synthetic tasks (EVAL-072)

```bash
cerag buildenv faults --repo DIR --out tasks.jsonl [--procedural N] [--combinations N] [--reverted N] [--seed N]
```

This needs a validated, snapshotted environment. Faults are injected and kept only when an existing test fails. There are four methods:
- **procedural:** one operator per site in non-test source files;
- **combination:** two kept faults in different files;
- **reverted pull request:** the source changes of a merged pull request, reversed;
- **model-written:** a model rewrites one line. This is exercised on recorded replies only.

Each task has a patch for `git apply`, the failing tests the output names, and `gating: false`. Synthetic tasks are for regression tracking and ranker training, never for gating.

## Evaluation (EVAL-080)

```bash
cerag buildenv eval --case NAME:LANGUAGE:KIND:DIR ... --out DIR [--offline] [--loopback]
```

This reports environment-setup success per language, through detection and then synthesis. `scripts/buildenv-fixtures.sh` makes small fixture projects for ecosystems with no public repository in the held-out set. Results are in `docs/eval/bp35/`.

## Named actions (CHG-041)

`Recipe::action(name, files)` gives the recipe's commands by name (`test`, `test_targeted`, `lint`, …), with `{files}` replaced by the quoted files. Other commands are allowed inside the sandbox and logged in its command log.
