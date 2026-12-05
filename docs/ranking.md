# Importance and the repository map (BP-18)

Every generation stores how important each file and symbol is, and `repo_map` uses it to show agents
the centre of a repository within a token budget. With a focus, a Personalized PageRank ranks what is
related to the focus instead (GRA-092).

Code: `crates/cerag-link/src/rank.rs` (PageRank, Personalized PageRank),
`crates/cerag-tools/src/tools/repo_map.rs` (ranking and budget fitting),
`crates/cerag-cli/src/graph_cmd.rs` (`cerag graph rank-ablation`).

## Importance (ING-051)

- **Graph.** Resolved and exact edges that say "uses": calls, instantiations, references, imports,
  inheritance and overrides. Candidate edges (name matches) are left out. Edges are aggregated per pair
  and weighted by `ln(1 + uses)`; self-loops are dropped.
- **Two levels.** The file graph (a file's symbols count as the file) and the node graph (files and
  symbols).
- **PageRank** with damping 0.85. Rank flows from a user to what it uses, so heavily used code ranks
  high. Mass on nodes without outgoing edges is spread uniformly. Iteration stops when the L1 change is
  below 1e-6 or after 100 rounds.
- **Stored** in the link table (format 5), scaled so that the mean is 1, with the weighted file graph
  for personalised ranking. `cerag graph stats` prints the file graph's size and the rounds taken.

Importance favours heavily used utilities; personalisation counters that when there is a focus.

## Personalised ranking (GRA-092)

A Personalized PageRank: a random walk over the file graph, in both directions (a focus file's
dependencies and its dependents are both related), that restarts at the seed files with probability
0.15. It runs by power iteration on the subgraph within three steps of the seeds, at most 20,000 files
and 30 rounds, at query time.

It is gated by the repository flag `retrieval.personalized_ranking` (owner BP-18, default on after
the ablation below; set it in `.cerag.yaml` under `flags`). The flag is read from the configuration
the generation was built with.

## `repo_map`

1. **Head:** a status entry (files, languages, projects), then up to 20 projects (BP-17).
2. **Files**, ranked:
   - without a focus: `(1 + ln(1 + importance))` × role (entry point ×3, readme ×2, tests ×0.3, other
     docs ×0.5);
   - with a focus and the flag on: the Personalized PageRank score from the focus's files, normalised
     to the highest, × role; importance breaks ties, so files the walk does not reach come last;
   - with a focus and the flag off: importance × role, with files under the focus ×4 and the rest
     ×0.5;
   - without a graph (a live scan): v0 (public symbol counts, entry points, depth, file classes).
3. **Symbols:** each file's six most important public symbols (node importance), shown in line order
   as signatures.
4. **Budget fitting.** Entries are taken in rank order up to the largest count whose costs fit the
   budget, found by binary search over the prefix sums of their costs. Room reserved for notes is
   then filled with further entries, with fewer symbols if needed. The envelope's measured size never
   exceeds `budget_tokens`, and, when there is more to show, is within 10% of it, for every token
   estimator (generic, Claude, GPT, Gemini).

The ranking used is stated in a note, and the flight recorder keeps the top 50 candidates with their
scores (`repo_map.rank` decision records, for `cerag explain` and replay).

## Ablation (exit criterion)

`cerag graph rank-ablation` replays a repository's history. Each query is a commit that changed 2 to
N indexed files, and one directory among them: `repo_map` is focused on that directory, and the
commit's other changed files outside it are the relevant set (files that change together are
related). Files outside the focus are ranked by each ranker; recall at 10 and 20 and the mean
reciprocal rank of the first relevant file are reported.

| Corpus | Queries | Ranker | Recall@10 | Recall@20 | MRR |
|---|---|---|---|---|---|
| This repository (Rust; commits of up to 20 files) | 22 | importance, or focus boost (flag off) | 0.026 | 0.068 | 0.122 |
| | | Personalized PageRank alone | 0.185 | 0.234 | 0.509 |
| | | `repo_map`, flag on | 0.185 | 0.241 | 0.469 |
| This repository (commits of up to 60 files) | 50 | importance, or focus boost | 0.036 | 0.081 | 0.245 |
| | | Personalized PageRank alone | 0.134 | 0.189 | 0.479 |
| | | `repo_map`, flag on | 0.134 | 0.195 | 0.462 |

Outside the focus, the focus boost does not change the order, so it ties with importance.

**How to read it.**
- The first version of the flag-on ranking multiplied importance by `1 + 4 × personalised score`.
  It reached recall@20 0.170 and MRR 0.351 on the first set: better than importance, worse than the
  walk alone. The ranking was changed to use the walk's score, with importance breaking ties, after
  seeing these numbers. The same small set chose and measured it, so it needs confirming on held-out
  repositories.
- This repository's history is short: 25 squash-merged commits, most of them large.
- Homebrew/brew (53,716 commits, Ruby) was tried and is not reported. Its Ruby graph has 4 resolved
  file-to-file edges, so importance is nearly uniform and the measure says nothing.
- Co-change is a proxy for relevance. Review of rankings by pilot-repository owners is still to be
  done (D12).

## Latency (exit criterion)

`repo_map` at 8,000 tokens, warm in-process engine, 50 calls per case
(`crates/cerag-tools/examples/latency.rs`), release build, Apple M1:

| Corpus | Case | p50 ms | p95 ms |
|---|---|---|---|
| 4,183 files (121 crates, 1.1 million lines; 2,927 linked) | no focus | 74.4 | 96.1 |
| | focus (a file's directory) | 74.9 | 84.8 |
| 14,726 files (10,600 linked, 948,152 symbols) | no focus | 303.8 | 360.5 |
| | focus | 299.0 | 381.7 |

The objective is p95 under 1 second at 8,000 tokens; the load average was about 3.5. A first version
took 470 ms and 848 ms at p95: it copied every symbol entry and built a symbol-importance map over all
nodes on each call. Borrowing the entries and scoring only the files that can be shown fixed both.
PageRank at index time takes well under a second on the larger corpus (62 rounds for files, 37 for
nodes); the 14,726-file index takes 163 s in all. A class M repository (100,000 files) is not
measured.

## Evidence

| Claim | Test |
|---|---|
| PageRank sums to one, ranks the most used first, converges; personalised ranking stays in the seed's neighbourhood and respects hops and size limits | `crates/cerag-link/src/rank.rs` unit tests |
| `repo_map` ranks the most used file first; follows the focus with the flag on and boosts the focus with it off | `crates/cerag-tools/tests/rank_tools.rs` |
| Budget fitting within 10% and never over, for every estimator at 600, 2,000 and 8,000 tokens | same, `budget_fitting_is_within_ten_percent_for_every_estimator` |

## Known limits

- Importance uses resolved edges only, so languages whose references resolve to candidates
  (dynamically typed Tier 2 languages) get little ranking signal.
- `search` does not use importance or personalised ranking yet; GRA-092 lists it as a signal for
  `search`, gated by the same ablation. Context packs (BP-19) use node importance as centrality in
  their utility, not personalised ranking.
- Symbol-level personalised ranking is not computed: the walk is over files, and symbols within a
  file are ordered by global importance.

## Trace-trained ranking experiment

The BP-48 proxy scores candidates in the existing rerank stage when a matching
local model is explicitly promoted. The default profile keeps its existing
order. The local [ablation](eval/bp48/README.md) rejected the candidate on
held-out packages. [Trace rankers](trace-rankers.md) describes the local
pointer, guardrails and synthetic interleaving.
