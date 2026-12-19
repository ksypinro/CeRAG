# BP-58 step 1: smoke run

Run on 2026-12-18 by the owner from the Terminal panel. Model `deepseek/deepseek-v4.1-flash` through
OpenRouter, the first three tasks (T1, requests) under B0 and the full profile, one seed.

## Results

| Task | Profile | Score | Tool calls | Input tokens | Of which cached | Output tokens |
|---|---|---|---|---|---|---|
| requests-1963 | B0 | 1 | 11 | 46,097 | 34,048 | 8,421 |
| requests-1963 | Full | **0** | 8 | 38,894 | 24,064 | 6,120 |
| requests-2148 | B0 | 1 | 11 | 58,906 | 44,944 | 2,767 |
| requests-2148 | Full | 1 | 12 | 65,409 | 47,872 | 3,739 |
| requests-2317 | B0 | 1 | 11 | 26,296 | 18,176 | 1,638 |
| requests-2317 | Full | 1 | 11 | 35,670 | 23,296 | 862 |

Mean 49,136 tokens per run (the rehearsal measured 40,296); 42 model calls.

## Checks

| Check | Result |
|---|---|
| Recorder | Every run wrote a bundle; the one failure is explained by its bundle (below) |
| Estimate within 20% | **Failed.** The estimate was $0.05 at 120,000 tokens per run; the ledger recorded $0.0183. As pre-registered, the main step's `--tokens-per-run` becomes 1.5 × the smoke mean = **74,000** |
| Prices | **Failed.** OpenRouter reported $0.0212; the ledger priced $0.0183, 14% less. The price table (read 2026-11-17) gives $0.199 per million output tokens; OpenRouter's model list today gives **$0.48** (input $0.05, cache reads $0.018). The main step prices output at $0.48 and gives no cache discount, which overstates the smoke run's cost ($0.025 against $0.021): the guard errs on the safe side |

The ledger was corrected by $0.002955 (an entry in step `bp58-smoke` naming the reason), so the smoke step
now stands at the provider's $0.021228. The development total is $1.866.

## The first live failure

requests-1963 under the full profile opened the gold file, then its sixth model turn spent the whole
4,096-token output cap on hidden reasoning and returned nothing. The harness ended the run with no answer.

The issue finder, reading a real failed agent run for the first time, did **not** name this cause: it
reported a tool error, a loop and unused evidence. Two fixes, both the same for B0 and the full profile:

1. **Issue finder:** a new class, *answer cut off* (the last model turn stopped at its output cap with no
   answer). It is exclusive with the retrieval chain, so the run is no longer blamed on unused evidence.
   Seeded test added; on the smoke bundles the run is now attributed to it.
2. **Harness:** when a turn reaches its output cap and says nothing, the model is asked once for its
   answer. Tested with a stand-in that is cut once (answers) and twice (ends without an answer). This
   changes what the model sees, so it is verified by the main run, which repeats requests-1963.

## Deviations from the run plan

| Plan | Now | Why |
|---|---|---|
| Output priced at $0.20 per million | $0.48 | The price table was stale; the provider's own list |
| `--tokens-per-run 120000` | 74,000 | The pre-registered rule for an estimate more than 20% off |
| Harness as rehearsed | Asks once for the answer after a silent cut turn | The first live failure; both profiles alike |

Main step estimate at the corrected price: 74,000 tokens per run, 10% output, about $0.0069 per run;
$0.62 for item 1 (90 runs), against the $2.00 ceiling.
