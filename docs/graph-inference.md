# Graph inference (BP-54)

Static analysis leaves gaps in dynamic code: calls through an unknown receiver, data that flows between
functions, and security sources and sinks no rule names. BP-54 fills some of those gaps. Each filled
gap is an edge with a tier, a rule and an origin. It sits beside the static graph and never replaces it.

| Part | Edge | Tier | Rule (extractor) | Requirement |
|---|---|---|---|---|
| Analyser flows | `FLOWS_TO`, `TAINTS` | by the analyser's guarantee | `analyser_flow` (`cerag-sarif-flows/1`) | GRA-025, GRA-035 |
| Model-resolved calls | `CALLS`, `INSTANTIATES` | `inferred` | `model_resolved` (`cerag-callsite-model/1`) | GRA-091 |
| Inferred taint | `TAINTS` | `inferred` | `inferred_taint_spec` (`cerag-taint-spec/1`) | GRA-094 |
| Module communities | none (a view) | `resolved` and `exact` input only | none | GRA-093 |
| Subgraph export | none (a file) | any, chosen by the caller | none | GRA-096 |

The first three parts are stored in one generation layer, `inference-v1`
(`crates/cerag-catalog/src/inference.rs`). `graph::load` applies this layer after the runtime and
service layers. Each publication is a new generation of the same commit. Inferred edges stay hidden
until a caller asks for them: the `graph` tool takes `min_tier: "inferred"` and the relations
`data_flow`, `data_sources`, `taints` and `tainted_by`, while `explain` labels each such edge by its
evidence kind (`model`, `analyser` or `inferred_taint`).

## Analyser flows (SARIF)

```
cerag graph infer sarif results.sarif [--repo DIR]
```

CERAG does no inter-procedural data-flow analysis itself (GRA-035). It reads SARIF 2.1.0 from CodeQL,
Joern or Semgrep:

- Every result with a code flow becomes a list of steps.
- Each step is anchored to the innermost symbol whose body spans its line, or to the file if no symbol does.
- Consecutive steps in different symbols become `FLOWS_TO` edges.
- A result from a security query (tagged `security`, or with a `security-severity`) also gives a
  `TAINTS` edge from the source's symbol to the sink's symbol.
- Locations outside the repository, and steps in files the generation does not index, are counted
  and dropped.
- A new import from an analyser replaces that analyser's earlier flows.

The tier follows what the analyser guarantees (`cerag_link::sarif::guarantee`):

| Analyser | Language | Tier | Why |
|---|---|---|---|
| CodeQL | C, C++, C#, Go, Java, Kotlin, Swift, Rust | `exact` | the database is built from the compiler's view of the program |
| CodeQL | Python, JavaScript, TypeScript, Ruby | `inferred` | call resolution approximates dynamic dispatch |
| Joern | any | `inferred` | heuristic call resolution, often without types |
| Semgrep | any | `inferred` | per-file taint (Community Edition), or approximate across files |
| other | any | `inferred` | no guarantee known |

No analyser is installed on the development machine, so imports are tested with hand-written SARIF
(`crates/cerag-link/tests/inference.rs`, `crates/cerag-tools/tests/inference.rs`).

## Model-resolved call sites

```
cerag graph infer sites [--language L] [--model ID]                 # count, and the cost estimate
cerag graph infer calls --model ID --ledger FILE [--cap USD] --scip index.scip [--record] [--report FILE]
cerag graph infer calls --model baseline/same-file --scip index.scip   # the no-model bar, free
```

**Sites.** An open site is a call or instantiation whose strongest edge is `candidate`, with 2 to 12
candidates. It also covers a site the link step left unresolved as "too many candidates" when 2 to 12
callables carry that name. A site that already has a `resolved` or `exact` edge is never offered.

**The prompt.** The model sees:

- the calling code (6 lines either side, masked for secrets);
- the candidates numbered, with their qualified names, locations and first lines.

It answers `{"choice": N}`, or `0` when the call targets something not listed or the code does not
tell. A number outside the list is refused.

