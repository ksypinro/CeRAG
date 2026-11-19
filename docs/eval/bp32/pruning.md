# Goal-aware pruning (TOOL-065)

**Decision: keep off.** The local lexical pruner removes half the tokens of a long read, but it drops the line the goal is about in 30% of reads. A pruner that loses the answer that often costs an agent more than the tokens it saves. A model pruner was not trialled: BP-32 called no chat model.

## What was built

- **The `goal` argument.** `open` takes an optional `goal`. When the `pruning` layer is on, a first page of 60 lines or more is pruned.
- **What the pruner removes:** lines unrelated to the goal.
- **What stays intact:**
  - every pruned region is an elided region, with its start and end lines;
  - the result's range and citation still cover the whole read;
  - a note gives the count of pruned lines and says that `open` without a `goal` returns them.
- **The pruner itself** (`cerag_tools::prune`):
  - blocks are cut at blank lines;
  - each block is scored by the goal's terms, rarer terms across the range counting more;
  - it keeps the head of the range, the best blocks, and one line of context either side.
- **The layer** (`RetrievalLayers::pruning`) is off by default. With it off, a `goal` is accepted and a note says the read was not pruned.

## Trial (offline, `cerag eval prune`)

**Setup.**
- **Reads:** for each of the 300 repository-level queries, the gold file was opened with the query as the `goal`. 294 reads were long enough to prune.
- **The query** is the function's doc comment, which was removed from the code. The goal's words are therefore not next to the code, which is realistic for a goal that describes behaviour.
- **Tokens** are counted on the 221 reads that fit unpaged under the 20,000-token cap.

| Setting | Gold line kept | Gold line and next 4 kept | Lines kept | Tokens kept |
|---|---|---|---|---|
| Blocks within half the best score, at least the top 3 | 41.8% | 35.4% | 16.2% | 28.6% |
| Blocks within a quarter of the best score, at least the top 6 (shipped setting) | 70.1% | 62.2% | 34.9% | 49.9% |

The second setting was chosen after seeing the first setting's result on the same queries, so its numbers are optimistic. Rows: `runs/prune-v1/`, `runs/prune/`.

## What would change the decision

A pruner that keeps the gold line in at least 95% of reads while removing at least 40% of tokens, measured on a held-out set. The candidates are:
- a small model scoring blocks, behind the same interface;
- the lexical pruner with outline structure, keeping whole symbols rather than blank-line blocks.

Either needs a model run, or new work on the structural variant.

## Review

- Reviewer: _(to be signed)_
