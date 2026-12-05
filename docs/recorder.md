# Flight recorder, diagnostics and replay

Implements BP-57 (NFR-040 to NFR-043, EVAL-060, EVAL-062, EVAL-071, EVAL-083). Code:
`crates/cerag-telemetry` (`recorder`, `metrics`, `span_file`), `crates/cerag-cli/src/debug_cmd.rs`, and
`eval/src/cerag_eval` (`recorder`, `ledger`, `replay`, `issues`).

The recorder exists so that one paid run can be explained and re-used. Every run writes a **run
bundle**. A bundle answers "why did this fail", and it lets a fix be checked by replay, at no cost.

## Recording

| What | How |
|---|---|
| Any `cerag` command or `cerag mcp` | `CERAG_RECORD=<dir>`. Tools then run in the calling process, not in the daemon, so the bundle is complete |
| An evaluation run | Always on: `python3 -m cerag_eval run` writes `<out>/bundles/<task>.<profile>.<harness>.s<seed>/` (`--no-record` turns it off) |
| The daemon | Keeps the most recent 4,096 events and decision records in memory. `cerag debug bundle` writes them out, and so does an internal error (to `$CERAG_HOME/debug/`, at most once a minute) |
| Nothing at all | `CERAG_RECORD=off` |

`CERAG_RECORD_TAG` labels every record of a process, for example with the task and seed.

## Run bundle

```text
<bundle>/
  manifest.json        task, gold files, profile, harness, seed, model, prices, workspace, the cerag build
  processes.jsonl      one line per cerag process: version, tools version, tool-manifest hash
  events.jsonl         one structured record per event (schema version 1)
  decisions.jsonl      why: one record per routing, ranking, cap and page decision
  spans.jsonl          OpenTelemetry-shaped spans (also exported over OTLP when an endpoint is set)
  metrics/<pid>.json   counters and histograms per cerag process
  metrics.json         the merged snapshot (`cerag debug metrics <bundle>`, or the harness at the end)
  cassette/index.jsonl the order of tool and model exchanges
  cassette/tools/<hash>.json   a tool call's arguments and the envelope it returned
  cassette/model/<hash>.json   a model request and its replies
  blobs/<hash>.txt     tool results as the model saw them
  ledger.json          the cost of every model call in the run
  result.json          the graded result row and the answer
  issues.json          written by the issue finder
```

**Content.** Logs and spans never carry content (`docs/telemetry.md`). The bundle is the trace store: it
holds queries, paths and tool results. CERAG's tool results reach it only as the envelope the agent was
given, which is already redacted; a test seeds secrets and searches every file of the bundle for them.
The shell tools of profile B0 return file content as it is, so a B0 bundle is as sensitive as the
repository. Bundles are never written unless asked for, and the daemon's ring holds no tool results.

### Events

Every event has `v`, `ts_ms`, `pid`, `seq`, `component`, `event`, and `tag` when set.

| Event | Written by | Fields |
|---|---|---|
| `tool_called` | `cerag` | `tool`, `request_hash`, `status`, `error_class`, `parameter`, `duration_ms`, `stages` (name to ms), `trace_id`, `span_id`, `generation`, `served_by`, `freshness`, `lag_commits`, `lag_seconds`, `results`, `omitted`, `result_tokens`, `result_bytes`, `cursor`, `decisions`, `decisions_dropped` |
| `harness_tool_called` | harness | `tool`, `args`, `status`, `duration_ms`, `result_chars`, `result_blob` |
| `model_called` | harness | `model`, `turn`, `request_hash`, `input_tokens`, `output_tokens`, `usd`, `stop_reason`, `duration_ms`, `tool_uses` |
| `run_aborted` | harness | `reason` |

Stages of a tool call: `validate`, `resolve`, `load_shards`, `fetch`, `fuse`, `render`.

### Decision records

Each has `tool`, `request_hash`, `trace_id`, `kind` and `data`. At most 64 per call; more are counted in
`decisions_dropped`.

| Kind | From | Data |
|---|---|---|
| `route` | `search` | the query, the mode, the class, the paths, whether one rule decided, whether the caller overrode it, the filters |
| `candidates` | `search` | per retrieval path: the count and the top 50 places with scores |
| `fused` | `search` | the fused ranking: the count and the top 100 places with rank and score |
| `page` | `search` | what was returned, what was left out (up to 100 places), the limit, the token cap, tokens used, and `stopped_by`: `end`, `limit` or `tokens` |
| `cap` | every tool | returned, omitted, total, tokens used, whether the cap stopped the page |

Later phases add their own kinds: context-pack inclusion (BP-19), citation checks (BP-20), verifier gates
(BP-38).

### Metrics