**Recording.** A choice becomes an edge of tier `inferred` with rule `model_resolved`, beside the
candidates, and the layer records the model identifier. Files of the classes never sent to a model
(sensitive, generated, vendored, binary, lock) are left out. Replies are cached under
`$CERAG_HOME/inference`, so re-measuring costs nothing.

**Enablement.** With `--scip`, the choices are judged against a compiler-grade SCIP index of the same
commit (GRA-080), with the method of [accuracy.md](accuracy.md). `inferred` edges are judged on their
own, never mixed with stronger tiers at the same site. A language is enabled, meaning its edges are
applied to the graph, only when:

- at least 50 sites are judged (`--min-judged`), and
- precision reaches 0.90 (`--threshold`).

Calls of a language that is not enabled are stored but not applied. Precision is always printed and
written to the report before anything is enabled.

**Measured so far:** see [eval/bp54](eval/bp54/README.md).

## Inferred taint

```
cerag graph infer taint --specs specs.json        # [{"role": "source", "symbol": "web.py#param"}, ...]
cerag graph infer taint --model ID --ledger FILE [--cap USD] [--limit N]
cerag graph infer flows > flows.json              # for `cerag verify --taint flows.json`
```

Specifications come from two places:

- a file written by a person;
- a model. It is shown function names with their first lines, 80 per request, and marks sources,
  sinks and sanitisers.

Each specification must name a callable node, or it is dropped.

The flows are reachability, not data flow. A function that calls a source directly, and reaches a sink
through `resolved` or `exact` calls at most 3 deep without passing a sanitiser, gives a `TAINTS` edge
from the source to the sink. The edge has tier `inferred` and its evidence is the reading function's
call.

The verifier's G12 gate reports the flows that pass through changed files as `G12-inferred-taint`
warnings. These require a person's security review. They are findings, never proof of a vulnerability,
and an empty list is never evidence that a change is safe.

## Module communities

```
cerag graph communities [--json] [--limit N]
```

Files are the nodes. Two files are linked by their `resolved` and `exact` imports, calls,
instantiations, references and supertype edges, weighted by count. Candidate and inferred edges are
left out, so a guess never shapes a module. No model extracts anything (GRA-093).

Louvain modularity optimisation finds the communities, visiting nodes in a fixed order, so the result
is deterministic. Each community reports:

- its cohesion (inside weight over touching weight);
- its main directory and directory purity.

A community with purity below 0.8 across three or more directories is flagged as spanning
directories: there the graph shows a module that the directory tree does not.

## Subgraph export: `cerag-subgraph/1`

```
cerag graph export SYMBOL... [--depth 2] [--max-nodes 200] [--min-tier resolved] [--kinds CALLS,IMPORTS]
                             [--text-bytes 2000] [--out FILE]
```

The export walks breadth-first from the seeds, in both directions, along the chosen edge kinds. By
default it follows every kind except `CONTAINS` and `DEFINES`, and keeps edges at or above the
minimum tier. It is bounded at 2,000 nodes and 20,000 edges.

The format is JSON:

```json
{
  "format": "cerag-subgraph/1",
  "seeds": [0],
  "depth": 2,
  "min_tier": "resolved",
  "nodes": [
    {"id": 0, "key": "…", "kind": "function", "name": "Qualified.name", "path": "src/a.rs",
     "line": 12, "hops": 0, "text": "fn name(…) { … }"}
  ],
  "edges": [
    {"src": 0, "dst": 1, "kind": "CALLS", "tier": "resolved", "rule": "same_file",
     "path": "src/a.rs", "line": 14}
  ],
  "truncated": false
}
```

- **Node ids** are positions in `nodes`, in the order the walk reached them. The seeds come first.
- **`hops`** is the distance from the nearest seed.
- **`text`** is the definition's source: up to 80 lines from its line, or a file's head. It is masked
  for secrets and cut at `--text-bytes`. It is absent for files of the classes never sent to a model.
- **Edges** keep their tier and rule, so a consumer can drop guesses again.
- **`truncated`** says whether a budget stopped the walk.
