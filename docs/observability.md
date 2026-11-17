# Production observability and cost accounting (BP-27)

Dashboards, alerts and cost attribution for everything the server does, built on the BP-05 telemetry
(spans, events, the cost meter) and the BP-57 flight recorder (metrics, decision records).

Code:
- `crates/cerag-telemetry/src/`:
  - `slo.rs`: objectives, burn-rate alerts, Prometheus rules and Grafana dashboards;
  - `metrics.rs`: gauges, exact bucket counts, the Prometheus exposition and the scrape endpoint;
  - `explain.rs`: explanation records kept for a period;
  - `showback.rs`: the cost ledger, showback, budgets and reconciliation.
- `crates/cerag-server/src/showback.rs`: storage attribution per repository.
- `crates/cerag-cli/src/observe_cmd.rs`: `cerag observe` and `cerag cost`.
- `deploy/observability/`: the generated Prometheus rules and Grafana dashboards.
- `eval/src/cerag_eval/report.py`: the cost-quality frontier and the efficiency table.

## Objectives and alerts (NFR-041, NFR-044)

One catalogue (`slo::catalogue`) lists every objective. The Prometheus rules, the Grafana dashboards
and the in-process engine are all generated from it, so an objective cannot have a panel without an
alert, or the reverse.

| Objectives | Requirement | Indicator | Target |
|---|---|---|---|
| The 13 operations of Section 19.1, p95 and p50 | NFR-001 | `objective.duration_ms{op}` (search split by mode) within the threshold; cold starts are node calls that read object storage (`fleet.call_ms{tier=origin}`) | 95% / 50% |
| The same, in local mode | NFR-002 | The daemon's own metrics | 95% / 50% |
| A node within its measured capacity | NFR-003 | `fleet.calls` per second per node at most 100 | Above it: scale out |
| Daemon memory and idle CPU | NFR-004 | `process.rss_bytes` at most 1.5 GB; `process.idle_cpu_percent` under 1 | — |
| Cold first query, class S | NFR-093 | `fleet.call_ms{tier=origin}` within 2 s | 95% |
| Freshness | INC-050 | Calls answered at most 2 minutes behind; no default branch more than 15 minutes behind | 95%; gauge |
| Read-path availability | NFR-030 | Calls without a server-side error (`internal`, `unavailable`, `not_fresh`) | 99.9% |

Every latency threshold, and the freshness thresholds, is a histogram bucket bound, so "within the
objective" is an exact count, not an interpolation. Older snapshots, written with fewer bounds, are
mapped onto the new ones when merged.