`name{label=value,…}`. Counters: `tool.calls{tool,status}`, `tool.errors{tool,class}`,
`tool.cursor_followed{tool}`, `cache.shards{result}`, `recorder.decisions_dropped`. Histograms:
`tool.duration_ms{tool}`, `tool.stage_ms{tool,stage}`, `tool.tokens_returned{tool}`,
`tool.results_returned{tool}`, `tool.results_omitted{tool}`, `search.candidates{path}`,
`index.lag_seconds`. Model tokens and cost are in `model_called` events and `ledger.json`. BP-27 adds
objective latencies, quality proxies, gauges and the server's metrics; the full list is in
`docs/observability.md`, and `cerag observe slo BUNDLE` reports a bundle against the objectives.

## Replay

| Mode | Command | What it does | Cost |
|---|---|---|---|
| tools | `cerag replay <bundle> [--repo DIR]` | Runs the recorded tool calls against this build and index and reports every call whose result changed: `results_changed`, `order_changed`, `content_changed`, `route_changed`, `omitted_changed`, `now_fails`, `now_succeeds`, `error_changed`. Exit 0 identical, 1 different | none |
| model | `python3 -m cerag_eval replay <bundle> --mode model` | Runs the agent loop again with the model served from the cassette and the tools executed for real, then grades it. Stops at the first request that was never recorded and reports the turn, the tool whose result changed and a diff | none |
| retrieval | `python3 -m cerag_eval replay <run dir> --mode retrieval [--override JSON] [--cerag BIN]` | Runs the recorded `search` and `symbol` queries again, with argument overrides or another binary, and grades both sides against gold files: gold recall, MRR, tokens | none |

- A tools replay on the build and generation that made the bundle is identical; the report says when the
  generation differs. Calls that carry a cursor are skipped, because cursors are signed and expire.
- A model replay needs a run of the in-house shell harness. External CLIs call their own model.
- A fix that changes what the model sees (a result, a description) makes the model replay diverge at that
  turn. That is the signal to confirm the fix on a few live tasks.

## Issue finder

`python3 -m cerag_eval issues <run dir>...` writes `issues.json` and `issues.md`: classes ranked by failed
runs, each issue with its run, trace ID, evidence and the replay command that reproduces it.

| Class | Detected by |
|---|---|
| retrieval miss | a failed run in which no gold file was among any candidates, results or opened files |
| ranking miss | a gold file was among the candidates and ranked below everything returned |
| cut by cap | a gold file was ranked inside the requested page and left out by the token cap |
| wrong route | a search found nothing on its route while another route found a gold file; or the route differs from a labelled one |
| wrong tool | the first tool differs from the labelled tool; or a shell tool was used where CERAG's tools were offered |
| unused evidence | a gold file was returned or opened and never cited |
| wrong answer with evidence | a gold file was cited and the answer was still graded wrong |
| stale index | a call was answered by an index behind HEAD |
| tool error | a tool returned an error, grouped by tool and error class |
| loop | the same call three times or more; or results repeatedly omitted and no cursor followed |
| budget exhausted | the run ended on its tool-call, time or cost budget |
| slow stage | a call over its latency objective, with the stage that took longest |
| harness fault | the harness, the container or the grader failed |

The retrieval and evidence classes are exclusive: a failed run gets the first that applies, which names
the earliest layer that lost the gold file. `eval/tests/test_issues.py` seeds one fault per class.

## Spend ledger and budget guard

The ledger is one file (`$CERAG_LEDGER`, default `~/.cerag/ledger.json`) that persists across runs. It
holds the cap ($20 by default, implementation plan Section 1.5) and every paid model call.

- `run` and `toolsel` send every paid call through the guard. They need `--price-in` and `--price-out`.
- Before a call is sent, its worst case is priced: input estimated at three characters per token, plus
  the output limit. If that would pass the cap or the step ceiling (`--step`, `--step-ceiling`), the call
  is refused, nothing is sent, and the whole run stops.
- `--tokens-per-run` gives the measured tokens per task run; the run does not start if its estimate does
  not fit.
- A missing price is an error. A ledger with entries keeps its cap.
- External CLIs call their own model and cannot be stopped by the guard, so they need `--subscription`.
- `python3 -m cerag_eval ledger` shows the cap, the spend per step and what is left.

## Overhead

`cargo test -p cerag-tools --release --test recorder -- --ignored --nocapture` on the test fixture
(calls of about 1 ms, Apple M1): the default ring mode is within measurement noise of the recorder
turned off (−3.7% at p50); bundle mode adds about 85 µs per call.

## Governed training and audit exports

BP-48 reads recorder bundles through the evaluation harness. A trusted
collector supplies the tenant, repository, user and session in the manifest.
The export checks repository opt-in, grants and the 30-day window and derives
behaviour labels without copying transcript text. See
[trace rankers](trace-rankers.md) for the dataset and failure-audit workflow.
