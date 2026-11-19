# 0008. Trace logging and retention policy

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** D13 in `requirement.md` Section 22
- **Owners:** Security lead
- **Review date:** Before BP-33

## Context

Traces of queries, tool calls and outcomes are needed for evaluation, failure analysis and ranker training, but they contain source code and developer behaviour.

## Options

| Option | Pros | Cons |
|---|---|---|
| Opt-in per repository during pilots | Consent is explicit; limits exposure | Smaller datasets |
| On for all repositories | Most data | Consent and privacy risk |
| No trace logging | No risk | No failure analysis or training data |

## Decision

Trace logging is opt-in per repository during the pilots. Traces never leave the tenant, never train models for another tenant, and contain no secrets (redaction applies). Content lives only in the trace store, never in logs. The retention period is set by privacy review before BP-33 starts capturing developer sessions; until then only evaluation runs are traced.

## Consequences

BP-04 traces evaluation runs only. BP-33 needs the retention period and a consent flow. Accepted by default under the BP-02 rule: a blocking decision not made within the phase takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.

## Update (BP-33, 2026-11-19)

- **Retention.** The project owner set a default of **30 days**, pending the privacy review. A repository's owner can choose another period when consenting.
- **Consent flow.** The capture shim (`cerag capture`, `crates/cerag-tools/src/capture.rs`) records nothing for a repository without a consent record (`cerag capture enable --by NAME`), which names who consented and when.
- **Withdrawal.** `cerag capture disable` withdraws consent and deletes every captured session.
- **What is recorded:**
  - tool calls, with arguments redacted by the gateway's secret scanner;
  - the paths results returned, never content;
  - the files a session opened or edited.
- **Purging.** Sessions past retention are deleted on every write and by `cerag capture purge`.
- **Where captures live.** They stay on the machine under `$CERAG_HOME/capture/`, in directories with mode 0700 and files with mode 0600.