**Alerts are on error-budget burn, not on single thresholds** (the plan's answer to alert fatigue). The
burn rate is the share of bad events in a window divided by the budget (`1 - target`).

| Alert | Fires when | Means |
|---|---|---|
| Page | Burn of at least 14.4 over both the last hour and the last 5 minutes | 2% of a 30-day budget gone in an hour |
| Ticket | Burn of at least 6 over both the last 6 hours and the last 30 minutes | 5% gone in 6 hours |
| Ticket (large budgets, such as p50) | Burn over 1 for an hour and for 5 minutes | The objective is being missed |
| Ticket (gauges, saturation) | Over the limit for 5 minutes | — |

The short window closes an alert soon after the problem ends. Fewer than 10 events in a window decide
nothing.

**Where alerts are evaluated:**
- **Servers:** Prometheus, from `deploy/observability/prometheus/cerag-rules.yaml`.
- **The daemon:** its own engine every minute, over its own metrics. Alerts go to its log.
- **Any recorded run:** `cerag observe slo BUNDLE` reports each objective as met, missed or no data.

`cerag observe rules --out DIR` regenerates the files. A test fails when the checked-in copies are out
of date.

## Metrics (NFR-041)

Every long-running process (`cerag server node`, `server run`, `mcp --http`, the daemon) serves
`GET /metrics` in the Prometheus text format when `CERAG_METRICS_LISTEN` names an address. The Helm
chart sets it and the scrape annotations. Names are `cerag_<name>`, with `_total` for counters and
`_bucket`, `_sum` and `_count` for histograms.

| Area | Metrics |
|---|---|
| Tools | `tool.calls{tool,status}`, `tool.errors{tool,class}`, `tool.duration_ms{tool}`, `objective.duration_ms{op}`, `tool.tokens_returned{tool}`, `tool.empty{tool}`, `tool.stale{tool}` |
| Freshness | `index.lag_seconds` (per call), `index.lag_now_seconds{layer}`, `pipeline.queue_depth`, `pipeline.backpressure_level`, `pipeline.shed` |
| Fleet | `fleet.calls{op}`, `fleet.call_ms{tier}`, `fleet.partial` |
| Caches | `cache.segments{result}` (the disk cache over object storage), `cache.shards{result}` (decoded shards), `cache.embeddings{result}` (reserved for BP-29) |
| Sandbox | `sandbox.runs{kind,outcome}`, `sandbox.run_ms{kind}`. So far the sandboxed processes are the parser workers |
| Quality proxies | `canary.runs{result}`, `citations.checked{result}`, and the empty- and stale-answer rates from `tool.empty` and `tool.stale` |
| Security | `authz.denied{where,status}` (HTTP refusals, per-shard refusals on nodes), `authz.break_glass`, `quota.refused{quota}` |
| Cost | `cost.micro_usd{tenant,task_class,kind}` |
| Efficiency | `model.input_tokens{client,source}`, `tool.definition_tokens`, `task.completed{task_class,result}`: the panels are defined; agent runs (BP-4x) will produce them. Until then, the evaluation report computes them from run rows |
| Process | `process.rss_bytes{process}`, `process.idle_cpu_percent{process}` (the daemon) |

## Dashboards (NFR-044, NFR-091, NFR-094, NFR-095)

**`cerag-objectives`** has one panel per server objective: the bad-event ratio over 5 minutes and over
an hour, against the budget (or the value against its limit). It is grouped into latency, capacity,
freshness and availability.

**`cerag-operations`** has these rows:

| Row | Panels |
|---|---|
| Freshness | Lag per layer, lag seen by calls, queue depth, backpressure level |
| Traffic | Calls and errors by tool and class, node calls, partial federated results |
| Caches | Segment, shard and embedding hit rates; cold-tier reads by level |
| Sandbox | Runs by outcome, run time |
| Quality proxies | Canary pass rate, citation validity, empty-result rate, stale-answer rate |
| Security | Access refusals, break-glass use, quota refusals |
| Cost | Spend by tenant, task class and kind |
| Efficiency | Prompt-cache hit rate by client, tool tokens per successful task, cost per successful task by task class |

**The cost-quality frontier (NFR-091)** comes from evaluation runs, where quality is measured:
- `python3 -m cerag_eval report --runs DIR --production B1` writes, per task class, each
  configuration's success and cost;
- it shows whether another configuration is both cheaper and better;
- the production profile is marked.

The same report has an **efficiency table**:
- prompt-cache hit rate (cache reads over input tokens, per configuration and harness);
- tokens of tool definitions plus tool results per successful task;
- cost per successful task.

## Explanation records (NFR-043)

With `CERAG_EXPLAIN_DIR` set, a process keeps its decision records in `<dir>/<YYYY-MM-DD>.jsonl` (UTC):
- the route, the candidates, the fused ranking, the page and the cap of every tool call;
- the plan and outcome of every federated query: scope, repositories, shards, partial results and the
  top hits with scores.

Records are kept for `CERAG_EXPLAIN_DAYS` days (30 by default). `cerag observe explain TRACE_ID
[--dir DIR]` prints a query's records.

They hold queries and paths, so the directory is part of the trace store:
- it is created readable by its owner only;
- the Helm chart keeps it on the pod.

## Cost attribution and showback (NFR-050, NFR-051, CON-022, CON-023)

**The ledger.** With `CERAG_COST_LEDGER` naming a directory, every cost the meter records is appended
to `<dir>/<process>.jsonl`. Each line holds the kind, units, price reference (`provider/…`) and the
tenant, repository, task class and task it is attributed to. The evaluation harness writes its paid
model calls there in the same format, attributed to the task being run (`attribute(...)`).

| Command | What it does |
|---|---|
| `cerag cost showback --ledger DIR [--month YYYY-MM] [--budgets FILE] [--format md\|csv\|json]` | A month per tenant: by repository, task class (with tasks and mean cost per task) and kind. Costs resting on unknown prices are shown as lower bounds |
| `cerag cost budgets --ledger DIR --budgets FILE` | Budget alerts at 50%, 80% and 100% of a tenant's or repository's monthly budget, and when the month's pace projects past it. Exit 1 when a budget is spent |
| `cerag cost reconcile --ledger DIR --invoice FILE [--tolerance PERCENT] [--absolute USD]` | Compares metered totals per provider prefix and month with invoice lines (`provider,prefix,month,usd`), within 2% or $0.05 by default. A line with unpriced records never reconciles. Exit 1 on a mismatch |
| `cerag cost storage --config FILE [--price USD] [--months N]` | Storage per repository, recorded as gigabyte-months: the segments its retained generations refer to, sized by HEAD requests. A segment shared between repositories is split evenly |

**Budgets file** (TOML or JSON). Every repository budget and the per-request maximum must be within the
tenant's monthly budget; a request's budget is what it asks for, capped at that maximum (CON-022).

```toml
alert_at = [0.5, 0.8, 1.0]

[tenants.acme]
monthly_usd = 500.0
request_max_usd = 2.0

[tenants.acme.repos]
"github.com/acme/shop" = 150.0
```

Cost per accepted change is BP-51's.

## Evidence

| Claim | Evidence |
|---|---|
| **Synthetic incidents raise the expected alerts:** an outage of symbol search opens a ticket after about 24 minutes and a page after about 43, then both close within their short windows on recovery; 10% server errors page within 9 minutes; lag past 15 minutes, daemon memory past 1.5 GB and a node past capacity open tickets after 5 minutes; slow cold starts page; quiet periods decide nothing | `crates/cerag-telemetry/tests/objectives.rs` |
| **Every objective of Section 19.1 has a dashboard panel and an alert** (server objectives in Prometheus and Grafana; local ones in the daemon's engine), and the checked-in files are current | `every_objective_has_a_dashboard_panel_and_an_alert`, `the_checked_in_rules_and_dashboards_are_current`, `slo.rs` `every_section_19_1_objective_is_catalogued` |
| **Recorded calls feed the objectives:** objective latency, empty answers and availability are counted, decision records are kept and found by trace, and a running process serves its metrics | `crates/cerag-cli/tests/observe.rs` |
| **Cost reports per tenant and per task class; budgets; reconciliation:** totals within 2% of an invoice pass, within 0.1% do not, and unpriced records never pass | `observe.rs` `showback_budgets_and_reconciliation_from_a_ledger`, `showback.rs` tests |
| **Storage attribution:** shared segments are split evenly and the shares add up to the bytes kept | `crates/cerag-server/src/showback.rs` |
| **Prompt-cache hit rate, tool tokens per successful task, the frontier with production marked, and the shared ledger** | `eval/tests/test_efficiency.py` |

Measured locally. The reconciliation is tested against synthetic invoices: no provider invoice exists
under the development budget.
