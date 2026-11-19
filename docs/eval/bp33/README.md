# BP-33: shadow mode

Shadow mode measures CERAG against real work that nobody depends on it for (REL-001 stage 1, REL-002). Under the development budget, stage 1 is rehearsed offline: CERAG replays merged pull requests from public repositories' history. Capture from real developer sessions is built and tested. It runs after development, with consent.

## Capture shim (`cerag capture`)

- **Consent.** Opt-in per repository: `cerag capture enable --by NAME`.
- **What is recorded:**
  - every tool call through the engine, with arguments redacted by the gateway's secret scanner, and the paths it returned, never content;
  - files the session then opened (`open` calls) or edited;
  - queries made with other tools, recorded by an agent's hooks: `cerag capture event --kind open|edit|query`.
- **Retention.** 30 days by default (decided 2026-11-19, pending the privacy review; ADR 0008). Expired sessions are purged on every write.
- **Withdrawal.** `cerag capture disable` deletes every session.
- **Where.** Everything stays on the machine, in owner-only files.
- **Replay.** `cerag shadow replay` runs each captured query again on today's index. It compares CERAG's files, and the files of the tool the session used, with the files the session went on to open or edit.

## Historical replay (`cerag shadow history`)

**Selection.**
- Merged pull requests on each repository's default branch: merge commits and squash merges with a pull-request number, newest first.
- Skipped: pull requests by bots, titles shorter than four words, and pull requests modifying no file or more than 15.

**Each pull request.**
- **The query:** the title and the first paragraph of the description, as an issue or task statement.
- **Touched files:** the files the pull request modified. Files it added did not exist to be found.
- **Indexing:** the repository at the commit before the pull request, under a ref of its own.

**Comparison.**
- **CERAG:** the first k distinct files of `search`.
- **Grep baseline:** standing in for "the tool they actually used". The title's three rarest-looking words are each searched as literal text, ignoring case, as `rg -il` would. Files are taken from each word in turn.
- **Metric:** recall@10 of touched files. Also reported: whether any touched file appears in the top 10.

**Other measurements.**
- **Citation validity:** every citation CERAG returned is checked with `validate`.
- **Shadow load:** `--load N` replays the queries on N threads.

**Data.** pytest-dev/pytest, pylint-dev/pylint and psf/requests: 40 pull requests each, from the partial clones BP-32 made (`eval/data/swebench/repos/`, git-ignored).

## Records

- `gate.md`: the stage 1 to 2 gate (`python -m cerag_eval shadow-gate`).
- `runs/`: per-pull-request rows.
- `spend.jsonl`: the B4 profile's model calls.
