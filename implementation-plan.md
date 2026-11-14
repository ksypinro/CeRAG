# CodebaseEngineeringRAG — Implementation Plan

**From requirements to a production system, in small modular phases**

| Field | Value |
|---|---|
| Document | `implementation-plan.md` |
| Version | 1.1 — revised for a $20 development budget |
| Date | 2026-11-14 |
| Implements | `requirement.md` version 0.2 (672 numbered requirements) |
| Companion | `requirement-book.html`, which explains why each design decision was made |
| Status | Proposed. All estimates are planning estimates until the team is staffed and stage M0 is complete. Revision 1.1 caps development spend at $20, turns every stage gate into an offline gate, and moves all live model testing into one run at the end (Section 1.5). |

---

## Table of contents

1. [How to read this plan](#1-how-to-read-this-plan)
2. [Executive summary](#2-executive-summary)
3. [High-level plan](#3-high-level-plan)
4. [Team and staffing](#4-team-and-staffing)
5. [Engineering system](#5-engineering-system)
6. [Build phases](#6-build-phases)
7. [Cost model](#7-cost-model)
8. [Risks, decision points and pivot criteria](#8-risks-decision-points-and-pivot-criteria)
9. [Requirements traceability](#9-requirements-traceability)
10. [Appendices](#10-appendices)

---

## 1. How to read this plan

### 1.1 Terms

| Term | Meaning |
|---|---|
| Stage | A group of phases that ends at a gate. Stages M0 to M9 match the milestones in `requirement.md` Section 20. Stage LV (diagnostics and live validation) was added in revision 1.1 and has no milestone in `requirement.md`. A further group, "Beyond GA", holds work outside the scope of general availability. |
| Build phase | A small, self-contained unit of work with an ID of the form `BP-nn`. Each one produces something that can be demonstrated and tested on its own. |
| Track | A stream of related phases with one owning group, for example Index or Verification. |
| Engineer-week (ew) | One engineer working on the phase for one week. Phase effort excludes meetings, support, reviews and on-call. Section 4.3 shows how much team capacity remains for those. |
| Week (W) | Weeks counted from the start of the programme. W1 is the first week after the plan is approved. |
| GA | General availability: the end of stage M9, when write actions are open to every repository whose owners opt in. |
| Role codes | TL tech lead. PM product and programme manager. IDX indexing engineer. RET retrieval engineer. ML machine-learning engineer. PLT platform engineer. SEC security engineer. EVL evaluation engineer. AGT agent and verification engineer. |
| Requirement IDs | Codes such as `RET-040` refer to numbered requirements in `requirement.md`. |
| Profiles B0 to B8 | Retrieval configurations defined in `requirement.md` RET-001, RET-060 and RET-061. B0 is shell tools only. B0-LC is the long-context control. |

### 1.2 Anatomy of a phase card

Every phase in Section 6 is written as a card with the same parts.

| Part | What it contains |
|---|---|
| Header table | Stage, track, weeks, effort, team, the phases it depends on, and the phases it unblocks. |
| What this phase is for | The purpose of the phase in two or three sentences. |
| What it fixes | The concrete problems that exist until this phase is done. |
| What it costs | Effort and calendar time, run cost (infrastructure and model usage), ongoing cost after the phase ends, trade-offs accepted, and the main risk with its fallback. |
| Deliverables | The artefacts the phase hands over. |
| Design details | The low-level design: modules, data formats, algorithms, interfaces and configuration. |
| Work breakdown | Numbered tasks with estimates in engineer-weeks. The estimates add up to the phase effort. |
| Tests and evidence | How the work is proved. |
| Exit criteria | Measurable conditions that close the phase. |
| Requirements covered | The requirement IDs this phase implements. Section 9 shows that every requirement is covered. |

### 1.3 Rules that keep the phases modular

1. **One boundary per phase.** Each phase owns one crate, service, or document set from Section 5.1, and talks to other phases only through the interfaces in Section 5.2. A phase can be re-planned, outsourced or replaced without reopening the others.
2. **Overlap on frozen interfaces.** A phase may start before a dependency finishes once that dependency's interface is frozen and published. It cannot finish before its dependencies finish.
3. **Every phase ends in evidence.** A demo, tests in CI, and, where the phase changes retrieval or agent behaviour, an offline evaluation result (Section 1.5). Results that need a live model are collected once, in BP-58.
4. **Frontier work is off by default.** Anything that comes from version 0.2's frontier extensions runs behind a feature flag and the ablation gate (`RET-040`) unless it is a protocol, safety or measurement requirement.
5. **Security travels with the work.** Any phase that adds a trust boundary updates the threat model and adds a red-team scenario before it exits.

### 1.4 How the estimates were made

- Effort is estimated bottom-up from the work breakdown, for an engineer who knows the language and domain. Expect a spread of about ±30% per phase.
- Calendar weeks assume the staffing plan in Section 4. With fewer people, phases stretch. Section 4.4 gives a lean alternative.
- Money figures are **illustrative planning ranges**. They are labelled as such and are meant to be replaced with your own rates and supplier quotes.
- Estimates are recalibrated at every stage gate using actual effort.

### 1.5 Budget cap and deferred live evaluation (revision 1.1)

Revision 1.1 changes how the plan is paid for and how it is proved. Where this section conflicts with a phase card, a stage gate or Section 7, this section wins.

**The cap.** Total cash spend during development MUST NOT exceed **$20**. The cap covers model and API usage, cloud infrastructure and paid services. The dollar ranges in the phase cards and in Sections 7.2 to 7.7 describe a funded team. They are kept for reference and are not authorised spend. Section 7.9 gives the budget that applies.

**Five rules follow from the cap.**

1. **No paid model call before BP-58.** Every phase is built and proved without a paid model. The whole live budget is spent once, after everything is built, in the live evaluation ([BP-58](#bp-58)).
2. **Every stage gate is an offline gate.** A stage exits on evidence that costs nothing to produce: tests, benchmarks, replays and retrieval-only evaluation. Each gate also names the live checks it defers to BP-58 (Sections 3.1 and 8.2).
3. **Record everything, pay once.** From M2 onward every component writes logs, metrics, traces and decision records into the flight recorder ([BP-57](#bp-57)). One live run then answers the deferred questions of every stage, and every failure in it can be explained without running it again.
4. **Fix by replay, confirm by sample.** An issue found in the live run is reproduced, fixed and verified by replaying the recorded run, at no cost. Only fixes that change what the model would have seen are confirmed on a few live tasks, from a reserved part of the budget.
5. **Local infrastructure only.** Servers, queues, databases and sandboxes run on the development machine or within free allowances. Work that cannot be done that way is listed as post-development and needs its own budget decision.

**What stands in for a live model before BP-58.**

| Need | Zero-cost substitute | What it cannot show |
|---|---|---|
| Agent loop, orchestrator, harness adapters | A scripted model: a deterministic stand-in that plays a fixed sequence of tool calls and answers | How a real model behaves |
| Retrieval quality | A retrieval-only benchmark: queries taken from mined tasks (issue title and body), graded against gold files and symbols | Whether an agent uses what was retrieved |
| Embeddings and reranking | Open-weight models run on the development machine | How hosted models compare |
| Judges, reviewers, generated tests | The scripted model for the pipeline, and hand-labelled examples for the grading logic | Judge precision |
| Re-running after a fix | Replay of recorded tool calls and model exchanges (BP-57) | Anything after the point where the fix changes the model's input; the replay reports that point |
| Private pilot repositories | Three public repositories pinned by commit, plus CERAG's own repository | Behaviour on unseen code: public code may be in a model's training data, and the paired comparison in BP-58 only limits the effect |

**What each affected phase does now, later, and after development.** Phases not listed need no live model and no paid service.

| Phase | Offline now, at no cost | Deferred to BP-58 | Post-development, outside the cap |
|---|---|---|---|
| BP-04 | Harness, miner, graders and statistics proved on the scripted model; the retrieval-only benchmark; at least 100 tasks mined from the pinned repositories | Baseline for B0 and B0-LC | — |
| BP-12 | Release signing with minisign and Sigstore | — | Apple code signing and notarisation |
| BP-13 | The offline M1 gate: retrieval-only benchmark against a ripgrep keyword baseline, a held-out router set, a lint of tool definitions | B1 against B0 with agents; tool-selection accuracy; tuning of tool descriptions | — |
| BP-21 | Graph accuracy against ground truth; context recall and precision against gold context | Answer quality on T2 and T3 for B2 with and without context packs | — |
| BP-22 to BP-27 | The server on a local stack in containers; a freshness soak with replayed webhook events; the permission parity suite | — | Hosted staging, the two-week soak, fleet scale |
| BP-29 to BP-31 | The model gateway with record and replay; local open-weight embedding and reranking models; ablations of B3 to B5 on retrieval-only metrics | An end-to-end check of the chosen profile | A bake-off of hosted models |
| BP-32 | Deterministic trials (pruning, progressive disclosure, late interaction with local models); escape tests for the code-mode sandbox | Quality of the `locate` subagent; the context-rot test | — |
| BP-33 | Shadow replay on historical pull requests: recall of the files the developer went on to change, citation validity, latency | — | Capture from real developer sessions |
| BP-34 | Compaction packs, poisoning tests for memory notes and the context-file policy, on fixtures | The comparison of an agent with and without CERAG tools, which is BP-58's main run | The four-week pilot with developers |
| BP-38 to BP-40 | Deterministic gates on seeded defects; attestations; judge pipelines on the scripted model | Judge precision on a small labelled sample | — |
| BP-41 | The verifier replayed over merged pull requests of the pinned repositories, with every block labelled | — | A non-blocking check on live pilot repositories |
| BP-43 to BP-45 | Orchestrator, write tools, proposer and policy engine on scripted blueprints and recorded cassettes | The reference agent against shell tools only, on a small change-task sample | — |
| BP-48 | Hybrid mode; the trace dataset format; the ranker training pipeline on synthetic traces | — | A ranker trained on BP-58 traces and later ones; online interleaving |
| BP-49 | Every red-team scenario as a containment test with scripted attacker payloads | A small adaptive sample, if budget remains | The adaptive campaign by people and automated search |
| BP-50 | Drills on the local stack | — | The external penetration test; load tests at fleet scale |
| BP-51 | Review workflow, runbooks and the outcome-metrics pipeline on synthetic data | — | The write pilot and general availability |

**What the cap costs.**

- **Late discovery.** A problem that only a live model reveals, such as tools an agent does not choose, is found after every stage is built. The offline gates and the flight recorder reduce this risk and do not remove it (Section 8.1, risk 15).
- **Directional results.** $20 buys tens of tasks, not hundreds. BP-58 reports direction, effect size and interval for each deferred check. A result is called significant only when its interval excludes zero (risk 16).
- **Unproven at scale.** Hosted models, fleet-scale operation, pilots with developers and the external penetration test are not covered. Development ends at "development complete" after BP-58, not at general availability.

---

## 2. Executive summary

This plan builds CodebaseEngineeringRAG (CERAG) in 53 build phases grouped into eleven stages, plus 5 phases beyond general availability. The order is chosen so that every stage ends with something a team can use:

| Stage | What exists at the end |
|---|---|
| M0 | An evaluation harness and task set that measure offline, a signed contract and a threat model (the live baseline of today's agents is measured in BP-58) |
| M1 | A local MCP server for any coding agent, with fast lexical and symbol search over committed and uncommitted code |
| M2 | A code graph, impact analysis, a repository map, and budgeted context packs with verified citations |
| M3 | A shared, permission-aware team server that stays current from webhooks and can roll back in minutes |
| M4 | Semantic retrieval, if and only if it beats the lexical and graph baseline on your code |
| M5 | A read-only release used by real developers, with measured outcomes |
| M6 | A sandbox with no credentials and an independent verifier that works on any pull request |
| M7 | A change agent that produces verified draft pull requests |
| M8 | Compiler-accurate navigation where it matters, runtime evidence, and rankers trained on your own traces |
| M9 | A red-team report, a penetration test, operational drills, a write pilot, and general availability |
| LV | A flight recorder with replay (built before M2), and one live evaluation of the finished system with a ranked, attributed issue list |

**Key numbers.**

- **53 build phases to general availability**, plus 5 beyond it, in 11 stages.
- **415 engineer-weeks** of phase effort to general availability, and 52 beyond it (42 of which is scheduled into spare capacity before GA).
- **63 weeks** of build on the original staffing assumptions, ending with the live evaluation (BP-58). Under the cap, pilots with developers and general availability follow development and are funded separately.
- **Team:** up to 14 engineers plus a product and programme manager. Staffed capacity to GA is 692 engineer person-weeks and 44 PM person-weeks.
- **Cash budget:** a hard cap of **$20** on all development spend, kept for one live run at the end (Sections 1.5 and 7.9). The funded-team estimate of $4.0 million to $4.6 million in Sections 7.2 to 7.7 is reference only.
- **Coverage:** all 672 requirements in `requirement.md` version 0.2 are assigned to at least one phase (Section 9).

**Five things that shape the plan.**

1. **Measure first, pay once.** The evaluation harness is built in the first four weeks (BP-04). Every stage gate is an offline evaluation result, not a feature list. Model behaviour is measured once, on the finished system, with everything recorded (BP-57, BP-58).
2. **Read before write.** The read path reaches real developers at M5. Write actions are opened only at M9, after the verifier has run on hundreds of human pull requests and the sandbox has been attacked.
3. **Decide storage once.** Content-addressed segments and immutable generations are built in BP-06 and shape every later phase. Incremental updates, branch overlays, isolation and rollback all follow from that one decision.
4. **Build safety early.** The threat model is written in M0. The local sandbox exists by week 28, long before any agent edits code. The verifier is built before the change agent.
5. **Keep phases small.** Each phase takes one to four people for two to eight weeks and owns one boundary, so the plan can be re-ordered or re-staffed without a rewrite.

**Main risks.** Reproducible builds across polyglot repositories (BP-35), the semantic layer not paying for itself (decided at BP-31), reviewer load from agent pull requests (BP-51), sandbox escape (BP-36, BP-37, BP-49, BP-50), and hiring to the staffing plan. Section 8 lists all of them with pivot criteria.

**Decisions needed before week 1.** Approval of the staffing plan and budget, the three pilot repositories and their owners, and the blocking open decisions from `requirement.md` Section 22: D1 (deployment target), D2 (implementation language), D3 (lexical engine), D4 (code hosts), D11 (tenancy), D12 (pilot repositories), D13 (trace logging policy), D14 (licence of CERAG), and D20 (minimum MCP revision). BP-02 records them.

---

## 3. High-level plan

### 3.1 Stages

| Stage | Name | Weeks | Phases | Effort (ew) | Goal | Gate |
|---|---|---|---|---|---|---|
| M0 | Foundations | 1–4 | 5 | 21 | Make every later decision measurable and settle the decisions that are expensive to change. | Offline: harness proved end to end on the scripted model; at least 100 tasks mined; contract and threat model signed. Live check at BP-58: the B0 baseline. |
| M1 | Local engine | 5–14 | 8 | 64 | Ship a local MCP server whose lexical and symbol tools beat shell search. | Offline: on the retrieval-only benchmark, lexical and symbol search beats a ripgrep keyword baseline on gold-file recall at 10 and on tokens returned; router accuracy at least 0.90 on a held-out set. Live check at BP-58: B1 against B0 with agents; tool selection at least 0.90. |
| M2 | Graph and context | 15–26 | 8 | 59 | Add the syntactic code graph and budgeted, cited context packs. | Offline: graph accuracy targets met for six Tier 1 languages; context recall at least 0.85 and precision at least 0.50 at 16k tokens against gold context. Live check at BP-58: answer quality on T2 and T3. |
| M3 | Server and production | 17–37 | 6 | 51 | Run the same index as a shared, permission-aware, event-driven service. | Offline: freshness objectives held through a 48-hour soak on the local stack with replayed events; permission parity suite shows zero leaks; rollback drill passed. Post-development: two weeks in hosted staging. |
| M4 | Semantic layer | 25–40 | 5 | 42 | Add dense retrieval, fusion, and reranking, and keep only what passes the ablation gate. | Offline: ablation decisions recorded for B3, B4, B5 on retrieval-only metrics; a self-hosted embedding model qualified. Live check at BP-58: an end-to-end check of the chosen profile. |
| M5 | Read-only release | 35–42 | 2 | 15 | Put the read path in front of real developers and measure it. | Offline: shadow replay on historical pull requests meets the recall target with 100% citation validity. Post-development: release-stage gates 1 to 2 and 2 to 3 in requirement.md Section 17.3, with real developers. |
| M6 | Sandbox and verification | 23–44 | 7 | 62 | Build the sandbox and the independent verifier before any agent writes code. | Offline: at least 90% of seeded defects caught, tamper detection at least 0.95, false blocks at most 2% on merged human pull requests, zero sandbox escapes. Live check at BP-58: precision of the model-based judges. |
| M7 | Change agent | 40–49 | 4 | 36 | Let agents produce verified draft pull requests inside the sandbox. | Offline: orchestrator, write tools, proposer and policy engine pass on scripted blueprints and recorded cassettes. Live check at BP-58: the exit criteria in requirement.md Section 13.13, on a small change-task sample. |
| M8 | Precision and federation | 43–52 | 3 | 30 | Add compiler-accurate navigation, runtime evidence, and rankers trained on traces. | Offline: precise layer attaches for at least 90% of projects with a validated build in the chosen languages. Ranker training waits for BP-58 traces. |
| M9 | Certification and general availability | 49–60 | 3 | 26 | Prove the controls under attack and under load, then open write actions. | Offline: every red-team scenario passes as a containment test; drills pass on the local stack. Post-development: penetration test, write pilot, and release-stage gates 3 to 4 and 4 to 5 in requirement.md Section 17.3. |
| LV | Diagnostics and live validation | 15–17, 61–63 | 2 | 9 | Make every run explainable and replayable, then test the finished system once with a live model. | Total spend at most $20. Every failed live run has an attributed cause. Every fix is verified by replay. |
| Beyond GA | Beyond general availability | 49–66 | 5 | 52 | Deliver P2 and long-horizon items outside the GA scope. Three phases start before GA, behind flags, when capacity frees up. | Each item is ablation-gated or security-reviewed on its own. |

Stages overlap. The read path (M1, M2, M4, M5) and the platform (M3) run in parallel, and the execution and verification work (M6) starts while the read path is still being finished, because the sandbox is needed early by the code-mode library (BP-32) and the build-environment work (BP-35).

Stage LV is split in time. The flight recorder (BP-57) is built first, before M2, so that every later phase writes into it. The live evaluation (BP-58) runs last, after the offline gates of M1 to M9 have passed.

### 3.2 Tracks

| Track | Lead role | Phases | Effort to GA (ew) |
|---|---|---|---|
| Foundation | TL | [BP-01](#bp-01), [BP-02](#bp-02) | 8 |
| Security | SEC | [BP-03](#bp-03), [BP-24](#bp-24), [BP-45](#bp-45), [BP-49](#bp-49) | 32 |
| Evaluation | EVL | [BP-04](#bp-04), [BP-13](#bp-13), [BP-21](#bp-21), [BP-31](#bp-31), [BP-58](#bp-58) | 27 |
| Platform | PLT | [BP-05](#bp-05), [BP-12](#bp-12), [BP-22](#bp-22), [BP-23](#bp-23), [BP-25](#bp-25), [BP-26](#bp-26), [BP-27](#bp-27), [BP-55](#bp-55), [BP-57](#bp-57) | 53 |
| Index | IDX | [BP-06](#bp-06), [BP-07](#bp-07), [BP-08](#bp-08), [BP-10](#bp-10), [BP-14](#bp-14), [BP-16](#bp-16), [BP-17](#bp-17), [BP-46](#bp-46), [BP-47](#bp-47), [BP-54](#bp-54) | 85 |
| Retrieval | RET | [BP-09](#bp-09), [BP-18](#bp-18), [BP-28](#bp-28), [BP-29](#bp-29), [BP-30](#bp-30), [BP-32](#bp-32), [BP-48](#bp-48), [BP-56](#bp-56) | 60 |
| Interface | TL | [BP-11](#bp-11), [BP-15](#bp-15) | 15 |
| Context | TL | [BP-19](#bp-19), [BP-20](#bp-20), [BP-53](#bp-53) | 15 |
| Release | PM | [BP-33](#bp-33), [BP-34](#bp-34), [BP-41](#bp-41), [BP-50](#bp-50), [BP-51](#bp-51) | 35 |
| Execution | SEC | [BP-35](#bp-35), [BP-36](#bp-36), [BP-37](#bp-37) | 26 |
| Verification | AGT | [BP-38](#bp-38), [BP-39](#bp-39), [BP-40](#bp-40) | 32 |
| Agent | AGT | [BP-42](#bp-42), [BP-43](#bp-43), [BP-44](#bp-44), [BP-52](#bp-52) | 27 |

### 3.3 Schedule

The chart uses an illustrative start date of Monday 4 January 2027 for W1. Shift all dates by the real start date.

```mermaid
gantt
  title CERAG build phases (W1 = illustrative start date)
  dateFormat YYYY-MM-DD
  axisFormat %b %Y
  section M0 Foundations
  BP-01 Bootstrap :bp01, 2027-01-04, 14d
  BP-02 Contract and config :bp02, 2027-01-04, 21d
  BP-04 Eval harness v0 :bp04, 2027-01-04, 28d
  BP-03 Threat model :bp03, 2027-01-11, 21d
  BP-05 Telemetry skeleton :bp05, 2027-01-11, 14d
  M0 gate :milestone, m0gate, 2027-02-01, 0d
  section M1 Local engine
  BP-06 Git and CAS store :bp06, 2027-02-01, 28d
  BP-07 Classification :bp07, 2027-02-15, 21d
  BP-08 Parsing :bp08, 2027-02-15, 49d
  BP-09 Lexical search :bp09, 2027-02-22, 49d
  BP-11 MCP server and CLI :bp11, 2027-03-01, 42d
  BP-10 Working-tree overlay :bp10, 2027-03-15, 28d
  BP-12 Local daemon :bp12, 2027-03-22, 21d
  BP-13 M1 gate :bp13, 2027-03-29, 14d
  M1 gate :milestone, m1gate, 2027-04-12, 0d
  section M2 Graph and context
  BP-14 Syntactic graph :bp14, 2027-04-12, 42d
  BP-17 Manifests and projects :bp17, 2027-04-12, 28d
  BP-16 Tests owners history :bp16, 2027-04-26, 42d
  BP-15 Graph tools :bp15, 2027-05-10, 21d
  BP-18 Repo map :bp18, 2027-05-17, 14d
  BP-19 Context assembler :bp19, 2027-05-24, 42d
  BP-21 Graph accuracy and M2 gate :bp21, 2027-06-07, 28d
  BP-20 Citation validator :bp20, 2027-06-21, 14d
  M2 gate :milestone, m2gate, 2027-07-05, 0d
  section M3 Server and production
  BP-22 Server storage :bp22, 2027-04-26, 28d
  BP-23 Connectors and events :bp23, 2027-05-24, 35d
  BP-24 Permissions and tenancy :bp24, 2027-06-14, 42d
  BP-25 Freshness and rollback :bp25, 2027-06-28, 35d
  BP-26 Fleet scale :bp26, 2027-07-26, 56d
  BP-27 Observability and cost :bp27, 2027-08-02, 35d
  M3 gate :milestone, m3gate, 2027-09-20, 0d
  section M4 Semantic layer
  BP-28 Chunking :bp28, 2027-06-21, 14d
  BP-29 Model gateway :bp29, 2027-06-21, 35d
  BP-30 Dense and router :bp30, 2027-07-12, 42d
  BP-31 Ablation gate :bp31, 2027-08-09, 28d
  BP-32 Frontier trials :bp32, 2027-08-16, 56d
  M4 gate :milestone, m4gate, 2027-10-11, 0d
  section M5 Read-only release
  BP-33 Shadow mode :bp33, 2027-08-30, 21d
  BP-34 Read-only pilot :bp34, 2027-09-13, 42d
  M5 gate :milestone, m5gate, 2027-10-25, 0d
  section M6 Sandbox and verification
  BP-36 Local sandbox :bp36, 2027-06-07, 42d
  BP-35 Build environments :bp35, 2027-07-19, 42d
  BP-37 Server sandbox :bp37, 2027-07-19, 49d
  BP-38 Core gates :bp38, 2027-08-16, 49d
  BP-39 Security gates :bp39, 2027-09-06, 35d
  BP-40 Advanced verification :bp40, 2027-09-20, 42d
  BP-41 Verification shadow :bp41, 2027-10-11, 28d
  M6 gate :milestone, m6gate, 2027-11-08, 0d
  section M7 Change agent
  BP-42 Write tools :bp42, 2027-10-04, 21d
  BP-43 Run orchestrator :bp43, 2027-10-11, 35d
  BP-45 Proposer and policy :bp45, 2027-10-25, 49d
  BP-44 Reference agent :bp44, 2027-11-01, 35d
  M7 gate :milestone, m7gate, 2027-12-13, 0d
  section M8 Precision and federation
  BP-46 Precise graph :bp46, 2027-10-25, 42d
  BP-47 Runtime evidence :bp47, 2027-11-08, 42d
  BP-48 Trace-trained rankers :bp48, 2027-11-15, 49d
  M8 gate :milestone, m8gate, 2028-01-03, 0d
  section M9 Certification and general availability
  BP-49 Red-team certification :bp49, 2027-12-06, 42d
  BP-50 Drills and pen test :bp50, 2027-12-20, 42d
  BP-51 Write pilot and GA :bp51, 2028-01-03, 56d
  M9 gate :milestone, m9gate, 2028-02-28, 0d
  section Beyond GA
  BP-53 Generated knowledge :bp53, 2027-12-06, 28d
  BP-54 Graph inference :bp54, 2027-12-20, 42d
  BP-56 Advanced research :bp56, 2028-01-03, 42d
  BP-55 XL scale and reach :bp55, 2028-01-31, 56d
  BP-52 Background agents :bp52, 2028-02-28, 42d
  section LV Diagnostics and live validation
  BP-57 Flight recorder and replay :bp57, 2027-04-12, 21d
  BP-58 Live evaluation and issue sweep :bp58, 2028-02-28, 21d
  Development complete :milestone, lvgate, 2028-03-20, 0d
```

### 3.4 Critical paths

There are two critical paths. A slip on either moves the corresponding release.

```mermaid
flowchart LR
  subgraph Read["Read path to the read-only pilot"]
    R1[BP-01 bootstrap] --> R2[BP-06 Git and CAS store] --> R3[BP-08 parsing] --> R4[BP-14 syntactic graph] --> R5[BP-19 context assembler] --> R6[BP-20 citations] --> R7[BP-33 shadow] --> R8[BP-34 read-only pilot]
  end
  subgraph Write["Write path to general availability"]
    W1[BP-03 threat model] --> W2[BP-36 local sandbox] --> W3[BP-37 server sandbox] --> W4[BP-38 core gates] --> W5[BP-40 advanced verification] --> W6[BP-41 verification shadow] --> W7[BP-45 proposer and policy] --> W8[BP-49 red team] --> W9[BP-51 write pilot and GA]
  end
```

**Slack.** The platform track (M3) has about four weeks of slack between freshness monitoring (BP-25) and shadow mode (BP-33), which is the first phase that needs a production-like server. The semantic layer (M4) is off the critical path by design: if BP-31 decides that dense retrieval does not pay, the read-only pilot proceeds with profile B2 plus context packs. Precision work (M8) is off both critical paths and can slip without moving GA.

**The recorder is on both paths.** BP-57 must finish before M2 phases exit, because each of them emits decision records into it. BP-58 depends on every offline gate, so a slip anywhere moves the live evaluation and nothing else.

**Protecting the critical paths.** The tech lead reviews interface freezes for BP-06, BP-08, BP-14 and BP-19 in person. The security engineers own BP-36, BP-37 and BP-45 and are not assigned to other phases at the same time.

### 3.5 Phase map

| ID | Phase | Stage | Track | Weeks | Effort (ew) | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|---|---|
| [BP-01](#bp-01) | Repository bootstrap and engineering system | M0 | Foundation | 1–2 | 4 | PLT, IDX | — | [BP-04](#bp-04), [BP-05](#bp-05), [BP-06](#bp-06) |
| [BP-02](#bp-02) | Engineering contract, configuration schema and decision records | M0 | Foundation | 1–3 | 4 | TL, PM | — | [BP-03](#bp-03), [BP-04](#bp-04), [BP-29](#bp-29) |
| [BP-03](#bp-03) | Threat model and trust model | M0 | Security | 2–4 | 3 | SEC, TL | [BP-02](#bp-02) | [BP-36](#bp-36) |
| [BP-04](#bp-04) | Evaluation harness v0 and baseline B0 | M0 | Evaluation | 1–4 | 8 | EVL, RET | [BP-01](#bp-01), [BP-02](#bp-02) | [BP-13](#bp-13), [BP-21](#bp-21), [BP-31](#bp-31) |
| [BP-05](#bp-05) | Telemetry and cost-meter skeleton | M0 | Platform | 2–3 | 2 | PLT | [BP-01](#bp-01) | [BP-06](#bp-06), [BP-22](#bp-22), [BP-27](#bp-27), [BP-29](#bp-29) |
| [BP-06](#bp-06) | Git access, content-addressed store and generations | M1 | Index | 5–8 | 8 | IDX ×2 | [BP-01](#bp-01), [BP-05](#bp-05) | [BP-07](#bp-07), [BP-08](#bp-08), [BP-10](#bp-10), [BP-22](#bp-22), [BP-36](#bp-36) |
| [BP-07](#bp-07) | File classification and ingestion hygiene | M1 | Index | 7–9 | 6 | IDX, SEC | [BP-06](#bp-06) | [BP-09](#bp-09) |
| [BP-08](#bp-08) | Parsing and fact extraction | M1 | Index | 7–13 | 14 | IDX ×2, TL | [BP-06](#bp-06) | [BP-09](#bp-09), [BP-10](#bp-10), [BP-11](#bp-11), [BP-14](#bp-14), [BP-17](#bp-17), [BP-28](#bp-28) |
| [BP-09](#bp-09) | Lexical and symbol search | M1 | Retrieval | 8–14 | 12 | RET, IDX | [BP-07](#bp-07), [BP-08](#bp-08) | [BP-11](#bp-11) |
| [BP-10](#bp-10) | Working-tree overlay and snapshot commits | M1 | Index | 11–14 | 6 | IDX | [BP-06](#bp-06), [BP-08](#bp-08) | [BP-12](#bp-12), [BP-42](#bp-42) |
| [BP-11](#bp-11) | MCP server, CLI and core read tools | M1 | Interface | 9–14 | 10 | TL, PLT | [BP-08](#bp-08), [BP-09](#bp-09) | [BP-12](#bp-12), [BP-15](#bp-15), [BP-30](#bp-30) |
| [BP-12](#bp-12) | Local daemon packaging | M1 | Platform | 12–14 | 4 | PLT | [BP-10](#bp-10), [BP-11](#bp-11) | [BP-13](#bp-13) |
| [BP-13](#bp-13) | M1 evaluation gate | M1 | Evaluation | 13–14 | 4 | EVL, with all tracks | [BP-04](#bp-04), [BP-12](#bp-12) | — |
| [BP-14](#bp-14) | Link step and syntactic graph | M2 | Index | 15–20 | 14 | IDX ×2, TL | [BP-08](#bp-08) | [BP-15](#bp-15), [BP-16](#bp-16), [BP-18](#bp-18), [BP-46](#bp-46) |
| [BP-15](#bp-15) | Graph navigation tools | M2 | Interface | 19–21 | 5 | IDX, TL | [BP-11](#bp-11), [BP-14](#bp-14) | [BP-19](#bp-19), [BP-21](#bp-21) |
| [BP-16](#bp-16) | Tests, ownership and history graph | M2 | Index | 17–22 | 8 | IDX, EVL | [BP-14](#bp-14) | [BP-19](#bp-19), [BP-38](#bp-38) |
| [BP-17](#bp-17) | Manifests, projects and build graph | M2 | Index | 15–18 | 7 | IDX | [BP-08](#bp-08) | [BP-18](#bp-18), [BP-19](#bp-19), [BP-35](#bp-35) |
| [BP-18](#bp-18) | Repository map and graph ranking | M2 | Retrieval | 20–21 | 4 | RET | [BP-14](#bp-14), [BP-17](#bp-17) | [BP-19](#bp-19) |
| [BP-19](#bp-19) | Context assembler | M2 | Context | 21–26 | 12 | RET, TL | [BP-15](#bp-15), [BP-16](#bp-16), [BP-17](#bp-17), [BP-18](#bp-18) | [BP-20](#bp-20), [BP-31](#bp-31), [BP-44](#bp-44) |
| [BP-20](#bp-20) | Citation validator and grounding policy | M2 | Context | 25–26 | 3 | TL | [BP-19](#bp-19) | [BP-33](#bp-33) |
| [BP-21](#bp-21) | Graph accuracy measurement and M2 evaluation | M2 | Evaluation | 23–26 | 6 | EVL, IDX | [BP-04](#bp-04), [BP-15](#bp-15) | — |
| [BP-22](#bp-22) | Server storage and generation catalogue | M3 | Platform | 17–20 | 8 | PLT ×2 | [BP-05](#bp-05), [BP-06](#bp-06) | [BP-23](#bp-23), [BP-24](#bp-24), [BP-25](#bp-25), [BP-27](#bp-27), [BP-37](#bp-37) |
| [BP-23](#bp-23) | Code-host connectors and event pipeline | M3 | Platform | 21–25 | 10 | PLT ×2 | [BP-22](#bp-22) | [BP-24](#bp-24), [BP-25](#bp-25), [BP-41](#bp-41), [BP-47](#bp-47) |
| [BP-24](#bp-24) | Identity, permissions and tenancy | M3 | Security | 24–29 | 10 | SEC, PLT | [BP-22](#bp-22), [BP-23](#bp-23) | [BP-26](#bp-26), [BP-45](#bp-45) |
| [BP-25](#bp-25) | Freshness, rollback and index migrations | M3 | Platform | 26–30 | 6 | PLT | [BP-22](#bp-22), [BP-23](#bp-23) | [BP-26](#bp-26), [BP-33](#bp-33) |
| [BP-26](#bp-26) | Fleet scale, federation and cold tier | M3 | Platform | 30–37 | 12 | PLT, IDX | [BP-24](#bp-24), [BP-25](#bp-25) | [BP-50](#bp-50), [BP-55](#bp-55) |
| [BP-27](#bp-27) | Production observability and cost accounting | M3 | Platform | 31–35 | 5 | PLT | [BP-05](#bp-05), [BP-22](#bp-22) | — |
| [BP-28](#bp-28) | Chunking and situating headers | M4 | Retrieval | 25–26 | 4 | RET, IDX | [BP-08](#bp-08) | [BP-30](#bp-30) |
| [BP-29](#bp-29) | Model gateway and embedding pipeline | M4 | Retrieval | 25–29 | 8 | ML, PLT | [BP-02](#bp-02), [BP-05](#bp-05) | [BP-30](#bp-30) |
| [BP-30](#bp-30) | Dense retrieval, fusion, reranking and query router | M4 | Retrieval | 28–33 | 10 | RET, ML | [BP-11](#bp-11), [BP-28](#bp-28), [BP-29](#bp-29) | [BP-31](#bp-31), [BP-32](#bp-32) |
| [BP-31](#bp-31) | Model selection and the ablation gate | M4 | Evaluation | 32–35 | 6 | EVL, RET | [BP-04](#bp-04), [BP-19](#bp-19), [BP-30](#bp-30) | [BP-33](#bp-33), [BP-48](#bp-48) |
| [BP-32](#bp-32) | Frontier retrieval trials | M4 | Retrieval | 33–40 | 14 | RET, ML, TL | [BP-30](#bp-30), [BP-36](#bp-36) | — |
| [BP-33](#bp-33) | Shadow mode | M5 | Release | 35–37 | 5 | EVL, PLT | [BP-20](#bp-20), [BP-25](#bp-25), [BP-31](#bp-31) | [BP-34](#bp-34) |
| [BP-34](#bp-34) | Read-only pilot and context ablations | M5 | Release | 37–42 | 10 | PM, EVL, RET | [BP-33](#bp-33) | [BP-48](#bp-48), [BP-49](#bp-49), [BP-53](#bp-53) |
| [BP-35](#bp-35) | Build environments and recipe synthesis | M6 | Execution | 29–34 | 10 | AGT, SEC | [BP-17](#bp-17), [BP-36](#bp-36) | [BP-38](#bp-38), [BP-46](#bp-46) |
| [BP-36](#bp-36) | Local sandbox and egress proxy | M6 | Execution | 23–28 | 7 | SEC ×2 | [BP-03](#bp-03), [BP-06](#bp-06) | [BP-32](#bp-32), [BP-35](#bp-35), [BP-37](#bp-37) |
| [BP-37](#bp-37) | Server sandbox and credential isolation | M6 | Execution | 29–35 | 9 | SEC ×2, PLT | [BP-22](#bp-22), [BP-36](#bp-36) | [BP-38](#bp-38), [BP-42](#bp-42), [BP-46](#bp-46) |
| [BP-38](#bp-38) | Verification core gates | M6 | Verification | 33–39 | 12 | AGT ×2, EVL | [BP-16](#bp-16), [BP-35](#bp-35), [BP-37](#bp-37) | [BP-39](#bp-39), [BP-40](#bp-40), [BP-43](#bp-43), [BP-47](#bp-47) |
| [BP-39](#bp-39) | Security, dependency and licence gates | M6 | Verification | 36–40 | 8 | SEC | [BP-38](#bp-38) | [BP-40](#bp-40) |
| [BP-40](#bp-40) | Advanced verification, review and attestation | M6 | Verification | 38–43 | 12 | AGT, SEC, EVL | [BP-38](#bp-38), [BP-39](#bp-39) | [BP-41](#bp-41), [BP-56](#bp-56) |
| [BP-41](#bp-41) | Verification shadow on human pull requests | M6 | Release | 41–44 | 4 | EVL, PM | [BP-23](#bp-23), [BP-40](#bp-40) | [BP-45](#bp-45), [BP-49](#bp-49) |
| [BP-42](#bp-42) | Workspaces and write tools | M7 | Agent | 40–42 | 7 | AGT, IDX | [BP-10](#bp-10), [BP-37](#bp-37) | [BP-43](#bp-43) |
| [BP-43](#bp-43) | Run orchestrator and blueprints | M7 | Agent | 41–45 | 10 | AGT ×2 | [BP-38](#bp-38), [BP-42](#bp-42) | [BP-44](#bp-44), [BP-45](#bp-45) |
| [BP-44](#bp-44) | Planning, conventions, reference agent and intent judge | M7 | Agent | 44–48 | 10 | AGT, RET, EVL | [BP-19](#bp-19), [BP-43](#bp-43) | — |
| [BP-45](#bp-45) | Proposer, policy engine and human review loop | M7 | Security | 43–49 | 9 | SEC, PLT | [BP-24](#bp-24), [BP-41](#bp-41), [BP-43](#bp-43) | [BP-49](#bp-49), [BP-50](#bp-50) |
| [BP-46](#bp-46) | Precise graph and live language servers | M8 | Index | 43–48 | 12 | IDX ×2 | [BP-14](#bp-14), [BP-35](#bp-35), [BP-37](#bp-37) | [BP-54](#bp-54) |
| [BP-47](#bp-47) | Runtime evidence, CI data and service links | M8 | Index | 45–50 | 10 | IDX, EVL | [BP-23](#bp-23), [BP-38](#bp-38) | [BP-54](#bp-54) |
| [BP-48](#bp-48) | Trace-trained rankers and hybrid mode | M8 | Retrieval | 46–52 | 8 | ML, RET | [BP-31](#bp-31), [BP-34](#bp-34) | [BP-56](#bp-56) |
| [BP-49](#bp-49) | Red-team certification | M9 | Security | 49–54 | 10 | SEC ×2, EVL | [BP-34](#bp-34), [BP-41](#bp-41), [BP-45](#bp-45) | [BP-51](#bp-51) |
| [BP-50](#bp-50) | Operational drills and penetration test | M9 | Release | 51–56 | 6 | PLT, SEC | [BP-26](#bp-26), [BP-45](#bp-45) | [BP-51](#bp-51) |
| [BP-51](#bp-51) | Write pilot and general availability | M9 | Release | 53–60 | 10 | PM, AGT, EVL | [BP-49](#bp-49), [BP-50](#bp-50) | [BP-52](#bp-52), [BP-55](#bp-55) |
| [BP-52](#bp-52) | Background agents and change campaigns | Beyond GA | Agent | 61–66 | 10 | AGT ×2 | [BP-51](#bp-51) | — |
| [BP-53](#bp-53) | Evidence-linked generated knowledge | Beyond GA | Context | 49–52 | 8 | RET, ML | [BP-34](#bp-34) | — |
| [BP-54](#bp-54) | Advanced graph inference | Beyond GA | Index | 51–56 | 10 | IDX ×2 | [BP-46](#bp-46), [BP-47](#bp-47) | — |
| [BP-55](#bp-55) | XL scale and platform reach | Beyond GA | Platform | 57–64 | 14 | PLT ×2, IDX | [BP-26](#bp-26), [BP-51](#bp-51) | — |
| [BP-56](#bp-56) | Advanced retrieval and verification research | Beyond GA | Retrieval | 53–58 | 10 | RET, ML, AGT | [BP-40](#bp-40), [BP-48](#bp-48) | — |
| [BP-57](#bp-57) | Flight recorder, diagnostics and replay | LV | Platform | 15–17 | 6 | PLT, EVL | [BP-05](#bp-05), [BP-11](#bp-11) | [BP-58](#bp-58), and every phase from M2 onward |
| [BP-58](#bp-58) | Live evaluation and issue sweep | LV | Evaluation | 61–63 | 3 | EVL, with all tracks | [BP-57](#bp-57), and the offline gates of M1 to M9 | Post-development release |
| | **Total to GA** | | | 1–63 | **415** | | | |
| | **Beyond GA** | | | | **52** | | | |

### 3.6 Alignment with the release stages

`requirement.md` Section 17 defines six release stages. They map to phases as follows.

| Release stage | Starts after | Phases that run it | Gate evidence produced by |
|---|---|---|---|
| 0. Dogfood | BP-12 (the local daemon exists) | CERAG team uses its own tools from M1 onward | BP-13, BP-21 |
| 1. Shadow | BP-20, BP-25, BP-31 | BP-33 | BP-33 |
| 2. Read-only pilot | BP-33 gate | BP-34 | BP-34 |
| 3. Verification shadow | BP-40 | BP-41 | BP-41 |
| 4. Write pilot | BP-49, BP-50 | BP-51 | BP-51 |
| 5. General availability | Write pilot gate | BP-51 | BP-51 |

Under the cap in Section 1.5, development covers release stage 0 only. Stages 1 and 3 are rehearsed offline by replay on historical pull requests (BP-33, BP-41). Stages 1 to 5 with real developers start after BP-58 and are post-development.

---

## 4. Team and staffing

### 4.1 Roles

| Role | Count | Joins | Owns | Profile |
|---|---|---|---|---|
| Tech lead (TL) | 1 | W1 | Architecture, interface freezes, contract, context assembler, citations | Systems engineer with search or compiler background |
| Product and programme manager (PM) | 1 | W1 (half time until W32) | Contract sign-off, pilots, stage gates, stakeholder reporting | Developer-tools product experience |
| Indexing engineer (IDX) | 3 | W1, W1, W7 | Git, storage, parsing, graph, precise indexing, runtime evidence | Rust, parsers, Git internals, static analysis |
| Retrieval engineer (RET) | 1 | W1 | Lexical ranking, routing, repo map, ablations, frontier trials | Information retrieval, ranking evaluation |
| ML engineer (ML) | 1 | W23 | Model gateway, embeddings, rerankers, trace-trained rankers | Embedding models, fine-tuning, inference serving |
| Platform engineer (PLT) | 2 | W1, W15 | Telemetry, server, events, scale, observability, drills | Distributed systems, Kubernetes, Postgres, object storage |
| Security engineer (SEC) | 2 | W1, W23 | Threat model, permissions, sandboxes, policy engine, red team | Isolation technology, authorisation, offensive testing |
| Evaluation engineer (EVL) | 2 | W1, W25 | Harness, datasets, graders, statistics, pilots | Data engineering, experiment design, statistics |
| Agent and verification engineer (AGT) | 2 | W29, W33 | Build environments, verifier, write tools, orchestrator, reference agent | Build systems, testing tools, agent loops |

Peak headcount is 14 engineers plus the PM, reached at W33.

### 4.2 Working model

- **Track leads.** Each track has one named lead who owns its interface documents and its phase exits.
- **Weekly demo.** Every active phase shows working software or evaluation numbers every week.
- **Stage gate review.** At each gate, the TL, PM and security lead review the gate evidence and the updated estimates, and record a go, a go with conditions, or a stop.
- **On-call.** From M3, platform engineers run an on-call rotation for the staging and pilot servers. From M5, the rotation includes one indexing engineer.
- **Interface freezes.** A phase that others depend on publishes its interface (Rust trait, schema, or file format) with a version number before dependants start. Changes after the freeze need the TL's approval and a migration note.

### 4.3 Load versus capacity

The table spreads each phase's effort evenly over its weeks and compares it with the engineers on staff. Capacity left over goes to integration, bug fixing, reviews, support of pilots, on-call and hiring. A utilisation above about 85% in a block means that block depends on overtime or on the TL and PM picking up work.

| Weeks | Engineers on staff | Phase demand (ew per week) | Utilisation | Phases active |
|---|---|---|---|---|
| 1–4 | 7.0 | 5.2 | 75% | 01, 02, 03, 04, 05 |
| 5–8 | 7.5 | 4.4 | 59% | 06, 07, 08, 09 |
| 9–12 | 8.0 | 7.0 | 87% | 07, 08, 09, 10, 11, 12 |
| 13–16 | 8.5 | 6.6 | 78% | 08, 09, 10, 11, 12, 13, 14, 17 |
| 17–20 | 9.0 | 7.9 | 88% | 14, 15, 16, 17, 18, 22 |
| 21–24 | 10.0 | 7.3 | 73% | 15, 16, 18, 19, 21, 23, 24, 36 |
| 25–28 | 12.0 | 9.8 | 81% | 19, 20, 21, 23, 24, 25, 28, 29, 30, 36 |
| 29–32 | 13.0 | 8.0 | 62% | 24, 25, 26, 27, 29, 30, 31, 35, 37 |
| 33–36 | 14.0 | 10.3 | 73% | 26, 27, 30, 31, 32, 33, 35, 37, 38, 39 |
| 37–40 | 14.0 | 9.2 | 66% | 26, 32, 33, 34, 38, 39, 40, 42 |
| 41–44 | 14.0 | 8.6 | 62% | 34, 40, 41, 42, 43, 44, 45, 46 |
| 45–48 | 14.0 | 8.3 | 59% | 43, 44, 45, 46, 47, 48 |
| 49–52 | 14.0 | 7.3 | 52% | 45, 47, 48, 49, 50, 53, 54 |
| 53–56 | 14.0 | 6.4 | 46% | 49, 50, 51, 54, 56 |
| 57–60 | 14.0 | 3.8 | 27% | 51, 55, 56 |

Phase numbers in the last column omit the `BP-` prefix.

Late blocks show low phase utilisation because they are dominated by work the phase model does not count: pilot support, fixing what the drills and the penetration test find, and on-call. Three phases from the "Beyond GA" group are scheduled into that time behind feature flags.

### 4.4 Lean alternative

If the staffing plan cannot be approved, a team of six engineers (TL, two IDX, one RET, one PLT who also covers security, one EVL) can deliver the read path:

| Lean scope | Phases | Approximate calendar |
|---|---|---|
| Local engine and baseline | BP-01 to BP-13 | 18 weeks |
| Graph and context | BP-14 to BP-21 | 14 weeks |
| Minimal server (no fleet scale, single tenant) | BP-22 to BP-25 | 10 weeks |
| Shadow and read-only pilot, lexical and graph only | BP-33, BP-34 | 9 weeks |

That is about 51 weeks to a read-only pilot, with no semantic layer, no write path, and a single-tenant server. The write path would then need the security and agent roles, adding roughly 12 to 14 months. The lean plan is cheaper per month but reaches general availability about a year later, and it postpones the verifier, which has standalone value for human pull requests.

---

## 5. Engineering system

These conventions apply to every phase.

### 5.1 Codebase layout

One monorepo. Rust for services and the local binary, Python for evaluation and ML tooling, TypeScript and Python for the client libraries. Each crate is a boundary owned by one phase.

```
cerag/
├── Cargo.toml                 Rust workspace
├── rust-toolchain.toml        pinned toolchain
├── crates/
│   ├── cerag-core/            IDs, citations, trust classes, errors, config types       BP-02, BP-03
│   ├── cerag-telemetry/       tracing, events, cost meter                              BP-05
│   ├── cerag-git/             hardened Git access, snapshot commits                    BP-06, BP-10
│   ├── cerag-cas/             content-addressed segment store (local, object storage)  BP-06, BP-22
│   ├── cerag-catalog/         generations, refs, overlays (SQLite, Postgres)           BP-06, BP-22
│   ├── cerag-classify/        file classes, secret ranges, Unicode flags               BP-07
│   ├── cerag-parse/           tree-sitter host, language registry, workers             BP-08
│   ├── cerag-facts/           fact segment schema, extractors                          BP-08
│   ├── cerag-link/            symbol table, resolvers, link tables, traversal          BP-14
│   ├── cerag-history/         rename-aware history, syntax diffs, co-change            BP-16
│   ├── cerag-projects/        manifests, lockfiles, projects, build targets            BP-17
│   ├── cerag-lexical/         n-gram index, BM25F, symbol FST, ranking                 BP-09
│   ├── cerag-chunk/           split-then-merge chunker, situating headers              BP-28
│   ├── cerag-models/          model gateway: embeddings, rerankers, LLMs, tokenizers   BP-29
│   ├── cerag-vector/          vector index trait and backends                          BP-30
│   ├── cerag-retrieve/        router, retrievers, fusion, rerank                       BP-30
│   ├── cerag-context/         context assembler, citation validator                    BP-19, BP-20
│   ├── cerag-tools/           tool implementations and the result envelope             BP-11, BP-15
│   ├── cerag-mcp/             MCP protocol layer (2025-11-25 and 2026-07-28)           BP-11
│   ├── cerag-api/             HTTP and gRPC API                                        BP-11, BP-22
│   ├── cerag-daemon/          local daemon, watcher, overlay, IPC                      BP-10, BP-12
│   ├── cerag-server/          query nodes, pipeline workers, admin API                 BP-22 to BP-27
│   ├── cerag-connectors/      GitHub, GitLab, CI providers                             BP-23, BP-47
│   ├── cerag-authz/           identity, ACL mirroring, query-time filters              BP-24
│   ├── cerag-sandbox/         sandbox drivers, egress proxy, guest agent               BP-36, BP-37
│   ├── cerag-buildenv/        recipe detection, validation, synthesis                  BP-35
│   ├── cerag-verify/          gates, reports, attestations                             BP-38 to BP-40
│   ├── cerag-agent/           write tools, run orchestrator, blueprints                BP-42 to BP-44
│   ├── cerag-policy/          policy engine, information-flow labels, proposer         BP-45
│   └── cerag-cli/             the `cerag` binary                                       BP-11, BP-12
├── languages/<lang>/          tree-sitter query packs, resolver config, golden tests   BP-08, BP-14
├── rules/                     classification, expansion, routing, gate rules (data)    many
├── eval/                      Python package: runner, tasks, graders, stats, reports   BP-04 onward
├── ml/                        Python: model selection, fine-tuning, pruner             BP-31, BP-32, BP-48
├── sdk/ts/, sdk/py/           code-mode client libraries                               BP-32
├── deploy/                    Helm charts, Terraform, images, sandbox host config      BP-22, BP-37
└── docs/                      contract, threat model, ADRs, runbooks, tool reference
```

### 5.2 Core interfaces

These traits are the seams between phases. They are frozen, with a version number, by the phase that owns them. The signatures are sketches; the owning phase writes the final versions.

```rust
// cerag-cas (BP-06): content-addressed storage. Writes are idempotent.
pub trait SegmentStore: Send + Sync {
    fn get(&self, key: &SegmentKey) -> Result<Option<Bytes>>;
    fn put(&self, key: &SegmentKey, bytes: Bytes) -> Result<()>;
    fn contains(&self, key: &SegmentKey) -> Result<bool>;
}

// cerag-catalog (BP-06, BP-22): generations are immutable; refs move atomically.
pub trait Catalog: Send + Sync {
    fn publish(&self, g: &GenerationRecord) -> Result<GenerationId>;
    fn move_ref(&self, repo: RepoId, name: &str, to: GenerationId, expect: Option<GenerationId>) -> Result<()>;
    fn resolve(&self, repo: RepoId, spec: &ScopeSpec) -> Result<ResolvedScope>;
}

// cerag-facts (BP-08): extraction is a pure function of blob bytes, path class and version.
pub trait Extractor: Send + Sync {
    fn id(&self) -> ExtractorId;
    fn version(&self) -> ExtractorVersion;
    fn handles(&self, lang: Language) -> bool;
    fn extract(&self, input: &BlobInput<'_>) -> Result<FactSegment, ExtractError>;
}

// cerag-link (BP-14): one resolver per language family.
pub trait ModuleResolver: Send + Sync {
    fn resolve(&self, spec: &ImportSpec, from: FileId, ctx: &ProjectContext) -> Resolution;
}

// cerag-retrieve (BP-09, BP-30): every retriever filters before choosing its top k.
pub trait Retriever: Send + Sync {
    fn kind(&self) -> RetrieverKind;
    fn search(&self, q: &Query, scope: &ResolvedScope, acl: &AclFilter, k: usize) -> Result<Vec<Candidate>>;
}

// cerag-vector (BP-30)
pub trait VectorIndex: Send + Sync {
    fn upsert(&self, ns: &Namespace, items: &[VectorItem]) -> Result<()>;
    fn search(&self, ns: &Namespace, v: &[f32], filter: &Filter, k: usize) -> Result<Vec<ScoredId>>;
}

// cerag-models (BP-29): the only path to any model.
pub trait ModelProvider: Send + Sync {
    fn embed(&self, req: EmbedRequest) -> Result<EmbedResponse>;
    fn rerank(&self, req: RerankRequest) -> Result<RerankResponse>;
    fn complete(&self, req: CompletionRequest) -> Result<CompletionResponse>;
    fn count_tokens(&self, text: &str, family: ModelFamily) -> Result<usize>;
    fn data_class(&self) -> DataHandlingClass;   // used by the external-processing policy
}

// cerag-sandbox (BP-36, BP-37)
pub trait SandboxDriver: Send + Sync {
    fn create(&self, spec: &SandboxSpec) -> Result<Box<dyn Sandbox>>;
}
pub trait Sandbox {
    fn exec(&mut self, cmd: &Command, limits: &Limits) -> Result<ExecResult>;
    fn copy_in(&mut self, from: &Path, to: &Path) -> Result<()>;
    fn copy_out(&mut self, from: &Path, to: &Path) -> Result<()>;
    fn snapshot(&mut self) -> Result<SnapshotId>;
    fn destroy(self: Box<Self>) -> Result<()>;
}

// cerag-verify (BP-38)
pub trait Gate: Send + Sync {
    fn id(&self) -> GateId;
    fn applies(&self, ctx: &VerifyContext) -> bool;
    fn run(&self, ctx: &mut VerifyContext) -> GateResult;   // findings in SARIF, status, evidence
}

// cerag-connectors (BP-23)
pub trait Connector: Send + Sync {
    fn list_refs(&self, repo: &RepoRef) -> Result<Vec<RefObservation>>;
    fn read_permissions(&self, repo: &RepoRef) -> Result<AclSnapshot>;
    fn verify_webhook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Event>;
    fn open_draft_pull_request(&self, req: &PullRequestSpec, token: &ScopedToken) -> Result<PullRequestRef>;
}

// cerag-policy (BP-45): deterministic, outside the model.
pub trait PolicyEngine: Send + Sync {
    fn decide(&self, session: &SessionCapabilities, action: &Action) -> Decision;
}
```

### 5.3 Technology choices and spikes

| Area | Choice | Alternatives | Decided in | Spike before committing |
|---|---|---|---|---|
| Core language | Rust | Go | BP-02 (D2) | None |
| Git access | `gix` (gitoxide), with the `git` binary for rare operations | libgit2 | BP-06 | Blame and rename-aware diff performance on a class M repository |
| Segment encoding | Versioned header plus `postcard` body, zstd-compressed | `rkyv` (zero-copy), FlatBuffers | BP-06 | Read latency of fact segments at p95 |
| Hashing | BLAKE3 for segment keys and manifest nodes | SHA-256 | BP-06 | None |
| Parsing | tree-sitter, grammars statically linked and pinned | Language-specific parsers | BP-08 | None |
| Regex and substring index | In-process positional trigram index; sparse n-grams as an option | Zoekt as a sidecar | BP-09 (D3) | Build size and query latency against Zoekt on one class L repository |
| Ranked lexical | Tantivy with a custom code tokenizer | OpenSearch | BP-09 | None |
| Symbol lookup | `fst` crate automata for prefix and fuzzy match | Tantivy fields | BP-09 | None |
| Incremental computation | Memoised query graph with early cutoff (`salsa` style) | Hand-written invalidation | BP-14 | Adopt the `salsa` crate or hand-roll |
| MCP | Official Rust SDK if it supports revision 2026-07-28 at BP-11 start; otherwise an in-house protocol layer | Other SDKs | BP-11 | One-week conformance spike |
| Local catalogue | SQLite | sled | BP-06 | None |
| Server catalogue | Postgres | CockroachDB | BP-22 | None |
| Object storage | `object_store` crate (S3, GCS, Azure, MinIO) | Provider SDKs | BP-22 | None |
| Event streaming | NATS JetStream | Kafka | BP-23 | Replay and deduplication behaviour |
| Vector index, embedded | LanceDB, `usearch` or `sqlite-vec` | — | BP-30 | Three-way bake-off on recall, latency and filtered search |
| Vector index, server | Qdrant or Postgres with pgvector | Managed services | BP-30 (D7) | Filtered-search latency at realistic ACL complexity |
| Self-hosted model serving | An open inference server for embedding and reranking models | Custom serving | BP-29 | Throughput per GPU |
| Policy engine | Cedar (`cedar-policy` crate) | OPA and Rego, hand-written rules | BP-45 | Expressiveness for capability and information-flow rules |
| Local sandbox | bubblewrap and seccomp on Linux, Seatbelt on macOS; evaluate the open-source sandbox runtime from Anthropic as a base | Containers | BP-36 | Reuse versus own implementation |
| Server sandbox | Firecracker with the jailer; gVisor where KVM is unavailable | Kata Containers | BP-37 (D8) | Warm-pool restore time |
| Static analysis | Semgrep, plus CodeQL where licensing allows | Language linters only | BP-39 | Licence review for private code |
| Secrets | Gitleaks rules in-process, TruffleHog for verified secrets | One tool | BP-07, BP-39 | None |
| Dependencies and SBOM | OSV-Scanner, Syft, CycloneDX, ScanCode | Trivy, Grype | BP-39 | None |
| Attestation | in-toto statements signed with Sigstore or a KMS key | Custom signatures | BP-40 | Key custody model |
| Telemetry | OpenTelemetry, with GenAI conventions behind an adapter | Vendor SDKs | BP-05 | None |
| Evaluation runner | Thin in-house runner reusing standard task formats | An existing evaluation framework | BP-04 | Two-day trial of one existing framework |

### 5.4 Environments

| Environment | Purpose | Introduced in | Data |
|---|---|---|---|
| Developer laptop | Build, unit tests, local daemon | BP-01 | Public and synthetic repositories only |
| CI | Every change: build, tests, golden, determinism, small evaluation subset | BP-01 | Public repositories, fixtures |
| Evaluation cluster | Containerised task environments and agent runs | BP-04 | Private evaluation set, under trace policy |
| Staging | Team server with pilot repositories mirrored | BP-22 | Pilot repositories |
| Sandbox host fleet | MicroVM hosts for builds, tests and agent runs | BP-37 | Pilot repositories inside sandboxes only |
| Pilot production | Read-only pilot, then write pilot | BP-33 | Opted-in repositories |
| Production | General availability | BP-51 | All onboarded repositories |

Under the cap in Section 1.5, only the developer laptop and CI (within the code host's free allowance) are used during development. The evaluation cluster, staging and the sandbox fleet are replaced by containers on the development machine. Pilot production and production are post-development.

### 5.5 CI and delivery pipeline

| Cadence | What runs | Budget |
|---|---|---|
| Every change | Format, lint, unit tests, golden extractor tests, contract tests for touched tools, determinism tests, licence and advisory checks on dependencies | Under 15 minutes |
| Every change to retrieval, context, tools or agent code | Offline evaluation: the retrieval-only benchmark on mined tasks, and replay of stored run bundles against the new build (BP-57). No model call | Under 30 minutes |
| Nightly | Fuzzing (time-boxed), benchmarks with regression alarms, the full retrieval-only benchmark, red-team containment scenarios implemented so far | Overnight |
| Weekly | Full offline benchmark for all active profiles on the scripted model; the issue finder over the week's run bundles | One day |
| Once, at BP-58 | The live evaluation: rehearsal, smoke run, main run and confirmation run, inside the $20 ledger | Three weeks |
| Release | Signed binaries and images, SBOM, release notes, staged rollout with automatic rollback on canary failure | Per release train, every two weeks from M1 |

### 5.6 Testing strategy

- **Unit tests** in every crate.
- **Golden tests** for every extractor, resolver and chunker: fixture repositories with expected facts, edges and chunks checked in.
- **Property-based tests** for invariants: determinism, budget limits, citation validity, manifest diffs, incremental-equals-full.
- **Contract tests** for every tool: schema validity, output caps, pagination, error shape, scope header, trust labels, 1,000-repeat determinism.
- **Fuzzing** of parsers, classifiers, the regex planner, manifest decoding and the MCP protocol layer.
- **Benchmarks** for latency and throughput targets in `requirement.md` Sections 8.13 and 19.1, with regression alarms.
- **Fault injection** for the server: killed workers, dropped events, corrupted segments, slow object storage.
- **Evaluation** through the harness, with confidence intervals. Before BP-58 it is offline: the scripted model and the retrieval-only benchmark (Section 1.5).
- **Replay tests** from BP-57: stored run bundles are replayed against each new build, and any change in a tool result is a reported difference that must be explained.
- **Red-team scenarios** from `requirement.md` Section 16.6, added by the phase that introduces the relevant boundary.

### 5.7 Decision records and feature flags

- Every choice in Section 5.3 and every open decision D1 to D21 gets an architecture decision record in `docs/adr/` with context, options, decision, consequences and a review date.
- Every frontier capability and every new retrieval layer ships behind a flag in the `cerag-core` flag registry. Flags are configured per tenant and per repository, recorded in the generation manifest when they change indexing, and reported by `index_status`.
- A flag is removed only after the feature has passed its gate and run for one release train in production.

### 5.8 Definition of done

A task is done when:

1. The code is merged with review by an owner of the touched crate.
2. Unit, golden and contract tests are in CI and passing.
3. Determinism and budget invariants still hold.
4. Telemetry spans, metrics, cost events and decision records exist for new operations, and they appear in the run bundle (BP-57).
5. Content-producing paths go through the redaction and trust-labelling functions.
6. Documentation for any new tool, configuration key or operational procedure is written.
7. If the task changes retrieval or agent behaviour, the offline evaluation and the replay of stored bundles show no regression beyond tolerance.
8. The task spent nothing: no paid model call and no paid service (Section 1.5).

### 5.9 Phase exit checklist

A phase exits when:

1. All exit criteria in its card are met, with evidence linked.
2. Its interface is frozen and versioned.
3. The threat model and control mapping are updated if the phase added a boundary.
4. Red-team scenarios for new boundaries are implemented and passing.
5. Actual effort is recorded against the estimate.
6. Open issues are triaged into later phases or the backlog.

---

## 6. Build phases

### 6.1 Stage M0 · Foundations

**Weeks 1 to 4 · 5 phases · 21 engineer-weeks.** Make every later decision measurable and settle the decisions that are expensive to change.

*Usable result:* Signed contract, threat model, decision records, a mined task set, and an evaluation harness proved offline. The baseline report for profile B0 comes from BP-58. *Gate:* Offline: harness proved end to end on the scripted model; at least 100 tasks mined; contract and threat model signed. Live check at BP-58: the B0 baseline.

Stage M0 builds nothing a user sees. It builds the instruments: a contract that defines success, a threat model that defines the boundaries, and an evaluation harness that measures today's agents on your own repositories. Everything after M0 is judged against what M0 measures.

**Go or stop.** If fewer than 100 usable tasks can be mined from the pilot repositories, extend BP-04 by two weeks and add owner-written questions. Later stages may start without the live baseline, which is measured in BP-58 against the finished system. They may not start without the mined task set, because every offline gate from M1 onward is graded against it.

<a id="bp-01"></a>

#### BP-01 · Repository bootstrap and engineering system

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M0 | Foundation | 1–2 | 4 ew | PLT, IDX | — | [BP-04](#bp-04), [BP-05](#bp-05), [BP-06](#bp-06) |

**What this phase is for.** Create the monorepo, the build, the CI pipeline and the conventions that every later phase relies on, so that no phase has to invent its own.

**What it fixes.**
- Components built with different toolchains, dependency policies and test styles, which drift apart and cannot be released together.
- No place to check determinism, which content addressing depends on.
- An unexamined supply chain for CERAG itself (`SEC-040`).

**What it costs.**
- **Effort:** 4 engineer-weeks over weeks 1 to 2 (PLT, IDX).
- **Run cost:** CI runners and caches, illustratively $500 to $1,500 per month at this stage. **Under the cap (Section 1.5):** none; CI stays inside the code host's free allowance, and `make check` runs the same checks locally.
- **Ongoing cost:** About 0.2 of an engineer to keep CI fast and dependencies current.
- **Trade-offs:** A Rust-first codebase narrows the hiring pool and lengthens onboarding for engineers from other languages.
- **Main risk:** Spending weeks on tooling. **Fallback:** Keep to the minimum listed here and add tooling when a phase needs it.

**Deliverables.**
- Cargo workspace with skeleton crates from Section 5.1, pinned toolchain, Python `eval` package skeleton.
- CI pipeline for the "every change" row in Section 5.5.
- Supply-chain checks: dependency licence allowlist, advisory database check, banned crates, SBOM generation, signed test release.
- Test harness crates: determinism helper, golden-test runner, fuzz targets skeleton, benchmark harness.
- ADR template, contribution guide, code owners file, feature-flag registry.

**Design details.**
- *Dependency policy.* A `cargo-deny` configuration with a licence allowlist (MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0 on review), a ban list, and a single-version rule for core dependencies. Python dependencies are locked with hashes.
- *Determinism helper.* `assert_deterministic(f, inputs, runs=20, threads=[1, 8])` runs a function repeatedly with shuffled thread pools and compares output bytes. Every extractor, index builder and tool uses it.
- *Golden runner.* Fixtures under `languages/<lang>/golden/<case>/` with `input/` and `expected.json`. `UPDATE_GOLDEN=1` rewrites expectations, and CI fails if expectations change without a reviewer from the owning team.
- *Feature flags.* A typed registry in `cerag-core`: name, owner, default, scope (tenant, repository), whether it affects index contents. Flags that affect index contents are hashed into the generation's configuration hash.
- *Releases.* Reproducible builds checked by building twice and comparing hashes. Artefacts signed with Sigstore. SBOM in CycloneDX format attached to every release.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 01.1 | Workspace, crate skeletons, toolchain pinning, Python package skeleton | 1 |
| 01.2 | CI pipeline with caching and required checks | 1 |
| 01.3 | Supply-chain checks, SBOM, signed and reproducible test release | 1 |
| 01.4 | Determinism, golden, fuzz and benchmark harnesses | 0.5 |
| 01.5 | ADR process, contribution guide, code owners, feature-flag registry | 0.5 |

**Tests and evidence.** CI runs green on the skeleton. Two independent builds of `cerag-cli` produce identical hashes. A deliberately disallowed dependency fails CI.

**Exit criteria.** A new engineer can clone, build and run all tests in under 15 minutes. CI completes in under 10 minutes on the skeleton. A signed test release with an SBOM exists.

**Requirements covered.** SEC-040, NFR-080, NFR-082, CON-043.

<a id="bp-02"></a>

#### BP-02 · Engineering contract, configuration schema and decision records

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M0 | Foundation | 1–3 | 4 ew | TL, PM | — | [BP-03](#bp-03), [BP-04](#bp-04), [BP-29](#bp-29) |

**What this phase is for.** Turn `requirement.md` Section 7 into a signed engineering contract and a machine-readable configuration, and settle the decisions that block code.

**What it fixes.**
- "Done" has no definition, so every review becomes a debate about taste.
- Budgets exist on paper but nothing can enforce them.
- Open decisions (implementation language, deployment target, lexical engine, tenancy) block the first lines of code.

**What it costs.**
- **Effort:** 4 engineer-weeks over weeks 1 to 3 (TL, PM).
- **Run cost:** None.
- **Ongoing cost:** The contract is updated at every stage gate, about one day per gate.
- **Trade-offs:** Early decisions may need revisiting. ADRs make the reasoning explicit so that revisiting is cheap.
- **Main risk:** Analysis paralysis. **Fallback:** The phase is time-boxed to three weeks. Any decision not made by then takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.

**Deliverables.**
- `docs/contract.md`: task classes T1 to T6, scope rules, budgets, the "what runs where" table, licensing register, acceptance rules, autonomy levels A0 to A4, protocol contract, effective-context ceilings.
- `.cerag.yaml` schema (JSON Schema), validator, and `cerag config check --explain` with a dry run that prints what would be indexed and why.
- Budget object model used by the control plane.
- Provider data-handling register: retention, training use and region for each candidate model provider.
- ADRs for D1, D2, D3, D4, D11, D12, D13, D14 and D20.
- Three pilot repositories chosen with named owners, using the checklist in Appendix A.

**Design details.**
- *Budget model.* `Budget { latency_ms, tool_calls, retrieved_tokens, model_tokens, wall_clock_s, cost_usd }` with `default` and `max` per task class, overridable per tenant and repository within tenant maximums. Enforcement points: the tool gateway (tool calls, retrieved tokens), the model gateway (model tokens, cost), and the run orchestrator (wall clock).
- *Effective-context ceiling.* A table keyed by model family: advertised window, initial ceiling (the smaller of 50% of the window and 120,000 tokens), and the date it was last calibrated by the context-rot test (EVAL-078).
- *Autonomy levels.* An enum A0 to A4 stored per repository; each level lists the approvals it requires. The default is A0.
- *Configuration.* The schema follows `requirement.md` Appendix B. Every key has a default. Unknown keys are errors, not warnings.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 02.1 | Contract document, review with engineering and security, sign-off | 1.5 |
| 02.2 | Configuration schema, validator, explain and dry-run commands | 1 |
| 02.3 | ADRs for the blocking decisions | 1 |
| 02.4 | Pilot repository selection and provider data-handling register | 0.5 |

**Tests and evidence.** The schema validates the configurations of all three pilot repositories. A property test checks that every key has a default and a description.

**Exit criteria.** Contract signed by the engineering and security owners. ADRs accepted for every blocking decision. Pilot repositories confirmed with owners who agree to label evaluation tasks.

**Requirements covered.** CON-001 to CON-052, CON-070 to CON-075, NFR-061.

<a id="bp-04"></a>

#### BP-04 · Evaluation harness v0 and baseline B0

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M0 | Evaluation | 1–4 | 8 ew | EVL, RET | [BP-01](#bp-01), [BP-02](#bp-02) | [BP-13](#bp-13), [BP-21](#bp-21), [BP-31](#bp-31) |

**What this phase is for.** Build the measuring instrument before the thing being measured: an evaluation harness, a first private task set mined from the pilot repositories, and a baseline of today's agents with shell tools only.

**What it fixes.**
- Decisions made by intuition or vendor claims (gap G3).
- Reliance on public benchmarks that are contaminated or disputed.
- No way to tell whether any later layer helps.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 1 to 4 (EVL, RET).
- **Run cost:** None under the cap: the phase runs on the scripted model and on containers on the development machine. Baseline runs move to BP-58. (Funded-team figure: $2,000 to $6,000 of model usage.)
- **Ongoing cost:** About one engineer-week per month to refresh tasks and keep environments building.
- **Trade-offs:** The visible product starts four weeks later.
- **Main risk:** Too few merged pull requests with linked issues and tests. **Fallback:** Add owner-written questions for T1 to T3 and synthetic tasks (BP-35) later.

**Deliverables.**
- Task record format (as in `requirement.md` Appendix C) and a task miner for the pilot repositories.
- Task environment builder: a container image per task at the base commit, with dependencies installed and tests runnable.
- Runner with adapters for at least two agent harnesses and one minimal shell-only harness.
- Graders: T1 (gold location in top k), T2 (rubric with a calibrated judge, citation check stub), T3 (affected-set precision and recall), T6 (hidden fail-to-pass and pass-to-pass tests).
- Metrics, paired bootstrap confidence intervals, per-slice reports, a cost-quality plot.
- Profiles B0 and B0-LC.
- Validity review template and shortcut detector v0.
- A scripted model and a retrieval-only benchmark (Section 1.5), so that the harness and every later offline gate run without a paid model.
- The baseline report for B0 and B0-LC is produced in BP-58, not here.

**Design details.**
- *Task mining.* From each pilot repository, select merged pull requests after the newest model training cutoff that link an issue and change at least one test file. Run tests at the base and merge commits in the task container to split fail-to-pass from pass-to-pass. Gold context is the set of changed files and symbols, with a human-verified sample.
- *Runner.* For each task, start the container with the repository at the base commit, the agent harness, and the profile's tools. Network is closed except for the model API through a logging proxy. The full trace (tool calls, arguments, results, tokens, time) is stored as OpenTelemetry-compatible JSON.
- *Contamination controls.* Canary strings in private task data. A model cutoff table. Perturbation variants (identifier renames, file moves, comment removal) generated for a sample.
- *Shortcut detector v0.* Flags traces that read Git history beyond the base commit, contact hosts other than the model API, or open files outside the repository.
- *Statistics.* Paired comparisons by task. Three seeds for stochastic agents. Minimum detectable effect reported with every comparison.
- *Framework choice.* Two days are spent trying one existing evaluation framework. The default is a thin in-house runner that keeps standard task formats.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 04.1 | Task schema, miner, environment builder | 2.5 |
| 04.2 | Runner and adapters for two agent harnesses plus a shell-only harness | 2 |
| 04.3 | Graders and metrics, including context precision and recall | 1.5 |
| 04.4 | Statistics, reports, cost-quality plot, validity template, shortcut detector | 1 |
| 04.5 | Scripted model, retrieval-only benchmark, and an end-to-end run of the harness on both (baseline runs move to BP-58) | 1 |

**Tests and evidence.** Re-running the retrieval-only benchmark reproduces its results exactly. The harness completes an end-to-end run on the scripted model for each adapter. Graders are tested on hand-labelled examples.

**Exit criteria.** At least 100 tasks mined and validated. The harness runs end to end on the scripted model with two harness adapters. Validity review recorded for the gating set. The offline evaluation runs in CI in under 30 minutes. Deferred to BP-58: the B0 report with confidence intervals.

**Requirements covered.** EVAL-001 to EVAL-005, EVAL-010 to EVAL-016, EVAL-020 to EVAL-023, EVAL-025, EVAL-026, EVAL-070, EVAL-071, RET-001 to RET-003, RET-050 to RET-053, RET-060.

<a id="bp-03"></a>

#### BP-03 · Threat model and trust model

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M0 | Security | 2–4 | 3 ew | SEC, TL | [BP-02](#bp-02) | [BP-36](#bp-36) |

**What this phase is for.** Write the threat model and encode the trust model in code before any repository content is read, so that security is designed in rather than added.

**What it fixes.**
- Security arriving at phase 9, after the storage format, sandbox and trust model are fixed (gap G4 in `requirement.md`).
- Ambiguous trust boundaries that each engineer interprets differently.
- No inventory of the channels through which data could leave.

**What it costs.**
- **Effort:** 3 engineer-weeks over weeks 2 to 4 (SEC, TL).
- **Run cost:** None.
- **Ongoing cost:** About one day per phase exit to update the model.
- **Trade-offs:** Some convenient designs are ruled out early, such as a tool that fetches arbitrary URLs.
- **Main risk:** The document goes stale. **Fallback:** The phase exit checklist (Section 5.9) requires an update whenever a boundary is added.

**Deliverables.**
- `docs/threat-model.md`: assets, actors, the seven trust boundaries, ranked abuse cases, and the control that answers each.
- Control mapping to the OWASP agentic risks, with an owning phase for every control.
- Exfiltration channel inventory: network, pull-request and commit content, logs, package-manager requests, DNS, prompts to providers.
- Control registry marking each control as preventive (deterministic or containment) or detective (model-based or heuristic).
- `cerag-core::trust` module with trust classes and propagation rules.

**Design details.**
- *Trust classes.* `enum TrustClass { System, ReviewedRepo, UnreviewedRepo, External, ThirdParty }`. Combining content takes the least trusted input. No class grants instruction authority; the class only controls which capabilities a session may combine.
- *Labelled values.* `struct Labeled<T> { value: T, trust: TrustClass, provenance: SmallVec<[SourceRef; 2]> }`. Every content-producing API returns labelled values, which later feed information-flow checks (BP-45).
- *Control registry.* A YAML file: control ID, requirement IDs, preventive or detective, owning phase, test that proves it. CI fails if a control has no test once its phase has exited.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 03.1 | Threat-model workshops and document | 1.5 |
| 03.2 | Control mapping, exfiltration inventory, control registry | 0.5 |
| 03.3 | Trust classes and labelled values in `cerag-core`, with tests | 0.5 |
| 03.4 | Security checklist for phase exits | 0.5 |

**Tests and evidence.** Unit tests for trust propagation. A review session with security engineering.

**Exit criteria.** Security engineering has reviewed the model. Every high-severity abuse case maps to a planned control with an owning phase.

**Requirements covered.** CON-060, SEC-001, SEC-008, SEC-016, SEC-081.

<a id="bp-05"></a>

#### BP-05 · Telemetry and cost-meter skeleton

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M0 | Platform | 2–3 | 2 ew | PLT | [BP-01](#bp-01) | [BP-06](#bp-06), [BP-22](#bp-22), [BP-27](#bp-27), [BP-29](#bp-29) |

**What this phase is for.** Make every operation traceable and every cost countable from the first line of product code.

**What it fixes.**
- Slow or wrong answers with no way to see which component caused them (gap G8).
- No cost accounting until it is too late to design for it.
- Source code leaking into logs.

**What it costs.**
- **Effort:** 2 engineer-weeks over weeks 2 to 3 (PLT).
- **Run cost:** A local trace collector in development. Production backends come in BP-27.
- **Ongoing cost:** Small. Span names are part of each phase's definition of done.
- **Trade-offs:** A small overhead on every call.
- **Main risk:** The agent and MCP telemetry conventions are still changing. **Fallback:** All convention-specific names live in one adapter module.

**Deliverables.**
- `cerag-telemetry`: tracing setup with OTLP export, span naming rules, an adapter for the GenAI and MCP conventions, and stable internal event types.
- Cost meter API: `record_cost(kind, units, price_ref, attribution)`.
- Trace ID propagation, including into tool results.
- Log redaction policy and a lint that rejects logging of content types.

**Design details.**
- Internal events are defined once (`ToolCalled`, `RetrieverQueried`, `ModelCalled`, `SandboxExec`, `GatePassed`, and so on). The adapter maps them to whatever attribute names the external conventions currently use.
- Logs carry IDs, sizes, durations and statuses. Content goes only to the trace store, under the data-governance policy.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 05.1 | Tracing crate, span conventions, convention adapter | 1 |
| 05.2 | Cost meter and log redaction policy with lint | 1 |

**Tests and evidence.** A sample request produces one connected trace. The redaction lint catches a seeded violation.

**Exit criteria.** Every crate skeleton emits spans through the shared crate. Cost events can be aggregated by tenant, repository and task.

**Requirements covered.** NFR-040, NFR-042, NFR-090.


### 6.2 Stage M1 · Local engine

**Weeks 5 to 14 · 8 phases · 64 engineer-weeks.** Ship a local MCP server whose lexical and symbol tools beat shell search.

*Usable result:* One binary that indexes a repository, including uncommitted edits, and serves the core tools. *Gate:* Offline: on the retrieval-only benchmark, lexical and symbol search beats a ripgrep keyword baseline on gold-file recall at 10 and on tokens returned; router accuracy at least 0.90 on a held-out set. Live check at BP-58: B1 against B0 with agents; tool selection at least 0.90.

Stage M1 builds the local engine: hardened Git access, content-addressed storage, classification, parsing for ten Tier 1 languages, lexical and symbol search, the working-tree overlay, and an MCP server with the core tools, packaged as one binary. It ends with the first comparison against the baseline.

**Go or stop.** If lexical and symbol search does not beat the ripgrep keyword baseline on the retrieval-only benchmark, stop before M2. Investigate ranking, query routing and output size with the decision records, and fix them before adding the graph. The agent comparison of B1 against B0 is deferred to BP-58. If it fails there, the same rule applies before any post-development release.

<a id="bp-06"></a>

#### BP-06 · Git access, content-addressed store and generations

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Index | 5–8 | 8 ew | IDX ×2 | [BP-01](#bp-01), [BP-05](#bp-05) | [BP-07](#bp-07), [BP-08](#bp-08), [BP-10](#bp-10), [BP-22](#bp-22), [BP-36](#bp-36) |

**What this phase is for.** Build the storage foundation: safe Git access, content-addressed storage for everything derived from code, and immutable generations that can be published and rolled back atomically.

**What it fixes.**
- Answers that cannot be reproduced because the index has no commit identity.
- Re-processing unchanged files on every push.
- No way back from a bad index.
- Clones that run hooks and filters from untrusted repositories.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 5 to 8 (IDX ×2).
- **Run cost:** None beyond development machines.
- **Ongoing cost:** Format migrations when the segment schema changes, handled by versioned headers.
- **Trade-offs:** Immutability needs garbage collection. Structural sharing makes manifests more complex than a flat file list.
- **Main risk:** Gaps in the Git library for blame or rename detection. **Fallback:** Use the `git` binary for those operations behind the same interface.

**Deliverables.** `cerag-git`, `cerag-cas`, `cerag-catalog` (SQLite backend), the manifest format, generation records, publish, rollback and garbage collection.

**Design details.**
- *Hardened Git.* Clones and fetches run with hooks disabled, filter and diff drivers ignored, `protocol.allow` limited to HTTPS and SSH, no submodule recursion, `core.fsmonitor` off, and partial clones (`--filter=blob:none`) for large repositories. Symlinks are recorded, never followed.
- *Segment keys.* `SegmentKey = BLAKE3(blob_oid ‖ path_class ‖ extractor_id ‖ extractor_version ‖ config_hash)`. Segments are written as `tmp` then renamed, zstd-compressed, with a versioned header and a checksum verified on read.
- *Manifest as a Merkle tree.* Each directory is a node listing sorted entries: a child directory hash, or a file record `{ blob_oid, size, class_flags, language, segments: [(extractor_id, segment_key)] }`. A node's hash is BLAKE3 of its canonical encoding. Unchanged subtrees keep their hashes, so two generations share almost all nodes and a diff walks only changed subtrees.
- *Generation record.*

```json
{
  "id": "g-01JCD2Q9",
  "repo": "github.com/acme/payments",
  "commit": "4f2a9c1e…",
  "parent": "g-01JCD1ZZ",
  "kind": "base",
  "root_manifest": "b3:9a1f…",
  "layers": { "facts": "ready", "lexical": "ready", "link": "pending", "vector": "absent", "precise": "absent" },
  "extractor_set": "b3:77c0…",
  "model_versions": {},
  "stats": { "files": 48211, "bytes": 912003117 },
  "created_at": "2027-02-11T10:12:03Z",
  "checksum": "b3:0c41…"
}
```

- *Catalogue.* Tables `repository`, `generation`, `ref_pointer`, `ref_observation`, `segment_ref`. Publishing inserts the generation and moves the ref pointer in one transaction with a compare-and-swap on the expected previous generation.
- *Garbage collection.* Mark from retained generations (last N per ref, plus those pinned by overlays, runs or attestations), then sweep unreferenced segments older than a grace period.
- *Encoding decision.* `postcard` with zstd by default. If fact-segment read latency misses its target, switch to `rkyv` behind the versioned header.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 06.1 | Git wrapper with hardened clone and fetch, partial clones, submodule and LFS pointers | 2 |
| 06.2 | Content-addressed store, encoding ADR, checksums | 2 |
| 06.3 | Merkle manifest and generation records | 2 |
| 06.4 | SQLite catalogue, atomic publish, rollback pointer, garbage collection | 2 |

**Tests and evidence.** Ingesting the same commit twice produces byte-identical manifests. Killing the process during publish never leaves a half-published generation. A hostile-repository fixture set (hooks, filters, symlinks out of the tree, path traversal names) ingests safely. Property tests check manifest diffs against brute-force comparison.

**Exit criteria.** Idempotent ingestion proved. Local rollback in under 10 ms. Hostile-repository suite passes.

**Requirements covered.** ING-001 to ING-007, ING-083, INC-060, INC-061.

<a id="bp-07"></a>

#### BP-07 · File classification and ingestion hygiene

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Index | 7–9 | 6 ew | IDX, SEC | [BP-06](#bp-06) | [BP-09](#bp-09) |

**What this phase is for.** Decide what each file is before anything else touches it, and keep secrets, hostile input and invisible characters from entering the index.

**What it fixes.**
- Generated and vendored code drowning real results and inflating embedding cost.
- Secrets in indexes, logs and outbound requests.
- Hidden Unicode that makes code read differently to people and to models.
- Pathological files that crash or stall parsers.

**What it costs.**
- **Effort:** 6 engineer-weeks over weeks 7 to 9 (IDX, SEC).
- **Run cost:** None.
- **Ongoing cost:** Rule maintenance, about half a day per month.
- **Trade-offs:** Misclassification hides files. The explain command makes this visible.
- **Main risk:** Secret detection false positives that hide real code. **Fallback:** Redact only the matched value, keep line structure, and allow per-repository suppressions reviewed by owners.

**Deliverables.** `cerag-classify` with a rules engine, `rules/classify/*.yaml`, secret-range detection, the `ContentView` redaction API, Unicode and hostile-input guards, `cerag explain file <path>`, and a precision report on a labelled sample.

**Design details.**
- *Classification order.* Ignore rules, then `.gitattributes` (`linguist-generated`, `linguist-vendored`), then header markers in the first 2 KB ("Code generated … DO NOT EDIT", `@generated`), then known generator outputs, then path conventions, then heuristics. Minified files: average line length above 300 characters, or any line above 2,000 characters with a low whitespace ratio. The output is a bitset of classes plus the ID of the rule that fired.
- *Secrets.* Detection rules compiled into one regex set plus entropy checks. Findings are stored as byte ranges per blob in the fact segment. Every path that produces content (snippets, `open`, embeddings, prompts, logs) goes through `ContentView`, which applies the ranges. Raw secret values are never copied into any index.
- *Unicode.* Flag bidirectional controls (U+202A to U+202E, U+2066 to U+2069), zero-width characters (U+200B to U+200D, U+2060, mid-file U+FEFF), tag characters (U+E0000 to U+E007F), and identifiers that mix scripts. Positions are recorded so tools can render them visibly.
- *Hostile input.* Per-file size cap (1 MiB by default for source, outline only above it), line-length cap, path-depth cap, time and memory limits per file. Undecodable content is classified as binary.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 07.1 | Classifier engine, rules, explain command | 2 |
| 07.2 | Secret detection, byte ranges, `ContentView` redaction | 2 |
| 07.3 | Unicode flags, hostile-input limits, encoding detection | 1 |
| 07.4 | Labelled sample of 2,000 files and precision measurement | 1 |

**Tests and evidence.** A seeded secret corpus is ingested and every output (indexes, logs, traces, tool results) is searched for the secrets. The classifier is fuzzed.

**Exit criteria.** Generated and vendored detection at precision at least 0.98 and recall at least 0.95 on the labelled sample. Zero secret leakage. All Unicode fixtures flagged.

**Requirements covered.** ING-010 to ING-014, ING-080 to ING-082, ING-084, SEC-034.

<a id="bp-08"></a>

#### BP-08 · Parsing and fact extraction

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Index | 7–13 | 14 ew | IDX ×2, TL | [BP-06](#bp-06) | [BP-09](#bp-09), [BP-10](#bp-10), [BP-11](#bp-11), [BP-14](#bp-14), [BP-17](#bp-17), [BP-28](#bp-28) |

**What this phase is for.** Turn source files into structured facts: outlines, symbol definitions, occurrences, imports and scopes, for the ten Tier 1 languages and a set of Tier 2 languages.

**What it fixes.**
- Search that knows only text and cannot tell a definition from a mention.
- No outlines for agents to orient in a file.
- No foundation for the graph, chunking or symbol search.

**What it costs.**
- **Effort:** 14 engineer-weeks over weeks 7 to 13 (IDX ×2, TL).
- **Run cost:** None.
- **Ongoing cost:** Grammar and query-pack updates, about half an engineer-week per language per quarter.
- **Trade-offs:** Syntax only, with no type information, until precise indexing (BP-46).
- **Main risk:** Query-pack quality varies by language. **Fallback:** Golden tests catch regressions, and a pattern-based fallback extractor covers languages whose packs are weak.

**Deliverables.** `cerag-parse` (language registry, tree-sitter host, isolated worker pool), `cerag-facts` (fact segment schema and writer), query packs for Tier 1 and Tier 2 languages, embedded-language support, golden suites and fuzz targets.

**Design details.**
- *Language detection.* Extension, shebang, modelines and repository overrides.
- *Isolation.* Parsing runs in a pool of worker processes with memory limits, a parse timeout and a restricted system-call set, so a crash or hang in a grammar cannot take down the daemon.
- *Query packs.* `languages/<lang>/{tags.scm, locals.scm, imports.scm, chunks.scm}` with standard capture names: `@definition.function`, `@definition.class`, `@reference.call`, `@import`, `@scope`, `@doc`. The extractor version is a hash of the grammar version and the query files.
- *Fact segment schema.*

```text
FactSegment v1
  outline[]     { id, kind, name, qualified_name, signature, visibility, doc,
                  name_range, body_range, parent }
  occurrences[] { range, name, role (def|ref|read|write|call|import|impl), enclosing_def }
  imports[]     { raw_specifier, kind, alias, imported_names[], range }
  scopes[]      { range, bindings[] }
  comments[]    { range }          strings[] { range }
  parse_status  { error_count, error_ranges[] }
  line_table    [ byte offset of each line start ]
```

- *Order of work.* TypeScript and JavaScript, Python, Java and Go first, because they dominate typical repositories; then Kotlin, Rust, C, C++ and C#. Tier 2 languages get tags-level packs.
- *Embedded languages.* Markdown code fences, notebook cells, and HTML script and style blocks through tree-sitter injections.
- *Grammars* are linked statically and pinned by hash.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 08.1 | Language registry, tree-sitter host, isolated worker pool, limits | 2 |
| 08.2 | Fact segment schema and writer, line tables | 1.5 |
| 08.3 | Tier 1 wave 1: TypeScript and JavaScript, Python, Java, Go | 4 |
| 08.4 | Tier 1 wave 2: Kotlin, Rust, C, C++, C# | 4 |
| 08.5 | Tier 2 tags packs and pattern-based fallback extractor | 1.5 |
| 08.6 | Embedded languages and notebooks | 1 |

**Tests and evidence.** Golden suites per language. Fuzzing every grammar for 24 hours with no crash or hang. Throughput benchmark. Determinism across runs and thread counts.

**Exit criteria.** Tier 1 golden suites pass. Throughput at least 20 MB of source per second per core. Broken files still yield symbols for their well-formed regions.

**Requirements covered.** ING-009, ING-020 to ING-026, SEC-002, SEC-041, SEC-051.

<a id="bp-09"></a>

#### BP-09 · Lexical and symbol search

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Retrieval | 8–14 | 12 ew | RET, IDX | [BP-07](#bp-07), [BP-08](#bp-08) | [BP-11](#bp-11) |

**What this phase is for.** Build the lexical and symbol search that every later layer must beat: an indexed regular-expression search, a ranked search that understands code tokens, and a fast symbol lookup.

**What it fixes.**
- Scans that take many seconds in large monorepos.
- Unranked matches where a comment outranks a definition.
- Snippets that cut functions in half.
- Regular expressions that can hang the service.

**What it costs.**
- **Effort:** 12 engineer-weeks over weeks 8 to 14 (RET, IDX).
- **Run cost:** Disk for indexes, targeted at under three times source size together with facts.
- **Ongoing cost:** Ranking tuning against the evaluation set.
- **Trade-offs:** Two lexical indexes to build and keep fresh.
- **Main risk:** The regex-to-n-gram planner misses matches. **Fallback:** Use the well-understood trigram planning algorithm from Google Code Search, and test against a ripgrep oracle.

**Deliverables.** `cerag-lexical` with the positional trigram index, the query planner, the BM25F index with a code tokenizer, the symbol index, ranking and post-processing; live-scan fallback; an optional sparse n-gram variant; benchmarks.

**Design details.**
- *Trigram index.* Per shard: a document table (file ID to blob ID and path), and posting lists per trigram as delta-encoded document IDs. Two files: postings, and a sorted lookup table of n-gram hashes with offsets, memory-mapped and binary-searched.
- *Query planning.* Parse the regular expression into its syntax tree, compute the required trigram query (an AND/OR tree), intersect posting lists to get candidate files, then run the real expression on those files only, through `ContentView`. The `regex` crate guarantees linear-time matching. Literal queries take a fast path.
- *BM25F.* Tantivy fields with separate weights: defined names, referenced names, signatures, path, documentation comments, other comments, strings, body. The code tokenizer emits whole identifiers and sub-tokens split on case changes, underscores, digits and dots. Stemming applies to natural-language fields only.
- *Symbol index.* Finite-state transducers over names and qualified names for exact, prefix, fuzzy (Levenshtein automata) and camel-case abbreviation queries. Ranking: exact before prefix before fuzzy, definitions before declarations, public before private, non-test before test.
- *Ranking signals.* Text score, definition match, path match, exact identifier match, recency, class penalties for test, generated and vendored files. Inbound-reference counts are added after BP-14.
- *Post-processing.* Re-rank by identifier weight (inverse document frequency of matched identifiers). Merge overlapping ranges. Expand each hit to its smallest enclosing syntactic unit up to a size limit. Collapse identical blobs.
- *Sparse n-grams* (optional, flag `lexical.sparse_ngrams`): variable-length n-grams chosen with a character-pair frequency table. Compared with trigrams on build time, index size and query latency.
- *Live fallback.* When the overlay index is behind, overlay paths are scanned directly with the same result shape.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 09.1 | Trigram index build and file format | 2.5 |
| 09.2 | Regex-to-trigram planner and candidate verification | 2 |
| 09.3 | BM25F index with the code tokenizer | 2 |
| 09.4 | Symbol index and symbol ranking | 1.5 |
| 09.5 | Ranking signals and post-processing | 2 |
| 09.6 | Live-scan fallback and sparse n-gram experiment | 1 |
| 09.7 | Benchmarks and tuning on pilot repositories | 1 |

**Tests and evidence.** Ten thousand random regular expressions compared with a ripgrep oracle: zero missed matches. A suite of known catastrophic-backtracking patterns runs in bounded time. Latency benchmarks for the objectives in `requirement.md` NFR-001.

**Exit criteria.** No false negatives against the oracle. Literal search p95 at most 300 ms and symbol search p95 at most 100 ms on a class M repository. Profile B1 ready for the M1 gate.

**Requirements covered.** RET-010 to RET-015, RET-020 to RET-023, ING-050, ING-092, SEC-050.

<a id="bp-11"></a>

#### BP-11 · MCP server, CLI and core read tools

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Interface | 9–14 | 10 ew | TL, PLT | [BP-08](#bp-08), [BP-09](#bp-09) | [BP-12](#bp-12), [BP-15](#bp-15), [BP-30](#bp-30) |

**What this phase is for.** Build the surface every agent sees: the MCP server, the CLI, the result envelope, and the core read tools.

**What it fixes.**
- Agents limited to shell search.
- Tool outputs that vary from call to call, overflow the context, and mix repository text with instructions.
- No way for an agent to know how fresh or precise an answer is.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 9 to 14 (TL, PLT).
- **Run cost:** None.
- **Ongoing cost:** Protocol revisions, and tuning of tool descriptions as models change.
- **Trade-offs:** Strict output caps mean extra calls for tasks that need a lot of text.
- **Main risk:** No Rust SDK supports MCP revision 2026-07-28 when the phase starts. **Fallback:** Implement the JSON-RPC and transport layer in-house; the first-week spike decides.

**Deliverables.** `cerag-mcp`, `cerag-tools`, `cerag-api` (local), `cerag-cli`; the tools `index_status`, `tree`, `search` (lexical routes), `outline`, `open`, `symbol`, `history` (log and blame), and `repo_map` v0; the router v0; conformance and contract test suites; a labelled tool-selection query set.

**Design details.**
- *Protocol.* JSON-RPC 2.0 over stdio for local mode. For revision 2026-07-28: `server/discover`, protocol version and client capabilities read from `_meta` on each request, `resultType` on every result, deterministic tool order, time-to-live and cache scope on list results, trace context read from `_meta`. For revision 2025-11-25: the initialisation handshake. Validation failures return tool execution errors.
- *Result envelope.*

```json
{
  "scope": { "repo": "…", "commit": "…", "generation": "g-…", "overlay": null,
             "freshness": "fresh", "lag_seconds": 12,
             "layers": { "lexical": "ready", "graph": "absent", "vector": "absent", "precise": "absent" } },
  "route": { "class": "identifier", "paths": ["symbol", "literal"] },
  "results": [ { "citation": "path:41-78@4f2a9c1", "trust": "R1", "class": ["source"],
                 "data": { "kind": "snippet", "start_line": 41, "text": "…" }, "score": 0.83, "reason": "…" } ],
  "omitted": 7, "next_cursor": "c-…", "tokens": 412, "notes": [], "trace_id": "tr-…"
}
```

- *Data blocks.* Repository text appears only inside `data`, tagged with its trust class. CERAG's own remarks appear only in `notes`. Invisible characters are rendered as visible markers such as `⟦U+202E⟧`.
- *Caps and cursors.* A default of 4,000 tokens per call and a hard maximum of 20,000. Cursors are signed with an HMAC, bound to the generation, and expire.
- *Determinism.* Ties are broken by path and byte offset. A contract test calls each tool 1,000 times and compares bytes.
- *Router v0.* Deterministic rules classify queries as path, identifier, literal or regex, and send concept queries to BM25F until dense retrieval exists. The route is reported and can be overridden.
- *Pinned definitions.* Tool names, descriptions and schemas are generated into one manifest, hashed, and reported by `server/discover`. A change needs a version change.
- *Degradation.* Every tool has a tested fallback path, and the scope header always shows which tier answered.
- *CLI parity.* `cerag search …`, `cerag open …` and so on, with compact text by default, `--json`, and stable exit codes.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 11.1 | Protocol layer, SDK spike, version negotiation | 2 |
| 11.2 | Result envelope, data blocks, caps, signed cursors, token estimates | 2 |
| 11.3 | Core read tools | 3 |
| 11.4 | Router v0, degradation paths, freshness states | 1 |
| 11.5 | CLI parity and pinned tool definitions | 1 |
| 11.6 | Conformance and contract tests, description tuning | 1 |

**Tests and evidence.** MCP conformance tests for both revisions. Contract tests for every tool. An injection fixture set: comments, documentation and file names containing instructions are always returned inside labelled data blocks.

**Exit criteria.** The exit criteria in `requirement.md` Section 11.8 that apply to the core profile, with tool selection measured in BP-13.

**Requirements covered.** TOOL-001 to TOOL-014, TOOL-020, TOOL-023, TOOL-030 to TOOL-033, TOOL-040 to TOOL-047, TOOL-050 to TOOL-053, TOOL-060, TOOL-063, TOOL-066, INC-050, INC-051, INC-073, INC-095, SEC-006, SEC-013, SEC-014, SEC-043, SEC-054, NFR-001, NFR-031, NFR-082.

<a id="bp-10"></a>

#### BP-10 · Working-tree overlay and snapshot commits

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Index | 11–14 | 6 ew | IDX | [BP-06](#bp-06), [BP-08](#bp-08) | [BP-12](#bp-12), [BP-42](#bp-42) |

**What this phase is for.** Let an agent search the code it wrote a second ago, and make every uncommitted state citable and restorable.

**What it fixes.**
- An index blind to the dirty working tree where agents actually work.
- Agents chasing code that has moved because the index is stale.
- Citations into uncommitted code that cannot be reproduced.

**What it costs.**
- **Effort:** 6 engineer-weeks over weeks 11 to 14 (IDX).
- **Run cost:** None.
- **Ongoing cost:** Edge cases in file watching on each operating system.
- **Trade-offs:** Snapshot commits live under a private ref namespace in the user's repository. They must never be pushed.
- **Main risk:** Event storms when a checkout touches thousands of files. **Fallback:** Debounce and batch, and fall back to a full tree comparison above a threshold.

**Deliverables.** File watcher, overlay generations, the lexical mutation layer, HEAD tracking and overlay rebasing, snapshot commits, checkpoint restore.

**Design details.**
- *Watching.* Events are debounced (100 to 300 ms), grouped into change sets, hashed with Git's blob algorithm, classified and parsed. Above 2,000 changed paths, the daemon compares the working tree with the index instead of processing events one by one.
- *Overlay.* An overlay generation lists only added, changed and deleted paths over a base generation. The lexical mutation layer keeps in-memory postings for changed files and a tombstone bitmap that hides their base versions.
- *HEAD moves.* Watching `.git/HEAD` and the refs detects checkout, pull, rebase and commit. The overlay is rebased on the generation for the new HEAD, or on the nearest ancestor generation plus a computed diff, and `index_status` reports which.
- *Snapshot commits.* At checkpoints, the daemon writes tree and commit objects for the working tree (excluding ignored files) with HEAD as parent, under `refs/cerag/snapshots/<workspace>/<sequence>`. The daemon warns if a remote is configured for mirror pushes, which would publish such refs. Retention follows the overlay policy.
- *Restore.* Restoring a snapshot first snapshots the current state, then checks out the chosen tree.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 10.1 | Watcher, debouncing, change sets, storm handling | 1.5 |
| 10.2 | Overlay manifests and the lexical mutation layer | 2 |
| 10.3 | HEAD tracking and overlay rebasing | 1 |
| 10.4 | Snapshot commits and restore | 1.5 |

**Tests and evidence.** Save-to-searchable latency measured on class M repositories. A checkout of 50,000 files does not stall the daemon. Snapshot refs never appear in `git push --dry-run` output for standard remotes. Restore round-trips are byte-exact.

**Exit criteria.** A saved file is searchable within 2 seconds at p95. Snapshot and restore work on all three pilot repositories.

**Requirements covered.** ING-060 to ING-064, ING-091, INC-091, INC-093.

<a id="bp-12"></a>

#### BP-12 · Local daemon packaging

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Platform | 12–14 | 4 ew | PLT | [BP-10](#bp-10), [BP-11](#bp-11) | [BP-13](#bp-13) |

**What this phase is for.** Package the local engine as one binary that a developer can install in minutes and forget about.

**What it fixes.**
- Installation friction that stops adoption.
- An indexer that drains batteries or slows the machine.
- Several agents each running their own index.
- Unverified updates.

**What it costs.**
- **Effort:** 4 engineer-weeks over weeks 12 to 14 (PLT).
- **Run cost:** Code-signing certificates and notarisation for macOS.
- **Ongoing cost:** Release engineering, about a quarter of an engineer.
- **Trade-offs:** A background daemon is one more process for developers to trust.
- **Main risk:** File-watching and permission prompts on macOS. **Fallback:** Polling mode for affected paths.

**Deliverables.** The `cerag` binary with `daemon`, `mcp`, `search`, `doctor` and related subcommands; a per-user daemon with a Unix-socket IPC shim so that the MCP stdio server started by each agent connects to one shared index; resource governance; signed updates; install paths; documentation.

**Design details.**
- *Process model.* One daemon per user manages all repositories. The `cerag mcp` command started by an agent is a thin client that forwards requests over the socket.
- *Resource governance.* Background scheduling class on macOS and `nice`/`ionice` on Linux, back-off on battery power, a memory cap, and idle CPU under 1%.
- *Offline operation.* Everything works without network access, except features that call an external model.
- *Updates.* Signed with Sigstore or minisign and verified before install. An air-gapped bundle contains the binary and grammars.
- *`cerag doctor`* checks permissions, watcher limits, disk space, index health and protocol versions.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 12.1 | Daemon process model and IPC shim | 1.5 |
| 12.2 | Resource governance | 1 |
| 12.3 | Packaging, signing, update channel, air-gapped bundle | 1 |
| 12.4 | `cerag doctor` and installation documentation | 0.5 |

**Tests and evidence.** Install-to-first-result measured on clean macOS and Linux machines and on WSL 2. Idle CPU and memory measured over a day of normal work.

**Exit criteria.** A class M repository indexes within the targets in `requirement.md` Section 8.13. Idle CPU under 1%. Memory at most 1.5 GB for class M.

**Requirements covered.** NFR-002, NFR-004, NFR-035, NFR-060, NFR-071, NFR-073, SEC-044.

<a id="bp-13"></a>

#### BP-13 · M1 evaluation gate

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M1 | Evaluation | 13–14 | 4 ew | EVL, with all tracks | [BP-04](#bp-04), [BP-12](#bp-12) | — |

**What this phase is for.** Prove offline that the local engine retrieves better than shell search before building anything on top of it, and prepare the agent comparison so that BP-58 can run it without further work.

**What it fixes.** The risk of building a graph and a semantic layer on a baseline that does not help.

**What it costs.**
- **Effort:** 4 engineer-weeks over weeks 13 to 14 (EVL, with all tracks).
- **Run cost:** None under the cap. The agent runs move to BP-58. (Funded-team figure: $3,000 to $8,000 of model usage.)
- **Ongoing cost:** None beyond the regular evaluation cadence.
- **Trade-offs:** Two weeks of the team's attention on measurement.
- **Main risk:** A null result, or an offline pass that the live comparison later contradicts. **Fallback:** The go-or-stop rule for M1, applied again at BP-58.

**Deliverables.** The retrieval-only benchmark report: CERAG search against a ripgrep keyword baseline on gold-file recall, rank and tokens returned; a held-out router query set and its accuracy; a lint of tool definitions (names, descriptions, schema size against the token budget); automatic failure attribution; the gate tooling for B0 against B1, ready for BP-58; a go-or-stop record. Deferred to BP-58: the B0 versus B1 report with agents, tool-selection accuracy, and tuned tool descriptions.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 13.1 | Retrieval-only benchmark against the ripgrep keyword baseline on the mined task set | 1.5 |
| 13.2 | Held-out router set, tool-definition lint, and the tool-selection tooling for BP-58 | 1 |
| 13.3 | Failure attribution and report | 1 |
| 13.4 | Gate review | 0.5 |

**Tests and evidence.** Paired comparisons by task with confidence intervals. The benchmark is deterministic and runs in CI.

**Exit criteria.** On the retrieval-only benchmark, CERAG search beats the ripgrep keyword baseline on gold-file recall at 10 and returns fewer tokens at equal recall. Router accuracy at least 0.90 on the held-out set. Deferred to BP-58: B1 beats B0 on context precision and on tokens per task, with task success no worse; tool selection at least 0.90.

**Requirements covered.** RET-002, EVAL-005, TOOL-002.


### 6.3 Stage M2 · Graph and context

**Weeks 15 to 26 · 8 phases · 59 engineer-weeks.** Add the syntactic code graph and budgeted, cited context packs.

*Usable result:* References, call graph, tests, owners, history, impact, repo map, and context_pack. *Gate:* Offline: graph accuracy targets met for six Tier 1 languages; context recall at least 0.85 and precision at least 0.50 at 16k tokens against gold context. Live check at BP-58: answer quality on T2 and T3.

Stage M2 adds structure. It resolves references across files into a graph whose every edge says how certain it is, links tests, owners and history, derives projects from manifests, ranks the repository, and assembles budgeted context packs with citations that can be checked by a program.

**Go or stop.** If syntactic resolution misses the accuracy targets for a language, that language is marked for precise indexing in M8 and its graph results are labelled `candidate` until then. If context packs do not beat retrieval-only at equal budget on T2 and T3, revisit the expansion rules before the shadow stage.

<a id="bp-14"></a>

#### BP-14 · Link step and syntactic graph

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Index | 15–20 | 14 ew | IDX ×2, TL | [BP-08](#bp-08) | [BP-15](#bp-15), [BP-16](#bp-16), [BP-18](#bp-18), [BP-46](#bp-46) |

**What this phase is for.** Resolve references across files into a graph of definitions, references, calls, imports and type hierarchy, with a precision tier on every edge, and keep it incremental.

**What it fixes.**
- Name matching that cannot tell which of several definitions a call refers to.
- No basis for impact analysis.
- Certain and guessed relationships mixed together without labels.

**What it costs.**
- **Effort:** 14 engineer-weeks over weeks 15 to 20 (IDX ×2, TL).
- **Run cost:** Link-step compute on each commit, proportional to changed interfaces.
- **Ongoing cost:** Module-resolution rules for each language as build tools change.
- **Trade-offs:** Syntax-based resolution cannot follow dynamic dispatch reliably. Tiers make this explicit.
- **Main risk:** Module resolution in TypeScript and Python is complex. **Fallback:** Configurable roots per repository and measured accuracy (BP-21) that decides which languages need precise indexing.

**Deliverables.** `cerag-link` with the symbol table, resolvers per language family, call and type-hierarchy edges, intra-procedural def-use, link tables, traversal engine and incremental linking.

**Design details.**
- *Symbol identity.* SCIP-style symbol strings where a package identity is known, otherwise a repository-local identity from path and qualified name.
- *Resolvers.*

| Language | Resolution inputs |
|---|---|
| TypeScript, JavaScript | `tsconfig` paths and base URL, Node resolution, `package.json` exports, workspaces |
| Python | Package roots from `pyproject`, `setup.cfg` or `src` layout, relative imports, `__init__` |
| Java, Kotlin | Package directories and fully qualified names, Gradle and Maven source sets |
| Go | Module path from `go.mod` plus package directory |
| Rust | Crate roots from `Cargo.toml`, module tree |
| C, C++ | Include paths from `compile_commands.json` when present, otherwise a heuristic search |
| C# | Namespaces and project references |

- *Reference resolution order.* Local scope, then imported names, then same module or package, then global qualified names. More than one match gives tier `candidate`.
- *Calls.* A call on a receiver whose type is known from syntax (constructor, annotation, declared type) resolves directly. Otherwise the candidate set comes from the class hierarchy and is labelled `candidate`. Reflection, dynamic imports and string-keyed dispatch are stored as unresolved call sites with their keys.
- *Link tables.* Columnar, per generation: edges sorted by source with a reverse index by destination. Each edge carries type, tier, evidence (blob and byte range) and extractor version.
- *Incremental linking.* Each symbol has an interface hash (kind, qualified name, normalised signature, visibility) and a body hash. Dependents are re-linked only when an interface hash changes. The link step is written as memoised queries over inputs with dependency tracking and early cutoff.
- *Traversal.* Breadth-first with limits on depth, node count and time, and a truncation flag in every result.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 14.1 | Symbol table, link-table format, traversal engine | 3 |
| 14.2 | Resolver framework, TypeScript and JavaScript, Python | 3 |
| 14.3 | Java and Kotlin, Go, C# resolvers | 2.5 |
| 14.4 | Rust, C and C++ resolvers | 2.5 |
| 14.5 | Calls, type hierarchy, def-use, tier assignment | 2 |
| 14.6 | Incremental linking with early cutoff | 1 |

**Tests and evidence.** Resolver fixtures per language. A property test that incremental linking equals a full link after random edits. Accuracy measured in BP-21.

**Exit criteria.** Accuracy measured for all Tier 1 languages. Relinking after a body-only edit touches only the edited file.

**Requirements covered.** GRA-001 to GRA-005, GRA-010 to GRA-012, GRA-020, GRA-030 to GRA-032, GRA-034, GRA-036, INC-010 to INC-012, INC-092.

<a id="bp-17"></a>

#### BP-17 · Manifests, projects and build graph

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Index | 15–18 | 7 ew | IDX | [BP-08](#bp-08) | [BP-18](#bp-18), [BP-19](#bp-19), [BP-35](#bp-35) |

**What this phase is for.** Know the packages, projects and build targets in each repository, so that answers stay inside the right part of a monorepo and dependencies are known.

**What it fixes.**
- Name collisions across projects in a monorepo.
- No record of which dependencies a project uses or under which licences.
- No basis for scoping tests and builds.

**What it costs.**
- **Effort:** 7 engineer-weeks over weeks 15 to 18 (IDX).
- **Run cost:** None.
- **Ongoing cost:** Parsers for package managers as their formats change.
- **Trade-offs:** Some build systems (Gradle, Bazel) cannot be fully understood without running them. Static parsing comes first, and execution in the sandbox later.
- **Main risk:** Unusual monorepo layouts. **Fallback:** Project roots overridable in configuration.

**Deliverables.** Manifest and lockfile parsers; `Project` and `BuildTarget` entities; project assignment; the project dependency graph; visibility and layering rules; configuration keys; documentation links; licence detection.

**Design details.**
- *Parsers* for npm, pnpm and Yarn; pip, Poetry and uv; Maven and Gradle (static); Go modules; Cargo; CMake, Conan and vcpkg; NuGet.
- *Project assignment.* Each file belongs to the project with the longest matching root.
- *Build targets.* Where a build tool can report its graph (Cargo metadata, `go list`, Bazel query), the command runs in the sandbox once BP-36 exists. Until then, targets are derived statically.
- *Visibility rules* from Bazel visibility, TypeScript project references, Java modules and import-linting configuration.
- *Configuration keys* extracted for known schemas. *Documentation* chunked by heading, with links to code paths and symbols stored as `DOCUMENTS` edges. *Licences* from SPDX headers and licence files, per file and per package.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 17.1 | Manifest and lockfile parsers | 2.5 |
| 17.2 | Project model and boundaries | 1.5 |
| 17.3 | Build targets and visibility rules | 1.5 |
| 17.4 | Configuration keys, documentation links, licence detection | 1.5 |

**Tests and evidence.** Fixtures for every ecosystem. Project assignment checked by pilot-repository owners.

**Exit criteria.** Every file in the pilot repositories is assigned to the right project. Dependency lists match the lockfiles.

**Requirements covered.** ING-030 to ING-033, GRA-070 to GRA-073, CON-040.

<a id="bp-16"></a>

#### BP-16 · Tests, ownership and history graph

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Index | 17–22 | 8 ew | IDX, EVL | [BP-14](#bp-14) | [BP-19](#bp-19), [BP-38](#bp-38) |

**What this phase is for.** Link tests to code, files to owners, and code to its history, so that the system can say which tests to run, who should review, and what usually changes together.

**What it fixes.**
- Running the whole test suite, or guessing.
- No knowledge of ownership in answers and plans.
- History that loses a file when it is renamed.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 17 to 22 (IDX, EVL).
- **Run cost:** A one-off history backfill per repository, minutes to hours depending on size.
- **Ongoing cost:** Test-framework detectors as frameworks change.
- **Trade-offs:** Static test links miss tests that reach code indirectly. Coverage and runtime evidence fill the gap in BP-47.
- **Main risk:** Mining slow on very long histories. **Fallback:** Limit history depth by policy.

**Deliverables.** Test discovery and `TESTS` edges; ownership edges; rename-aware history; syntax-level diffs; symbol history; co-change coupling; the tools `tests`, `history` (log, blame, diff, co-change) and `impact` v0.

**Design details.**
- *Test discovery* for pytest and unittest, Jest, Vitest and Mocha, JUnit and TestNG, Go, Rust, xUnit, NUnit and MSTest, GoogleTest and Catch2. Static links come from imports and calls in the test, plus naming conventions with a lower tier.
- *Ownership* follows code-owner file semantics (the last matching rule wins) and is evaluated per file version.
- *Syntax-level diffs.* Each commit's changes are matched to outline entries by qualified name and signature, and classified as signature change, body change, move, rename or formatting only.
- *Co-change.* Support and confidence for file pairs, and symbol pairs from syntax diffs, over a sliding window, excluding commits above a size threshold and formatting-only changes.
- *`impact` v0* returns reverse references, affected tests and owners, grouped by tier, with the path that connects each result to the change.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 16.1 | Test discovery and `TESTS` edges | 2 |
| 16.2 | Ownership edges | 0.5 |
| 16.3 | Rename-aware history and syntax-level diffs | 2 |
| 16.4 | Symbol history and co-change mining | 1.5 |
| 16.5 | `tests`, `history` and `impact` tools | 2 |

**Tests and evidence.** Fixtures for each test framework. Rename chains followed correctly. `impact` evaluated on historical signature changes in BP-21.

**Exit criteria.** Test discovery precision at least 0.95 on pilot repositories. History follows renames in all fixtures.

**Requirements covered.** GRA-050, GRA-052, GRA-060 to GRA-064, GRA-095, ING-008, ING-042, ING-096.

<a id="bp-15"></a>

#### BP-15 · Graph navigation tools

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Interface | 19–21 | 5 ew | IDX, TL | [BP-11](#bp-11), [BP-14](#bp-14) | [BP-19](#bp-19), [BP-21](#bp-21) |

**What this phase is for.** Give agents the graph through a few precise tools.

**What it fixes.** Agents that search for usages with text and either miss some or count unrelated ones.

**What it costs.**
- **Effort:** 5 engineer-weeks over weeks 19 to 21 (IDX, TL).
- **Run cost:** None.
- **Ongoing cost:** Description tuning.
- **Trade-offs:** More tools in the full profile, which tool-selection tests must keep in check.
- **Main risk:** Large result sets for widely used symbols. **Fallback:** Grouping by file and project, and pagination.

**Deliverables.** Tools `references`, `graph` and `dependencies`; an enriched `symbol` with reference and caller counts; the `explain` operation for people and evaluation tooling.

**Design details.**
- `references(symbol, roles, min_tier, group_by)` returns occurrences grouped by file or project with role and tier.
- `graph(symbol, relation, depth, min_tier)` covers callers, callees, supertypes, subtypes, overrides, implementations, imports and imported-by.
- `explain` answers why an edge exists (evidence and rule), why a result ranked where it did, and why a file is absent (classification rule, ignore rule, size cap).
- Counts are computed so that, once permissions arrive (BP-24), they include only readable code.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 15.1 | `references` and `symbol` enrichment | 1.5 |
| 15.2 | `graph` and `dependencies` | 1.5 |
| 15.3 | `explain` | 1 |
| 15.4 | Contract tests and description tuning | 1 |

**Tests and evidence.** Contract tests. Tool-selection tests extended with graph queries.

**Exit criteria.** Tool-selection accuracy stays at or above 0.90 with the new tools.

**Requirements covered.** TOOL-020, TOOL-021, GRA-036, GRA-082, SEC-054.

<a id="bp-18"></a>

#### BP-18 · Repository map and graph ranking

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Retrieval | 20–21 | 4 ew | RET | [BP-14](#bp-14), [BP-17](#bp-17) | [BP-19](#bp-19) |

**What this phase is for.** Rank files and symbols by importance, and give agents a repository map fitted to a token budget.

**What it fixes.** Agents spending many turns working out what a repository is and where its centre is.

**What it costs.**
- **Effort:** 4 engineer-weeks over weeks 20 to 21 (RET).
- **Run cost:** A PageRank computation per generation, seconds for most repositories.
- **Ongoing cost:** None.
- **Trade-offs:** Importance favours heavily referenced utilities. Personalisation counters that.
- **Main risk:** Maps that are too generic to help. **Fallback:** The map is measured on T1 and T2 tasks and dropped from the stable prefix if it does not help.

**Deliverables.** Importance scores per generation; personalised ranking at query time; the `repo_map` tool.

**Design details.**
- File graph from resolved references, weighted by log-scaled reference counts. PageRank with damping 0.85, computed per generation and stored.
- Personalised PageRank seeded by focus files and query matches, run by power iteration on a bounded subgraph with a capped number of iterations.
- `repo_map` lists projects, languages and entry points, then the highest-ranked symbols as signatures. A binary search over the number of entries fits the output within 10% of the budget.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 18.1 | PageRank and importance storage | 1 |
| 18.2 | Personalised ranking at query time | 1.5 |
| 18.3 | `repo_map` with budget fitting | 1.5 |

**Tests and evidence.** Rankings reviewed by pilot-repository owners. Budget fitting tested with every supported tokenizer.

**Exit criteria.** `repo_map` p95 under 1 second at 8,000 tokens. Personalised ranking ablation recorded.

**Requirements covered.** ING-051, GRA-092.

<a id="bp-19"></a>

#### BP-19 · Context assembler

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Context | 21–26 | 12 ew | RET, TL | [BP-15](#bp-15), [BP-16](#bp-16), [BP-17](#bp-17), [BP-18](#bp-18) | [BP-20](#bp-20), [BP-31](#bp-31), [BP-44](#bp-44) |

**What this phase is for.** Assemble the smallest set of evidence a model needs for a task, from one snapshot, within a token budget, with a citation on every item.

**What it fixes.**
- Over-retrieval that buries the relevant code.
- Truncation that cuts functions in half.
- Duplicate and generated code wasting budget.
- Context drawn from two different commits.

**What it costs.**
- **Effort:** 12 engineer-weeks over weeks 21 to 26 (RET, TL).
- **Run cost:** None.
- **Ongoing cost:** Tuning of expansion rules and budget policy.
- **Trade-offs:** A complex component that simple systems skip.
- **Main risk:** Poorly tuned utility weights. **Fallback:** Rules and weights are data files evaluated like any other change, and utilisation data (BP-34) tunes them.

**Deliverables.** `cerag-context` with the seven-stage pipeline, the expansion rule engine and rule file, near-duplicate fingerprints, budget fitting, renderers, tokenizer abstraction, snapshot tokens, the pack manifest, and the `context_pack` tool.

**Design details.**
- *Expansion rules* are versioned YAML:

```yaml
version: 1
seed_kinds:
  function:
    - { edge: ENCLOSED_BY, render: signature, priority: 0.9 }
    - { edge: CALLS,       depth: 1, render: signature, max: 12, priority: 0.6 }
    - { edge: CALLED_BY,   depth: 1, render: snippet,   max: 3,  priority: 0.5 }
    - { edge: TESTED_BY,   render: snippet, max: 2, priority: 0.5 }
    - { edge: READS_CONFIG, render: snippet, max: 4, priority: 0.4 }
task_class_overrides:
  T3: { CALLED_BY: { depth: 3, max: 50 }, TESTED_BY: { max: 20 } }
  T6: { add: [ { edge: SIBLING_IMPL, render: snippet, max: 2 } ] }
hub_threshold_percentile: 99.5
```

- *Near-duplicates.* MinHash with 128 permutations over normalised token 5-shingles, with locality-sensitive hashing to cluster at index time. Clusters collapse to one representative, chosen as not generated, not vendored, not test, closest to the focus files, most referenced. The other locations are listed.
- *Budget fitting.* Each candidate has four representations: full body, body with nested blocks elided, signature with documentation, name and citation. Utility is relevance times rule priority times centrality. The algorithm repeatedly takes the step with the best utility per token (adding an item or upgrading its representation), then adds the dependencies each included item needs at signature level at least. Category reserves are respected and unused reserve is redistributed. Nothing is cut inside a syntactic unit.
- *Snapshot tokens* are signed and encode the generation IDs, the overlay ID and a digest of the blobs used, so a later call can say which earlier items have changed.
- *Rendering.* Markdown, tagged text and JSON from one template set. A stable prefix (repository map and conventions) comes first so that provider prompt caches can be reused. Within a file, items appear in line order.
- *Tokenizers.* A trait with implementations for common model families, an optional callback to a provider's counting endpoint, and a conservative estimator with a safety margin.
- *Effective context.* Responses report the session's cumulative retrieved tokens against the effective-context ceiling. When the focus files already hold what a task needs, the pack is near-empty and says so.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 19.1 | Pipeline skeleton, snapshot tokens, manifest | 2 |
| 19.2 | Expansion rule engine and first rule file | 2.5 |
| 19.3 | Near-duplicate fingerprints and deduplication | 2 |
| 19.4 | Budget fitting and dependency constraints | 2.5 |
| 19.5 | Renderers, tokenizers, cache-stable ordering | 1.5 |
| 19.6 | `context_pack` tool, effective-context accounting, tests | 1.5 |

**Tests and evidence.** Property tests: the budget is never exceeded with any tokenizer, dependency constraints always hold, and output is identical over 1,000 repeats. Golden packs for fixture tasks.

**Exit criteria.** p95 at most 2 seconds for 16,000-token packs. Context recall and precision measured on T2 and T3 in BP-21.

**Requirements covered.** CTX-001 to CTX-006, CTX-010 to CTX-015, CTX-020 to CTX-023, CTX-030 to CTX-036, CTX-040 to CTX-043, CTX-050, CTX-051, CTX-070, CTX-075, CTX-077, ING-052.

<a id="bp-21"></a>

#### BP-21 · Graph accuracy measurement and M2 evaluation

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Evaluation | 23–26 | 6 ew | EVL, IDX | [BP-04](#bp-04), [BP-15](#bp-15) | — |

**What this phase is for.** Measure the graph against compiler-grade truth for each language, measure impact analysis and context packs, and run the M2 gate.

**What it fixes.**
- Unknown graph quality.
- No evidence for deciding which languages need precise indexing in M8.

**What it costs.**
- **Effort:** 6 engineer-weeks over weeks 23 to 26 (EVL, IDX).
- **Run cost:** Compute for running language servers or SCIP indexers on sample repositories; model usage for T2 and T3 runs, illustratively $3,000 to $8,000. **Under the cap (Section 1.5):** none in this phase; work that needs a live model moves to BP-58.
- **Ongoing cost:** Accuracy regression runs nightly on a small sample.
- **Trade-offs:** Ground truth requires buildable sample repositories, which biases the sample toward well-maintained code.
- **Main risk:** Ground-truth tooling fails to build some samples. **Fallback:** Use public repositories with known-good builds for the measurement.

**Deliverables.** Ground-truth pipeline; accuracy report by language and tier; graph statistics with anomaly alarms; impact-analysis metrics; T2 and T3 results for profiles B2 and B2 plus context packs; the M2 gate record; a ranked list of languages for precise indexing.

**Design details.** Ground truth comes from running a language server or SCIP indexer on sampled repositories, and comparing definitions, references and call edges with the syntactic graph. Graph statistics per generation (node and edge counts by type and tier, unresolved-reference rate) raise an alarm when they jump between consecutive generations.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 21.1 | Ground-truth pipeline | 2 |
| 21.2 | Accuracy reports, graph statistics and alarms | 1.5 |
| 21.3 | T2 and T3 evaluation, impact metrics | 1.5 |
| 21.4 | M2 gate review | 1 |

**Tests and evidence.** Reproducible accuracy runs.

**Exit criteria.** `resolved`-tier definition resolution at precision 0.95 and recall 0.85 or better for at least six Tier 1 languages. Context recall at least 0.85 and precision at least 0.50 at 16,000 tokens on T2 and T3. A measured gain over lexical-only on impact analysis.

**Requirements covered.** GRA-026, GRA-080 to GRA-083, EVAL-024.

<a id="bp-20"></a>

#### BP-20 · Citation validator and grounding policy

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M2 | Context | 25–26 | 3 ew | TL | [BP-19](#bp-19) | [BP-33](#bp-33) |

**What this phase is for.** Check every citation in an answer mechanically, and decide when an answer may be called grounded.

**What it fixes.** Models inventing file paths and line ranges that look plausible.

**What it costs.**
- **Effort:** 3 engineer-weeks over weeks 25 to 26 (TL).
- **Run cost:** Judge-model calls for the support check, in evaluation only.
- **Ongoing cost:** Recalibrating the support judge when models change.
- **Trade-offs:** Answers that fail are returned with their failures listed, which some users will find blunt.
- **Main risk:** The support judge is unreliable. **Fallback:** It stays a metric and never becomes a gate until its accuracy is measured.

**Deliverables.** Citation parser for the structured, compact and URI forms; resolver; grounding policy; quote check; support-check judge with a calibration set.

**Design details.**
- A citation is valid when the repository, commit and path exist in the stated scope, the line range lies within the file, and the blob ID matches.
- An answer to a T2 to T5 task is grounded when every citation is valid and every paragraph or finding that makes a repository claim carries at least one.
- The quote check compares code quoted in an answer with the cited range after whitespace normalisation.
- Citations into overlays are labelled uncommitted.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 20.1 | Citation parser and resolver | 1 |
| 20.2 | Grounding policy and quote check | 1 |
| 20.3 | Support-check judge and calibration set | 1 |

**Tests and evidence.** Fuzzed citation strings. A labelled set of supported and unsupported claims for the judge.

**Exit criteria.** 100% of citations emitted by CERAG validate. The support judge's agreement with people is reported.

**Requirements covered.** CTX-060 to CTX-065.


### 6.4 Stage M3 · Server and production

**Weeks 17 to 37 · 6 phases · 51 engineer-weeks.** Run the same index as a shared, permission-aware, event-driven service.

*Usable result:* A team server with webhooks, pull-request overlays, permission mirroring, rollback, and dashboards. *Gate:* Offline: freshness objectives held through a 48-hour soak on the local stack with replayed events; permission parity suite shows zero leaks; rollback drill passed. Post-development: two weeks in hosted staging.

Stage M3 runs the same formats as a shared service. It adds a server catalogue and object storage, connectors and an event pipeline that keep indexes fresh, permission mirroring and tenancy, freshness monitoring and rollback, fleet scale, and production observability. It runs in parallel with M2 and M4 on a separate team.

**Go or stop.** The permission parity suite must show zero leaks before any pilot repository is served from the shared server. If revocation cannot meet its objective with a code host, repositories on that host stay in local or hybrid mode until it can.

<a id="bp-22"></a>

#### BP-22 · Server storage and generation catalogue

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M3 | Platform | 17–20 | 8 ew | PLT ×2 | [BP-05](#bp-05), [BP-06](#bp-06) | [BP-23](#bp-23), [BP-24](#bp-24), [BP-25](#bp-25), [BP-27](#bp-27), [BP-37](#bp-37) |

**What this phase is for.** Run the content-addressed store and the generation catalogue as shared, durable services.

**What it fixes.**
- Every developer's machine paying the full indexing cost.
- No shared index for fleet-wide questions.
- No central rollback.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 17 to 20 (PLT ×2).
- **Run cost:** A managed Postgres instance, object storage, and a small Kubernetes cluster for staging, illustratively $2,000 to $6,000 per month. **Under the cap (Section 1.5):** none; this runs in containers on the development machine, and hosted capacity is post-development.
- **Ongoing cost:** Database operations, backups and upgrades.
- **Trade-offs:** Two catalogue backends (SQLite locally, Postgres on servers) behind one interface.
- **Main risk:** Object-storage latency on cold reads. **Fallback:** A local NVMe cache on query nodes, and the cold tier in BP-26.

**Deliverables.** Postgres schema and migrations; object-storage backend for `SegmentStore`; NVMe segment cache; publish, rollback, retention and garbage-collection jobs; per-tenant encryption; backups; deployment charts.

**Design details.**

```sql
CREATE TABLE tenant      (id UUID PRIMARY KEY, name TEXT NOT NULL, kms_key_ref TEXT NOT NULL,
                          region TEXT NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE TABLE repository  (id UUID PRIMARY KEY, tenant_id UUID NOT NULL REFERENCES tenant,
                          host TEXT NOT NULL, owner TEXT NOT NULL, name TEXT NOT NULL,
                          default_branch TEXT NOT NULL, visibility TEXT NOT NULL,
                          config JSONB NOT NULL DEFAULT '{}', UNIQUE (tenant_id, host, owner, name));
CREATE TABLE generation  (id TEXT PRIMARY KEY, repo_id UUID NOT NULL REFERENCES repository,
                          commit_sha TEXT NOT NULL, parent_id TEXT REFERENCES generation,
                          kind TEXT NOT NULL CHECK (kind IN ('base','overlay')),
                          root_manifest TEXT NOT NULL, layers JSONB NOT NULL,
                          extractor_set TEXT NOT NULL, model_versions JSONB NOT NULL,
                          stats JSONB NOT NULL, checksum TEXT NOT NULL,
                          created_at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE INDEX ON generation (repo_id, commit_sha);
CREATE TABLE ref_pointer (repo_id UUID NOT NULL REFERENCES repository, ref_name TEXT NOT NULL,
                          generation_id TEXT NOT NULL REFERENCES generation,
                          updated_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (repo_id, ref_name));
CREATE TABLE overlay     (id TEXT PRIMARY KEY, base_generation TEXT NOT NULL REFERENCES generation,
                          owner_kind TEXT NOT NULL, owner_ref TEXT NOT NULL, expires_at TIMESTAMPTZ NOT NULL);
CREATE TABLE ref_observation (repo_id UUID NOT NULL, ref_name TEXT NOT NULL, commit_sha TEXT NOT NULL,
                          observed_at TIMESTAMPTZ NOT NULL, source TEXT NOT NULL);
CREATE TABLE gc_root     (generation_id TEXT PRIMARY KEY REFERENCES generation, reason TEXT NOT NULL,
                          until TIMESTAMPTZ);
```

- *Publish.* Insert the generation, then `UPDATE ref_pointer SET generation_id = $new WHERE repo_id = $r AND ref_name = $n AND generation_id = $expected` in one transaction. A zero-row update means a concurrent publish won, and the caller retries from the new head.
- *Segments* live in object storage under `tenants/<tenant>/segments/<hh>/<key>`, encrypted with a per-tenant data key wrapped by a KMS key. Query nodes cache segments on local NVMe with checksum verification.
- *Services.* A catalogue service, stateless query nodes, and index workers, deployed with Helm and provisioned with Terraform.
- *Backups.* Point-in-time recovery for Postgres with a recovery point of at most 5 minutes. Object storage is versioned. Any index can be rebuilt from Git.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 22.1 | Schema, migrations, catalogue service | 1.5 |
| 22.2 | Object-storage backend and NVMe cache | 2 |
| 22.3 | Publish, rollback, retention, garbage-collection jobs | 2 |
| 22.4 | Per-tenant encryption and backups | 1.5 |
| 22.5 | Deployment charts and infrastructure code | 1 |

**Tests and evidence.** Concurrent-publish tests. Restore from backup into a fresh environment. Requests in flight keep their pinned generations while a new one is published.

**Exit criteria.** Staging serves the pilot repositories from object storage. A rollback is a pointer move under one second. A restore drill succeeds.

**Requirements covered.** INC-030 to INC-032, INC-060 to INC-064, NFR-030, NFR-032, SEC-061.

<a id="bp-23"></a>

#### BP-23 · Code-host connectors and event pipeline

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M3 | Platform | 21–25 | 10 ew | PLT ×2 | [BP-22](#bp-22) | [BP-24](#bp-24), [BP-25](#bp-25), [BP-41](#bp-41), [BP-47](#bp-47) |

**What this phase is for.** Keep the shared index current from code-host events, and ingest pull requests, issues and reviews.

**What it fixes.**
- Lost webhooks that leave the index silently behind.
- Pull-request branches invisible to agents and reviewers.
- Issues and review discussions that cannot be searched.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 21 to 25 (PLT ×2).
- **Run cost:** A small NATS JetStream cluster, illustratively a few hundred dollars per month; code-host API rate limits.
- **Ongoing cost:** Connector changes when host APIs change.
- **Trade-offs:** A code-host application must be installed by each organisation.
- **Main risk:** Rate limits on large organisations. **Fallback:** Conditional requests, caching, back-off, and reconciliation spread over time.

**Deliverables.** `Connector` implementations for GitHub and GitLab; a webhook gateway; streams and consumers for the staged pipeline; priorities and coalescing; reconciliation polling; pull-request overlays; ingestion of pull requests, issues, comments and reviews; the `issues` tool.

**Design details.**
- *GitHub* through a read-only GitHub App (contents, metadata, pull requests, issues and checks: read), subscribed to push, pull request, issue, comment, review, installation, member, team and repository events. *GitLab* through group or project tokens and system hooks.
- *Gateway.* Verifies signatures, assigns a deduplication ID, and publishes to JetStream.
- *Pipeline stages* are consumers on separate streams: fetch, classify and parse, link, lexical, embed, precise, publish. Each stage is idempotent, keyed by repository and commit. Priority classes map to separate consumers with different concurrency.
- *Coalescing.* Pushes to the same ref within a short window keep only the newest head. Intermediate commits get metadata only.
- *Reconciliation.* A poller lists refs for each repository on a schedule and enqueues work for any difference from observed refs.
- *Pull-request overlays* are built over the merge-base generation and expire after the pull request closes.
- *Artefacts.* Each item stores its author association, from which its trust class is derived. Bodies are size-capped and truncation is marked.
- *Secret findings* are reported to repository owners through the configured channel.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 23.1 | Connector trait, GitHub App, GitLab connector | 3 |
| 23.2 | Webhook gateway and streams | 1.5 |
| 23.3 | Staged pipeline workers, priorities, coalescing | 2.5 |
| 23.4 | Reconciliation and pull-request overlays | 1.5 |
| 23.5 | Artefact ingestion and the `issues` tool | 1.5 |

**Tests and evidence.** Replay of recorded webhook streams with duplicates, reordering and gaps. A dropped-webhook test that reconciliation catches.

**Exit criteria.** Lexical and symbol layers fresh within 60 seconds at p95 for commits of up to 500 files on pilot repositories. Pull-request overlays available within 2 minutes of an update.

**Requirements covered.** ING-040, ING-041, ING-045, ING-046, INC-001 to INC-006, INC-020 to INC-024, INC-095, NFR-072, SEC-035.

<a id="bp-24"></a>

#### BP-24 · Identity, permissions and tenancy

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M3 | Security | 24–29 | 10 ew | SEC, PLT | [BP-22](#bp-22), [BP-23](#bp-23) | [BP-26](#bp-26), [BP-45](#bp-45) |

**What this phase is for.** Make the shared index exactly as visible as the code it came from, for every user, every tenant and every derived artefact.

**What it fixes.**
- A shared index that bypasses repository permissions (gap G1).
- Permission changes that take hours to apply.
- Tokens accepted from the wrong issuer or forwarded to other services.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 24 to 29 (SEC, PLT).
- **Run cost:** Code-host API calls for permission synchronisation.
- **Ongoing cost:** Keeping identity mapping and permission semantics current with each host.
- **Trade-offs:** Repositories with path-level permissions are indexed under their most restrictive rule, or excluded, until BP-55.
- **Main risk:** Revocation lag. **Fallback:** Live permission checks, failing closed, for repositories marked sensitive.

**Deliverables.** OAuth 2.1 resource server; identity mapping; permission mirroring; query-time enforcement; rules for derived data; tenant separation; data retention and deletion; audit log; break-glass access; a permission parity test suite.

**Design details.**
- *Authorisation.* Tokens are validated for audience and issuer. Clients are identified by Client ID Metadata Documents. Tokens are never forwarded to other services. Dynamic client registration is off by default.
- *Permission model.* Each repository has a mirrored set of principals (users and teams). For each user, a set of readable repository IDs is kept as a compressed bitmap with a short time-to-live, refreshed on member, team and repository events and by a reconciliation job.
- *Enforcement.* A query first selects only shards for readable repositories. Shards that hold several repositories also filter inside the retriever, before top-k selection. An edge is returned only if both ends are readable. Aggregate counts are computed over readable code only.
- *Tenancy.* Separate index namespaces and encryption keys per tenant. A tenant is selected by choosing its namespace, never by a filter expression.
- *Least privilege.* The read application has read scopes only. A separate write application, used only by the proposer (BP-45), may push only to `cerag/*` branches, enforced by repository rulesets.
- *Third-party MCP servers* that CERAG consumes have their tool definitions pinned by hash, with review on change.
- *Governance.* Classification of all stored data, retention schedules, deletion of all derived data for a repository or tenant with a deletion report, author pseudonymisation, encrypted local caches removed on revocation.
- *Audit.* An append-only, hash-chained log of queries (metadata only), tool calls, policy decisions and administrative actions, exportable to a security monitoring system. Operator access to content is break-glass and audited.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 24.1 | OAuth resource server and client identification | 2 |
| 24.2 | Permission mirroring and revocation | 2.5 |
| 24.3 | Query-time enforcement and derived-data rules | 2 |
| 24.4 | Tenancy separation, retention and deletion | 1.5 |
| 24.5 | Audit log and break-glass access | 1 |
| 24.6 | Permission parity test suite | 1 |

**Tests and evidence.** The parity suite compares, for sampled users, what the code host allows with what every CERAG tool returns, including counts and graph edges. Revocation timing is measured end to end.

**Exit criteria.** Zero leaks in the parity suite. Revocation effective within 5 minutes through events and within 60 minutes through reconciliation.

**Requirements covered.** SEC-011, SEC-020 to SEC-028, SEC-052, SEC-060, SEC-063, SEC-064, SEC-067, SEC-070 to SEC-073, SEC-082, SEC-084, TOOL-044, ING-047, INC-034, EVAL-055, RET-044.

<a id="bp-25"></a>

#### BP-25 · Freshness, rollback and index migrations

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M3 | Platform | 26–30 | 6 ew | PLT | [BP-22](#bp-22), [BP-23](#bp-23) | [BP-26](#bp-26), [BP-33](#bp-33) |

**What this phase is for.** Detect when the index is behind, recover from bad releases in minutes, and upgrade extractors and models without downtime.

**What it fixes.**
- Stale indexes giving confident answers about code that has changed.
- Slow, inexact recovery from a faulty extractor release.
- Risky in-place upgrades.

**What it costs.**
- **Effort:** 6 engineer-weeks over weeks 26 to 30 (PLT).
- **Run cost:** Storage for two index versions during migrations.
- **Ongoing cost:** Canary maintenance as repositories change.
- **Trade-offs:** Retained generations cost storage.
- **Main risk:** Rollback by extractor version selects the wrong generations. **Fallback:** Dry-run mode that lists affected generations before moving any pointer.

**Deliverables.** Watermarks per ref and layer; freshness classification; canary queries; a background audit sampler; poison-input quarantine; the rollback API; side-by-side builds with shadow reads; migration tooling; the admin interface.

**Design details.**
- *Watermarks.* For each ref and layer: the newest observed head, the newest published head, the lag in commits and seconds. Thresholds classify `fresh`, `lagging` and `stale`.
- *Canaries.* Stored queries per repository with expected citations, run after each publish.
- *Audit sampler.* Recomputes a sample of segments and compares hashes, which catches corruption and non-deterministic extractors.
- *Rollback.* By repository, by tenant, or by extractor or model version: select generations whose extractor set contains the faulty version, and move each affected ref to its newest generation without it.
- *Migrations.* A new extractor or model builds new generations beside the old ones. Shadow reads compare results on live queries. Switching is a pointer move.
- *Admin interface.* Reindex, rollback, pause, garbage collection and quotas, from the CLI and the API.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 25.1 | Watermarks, freshness states, canaries | 1.5 |
| 25.2 | Audit sampler and poison-input handling | 1 |
| 25.3 | Rollback API and fleet-wide rollback | 1.5 |
| 25.4 | Side-by-side builds, shadow reads, migrations | 1.5 |
| 25.5 | Admin interface | 0.5 |

**Tests and evidence.** A simulated faulty extractor release is rolled back across all staging repositories. Paused indexers raise freshness alarms.

**Exit criteria.** Rollback across all staging repositories within 15 minutes. Freshness alarms fire within their thresholds.

**Requirements covered.** INC-014, INC-050 to INC-054, INC-061, INC-070 to INC-073, NFR-034, NFR-062, NFR-064.

<a id="bp-26"></a>

#### BP-26 · Fleet scale, federation and cold tier

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M3 | Platform | 30–37 | 12 ew | PLT, IDX | [BP-24](#bp-24), [BP-25](#bp-25) | [BP-50](#bp-50), [BP-55](#bp-55) |

**What this phase is for.** Serve thousands of repositories and very large monorepos affordably, answer questions across repositories, and keep one tenant from slowing down another.

**What it fixes.**
- Memory cost of keeping every index hot.
- No way to ask who uses an API in other repositories.
- Noisy neighbours.

**What it costs.**
- **Effort:** 12 engineer-weeks over weeks 30 to 37 (PLT, IDX).
- **Run cost:** Query nodes with local NVMe and object storage, illustratively an extra $3,000 to $10,000 per month at pilot scale. **Under the cap (Section 1.5):** none; this runs in containers on the development machine, and hosted capacity is post-development.
- **Ongoing cost:** Capacity planning.
- **Trade-offs:** Slower first queries on cold repositories.
- **Main risk:** Fan-out latency across many shards. **Fallback:** Time-bounded fan-out with partial results flagged.

**Deliverables.** Sharding and query fan-out; the package catalogue and cross-repository resolution; the cold tier and hot sets; backpressure, quotas and bulk-change jobs; regional deployment; a capacity model and load tests.

**Design details.**
- *Sharding.* Repositories map to shard groups. Very large repositories split into shards by path range. A query fans out to the shards for readable repositories, merges a global top k, and returns partial results flagged with the shards that timed out.
- *Package catalogue.* Maps (ecosystem, name, version) to the repository and commit that produced it, from manifests, release tags and registry metadata. Cross-repository references resolve through package-scoped symbol identity. When the exact version is not indexed, the nearest version is used and the difference is flagged.
- *Cold tier.* One namespace per tenant and repository in object storage. The first query loads the needed segments to local NVMe. Hot sets are tracked per tenant and pre-warmed when a pull request opens or a run starts.
- *Backpressure.* Under load, shed backfill first, then delay precise indexing, then embeddings. Lexical freshness is protected last.
- *Quotas.* Token buckets per tenant and user for queries and indexing. Concurrency caps for runs.
- *Residency.* Regional deployments, with tenant data pinned to its region.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 26.1 | Sharding and query fan-out | 3 |
| 26.2 | Package catalogue and federation | 2.5 |
| 26.3 | Cold tier and hot sets | 2.5 |
| 26.4 | Backpressure, quotas, bulk-change jobs | 2 |
| 26.5 | Capacity model and load tests | 2 |

**Tests and evidence.** Load tests at twice the expected peak with a realistic query mix. A synthetic fleet of 1,000 repositories. A class L monorepo split across shards.

**Exit criteria.** At least 100 mixed queries per second per node within latency objectives. Cold first query within 2 seconds at p95 for class S. Fleet-wide reverse lookup works across permitted repositories only.

**Requirements covered.** INC-040 to INC-045, INC-080 to INC-084, INC-090, GRA-074, NFR-003, NFR-020 to NFR-023, NFR-033, NFR-093, SEC-062.

<a id="bp-27"></a>

#### BP-27 · Production observability and cost accounting

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M3 | Platform | 31–35 | 5 ew | PLT | [BP-05](#bp-05), [BP-22](#bp-22) | — |

**What this phase is for.** Give operators dashboards, alerts and cost attribution for everything the server does.

**What it fixes.**
- Slow or expensive behaviour that nobody can explain.
- Budgets that cannot be shown back to the teams that spend them.

**What it costs.**
- **Effort:** 5 engineer-weeks over weeks 31 to 35 (PLT).
- **Run cost:** An observability backend, illustratively $500 to $3,000 per month. **Under the cap (Section 1.5):** none; the run bundles of BP-57 and a local collector replace a hosted backend during development.
- **Ongoing cost:** Dashboard and alert upkeep.
- **Trade-offs:** Telemetry volume must be sampled at scale.
- **Main risk:** Alert fatigue. **Fallback:** Alerts on error-budget burn rate, not on single thresholds.

**Deliverables.** Metrics and service-level objectives with burn-rate alerts; per-query explanation records; a cost attribution pipeline with showback; dashboards for freshness, latency, quality proxies, cost-quality frontier, prompt-cache hit rate and token efficiency.

**Design details.**
- *Metrics.* Rate, errors and duration per tool; lag per layer; queue depth; segment and embedding cache hit rates; sandbox usage; error-budget burn.
- *Cost pipeline.* Cost events from BP-05 aggregated by tenant, repository, task class and task. Budgets and alerts per tenant. Cost per accepted change is added in BP-51.
- *Quality proxies.* Canary pass rate, citation-validity rate, empty-result rate, stale-answer rate.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 27.1 | Metrics, objectives, burn-rate alerts | 1.5 |
| 27.2 | Cost attribution pipeline and showback | 2 |
| 27.3 | Dashboards, including frontier, cache hit rate and token efficiency | 1.5 |

**Tests and evidence.** Synthetic incidents trigger the expected alerts. Cost totals reconcile with provider invoices within a tolerance.

**Exit criteria.** Every objective in `requirement.md` Section 19.1 has a dashboard and an alert. Cost reports exist per tenant and per task class.

**Requirements covered.** NFR-041, NFR-043, NFR-044, NFR-050, NFR-051, NFR-091, NFR-094, NFR-095, CON-022, CON-023.


### 6.5 Stage M4 · Semantic layer

**Weeks 25 to 40 · 5 phases · 42 engineer-weeks.** Add dense retrieval, fusion, and reranking, and keep only what passes the ablation gate.

*Usable result:* A written decision, with data, on profiles B3 to B5 and on each frontier trial. *Gate:* Offline: ablation decisions recorded for B3, B4, B5 on retrieval-only metrics; a self-hosted embedding model qualified. Live check at BP-58: an end-to-end check of the chosen profile.

Stage M4 adds semantic retrieval and keeps only what earns its place. It builds chunking, a model gateway, dense retrieval, fusion, reranking and the full query router, then runs the ablation gate. In parallel it trials the frontier ideas from `requirement.md` version 0.2 behind flags.

**Go or stop.** This stage cannot block the read-only pilot. If dense retrieval or reranking fails the ablation gate, the pilot runs on B2 plus context packs, and the semantic layer stays off.

<a id="bp-28"></a>

#### BP-28 · Chunking and situating headers

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M4 | Retrieval | 25–26 | 4 ew | RET, IDX | [BP-08](#bp-08) | [BP-30](#bp-30) |

**What this phase is for.** Cut code into chunks that follow its structure, with enough context in each to be understood alone.

**What it fixes.**
- Line-based chunks that split functions.
- Chunks that cannot be understood without their file and class.

**What it costs.**
- **Effort:** 4 engineer-weeks over weeks 25 to 26 (RET, IDX).
- **Run cost:** None.
- **Ongoing cost:** Chunk rules per language tier.
- **Trade-offs:** Headers add index size.
- **Main risk:** Chunk sizes that suit one model and not another. **Fallback:** Sizes are configuration and are tuned in BP-31.

**Deliverables.** `cerag-chunk` with the split-then-merge chunker, chunkers for Tier 3 files and documentation, deterministic situating headers, a `header` field in the BM25F index.

**Design details.**

```text
chunk(node, target=400, max=800, min=50):            # token counts
  pieces = []
  for child in node.children:
      if tokens(child) > max: pieces += chunk(child)   # split oversized nodes at child boundaries
      else: pieces.append(child)
  return merge_adjacent(pieces, target, max, min)       # greedy merge of small siblings,
                                                        # preferring statement boundaries
```

- Tier 3 files and documentation are chunked by headings and blank-line blocks, with a sliding window and overlap as a last resort.
- *Header* (indexed and embedded, never returned to agents as content): repository-relative path, language, enclosing namespace, enclosing type and function signatures, the file's imports truncated to a limit.
- Chunk IDs are a hash of blob ID, byte range and chunker version.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 28.1 | Split-then-merge chunker | 1.5 |
| 28.2 | Tier 3 and documentation chunkers | 1 |
| 28.3 | Situating headers and the BM25F header field | 1 |
| 28.4 | Chunk quality tests | 0.5 |

**Tests and evidence.** Golden chunk sets per language. No chunk cuts a statement where the grammar allows avoiding it.

**Exit criteria.** All Tier 1 languages chunk within the size window. Header field measured in a B1 ablation.

**Requirements covered.** RET-030 to RET-032.

<a id="bp-29"></a>

#### BP-29 · Model gateway and embedding pipeline

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M4 | Retrieval | 25–29 | 8 ew | ML, PLT | [BP-02](#bp-02), [BP-05](#bp-05) | [BP-30](#bp-30) |

**What this phase is for.** Build the one path through which CERAG talks to any model, with data-handling policy enforced in code.

**What it fixes.**
- Dependence on one provider.
- Code sent to external providers against a repository's policy.
- Paying to embed the same chunk twice.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 25 to 29 (ML, PLT).
- **Run cost:** Either provider fees (embedding a 100-million-line codebase is roughly a billion tokens, a modest one-off cost at current embedding prices) or a GPU node for self-hosted models, illustratively $1,500 to $4,000 per month per GPU. **Under the cap (Section 1.5):** none; an open-weight model runs on the development machine, and no provider is called before BP-58.
- **Ongoing cost:** Provider adapters as APIs change.
- **Trade-offs:** A gateway hop on every model call.
- **Main risk:** Licence terms on open-weight models. **Fallback:** The provider register (BP-02) records licences, and non-commercial weights are never defaults.

**Deliverables.** `cerag-models` with the `ModelProvider` trait, at least two hosted adapters and one self-hosted adapter, policy enforcement, redaction before sending, key custody, the embedding pipeline with cache, batching and metering, a self-hosted deployment, and an air-gapped bundle.

**Design details.**
- *Policy.* Each repository has an external-processing mode: `none`, `embeddings-only` or `inference-allowed`. The gateway refuses any request that would send content from a repository to a provider whose data-handling class is not allowed.
- *Redaction.* All content passes through `ContentView` before it leaves the process.
- *Keys.* Provider keys live in the control plane's secret store. Per-tenant keys are supported. No key is ever visible to a sandbox or a model.
- *Embedding cache.* Keyed by BLAKE3 of chunk text, header, model ID and model version. Only new chunk hashes are embedded on each commit.
- *Exclusions.* Generated, vendored, lockfile, binary and sensitive content is never embedded.
- *Weights.* Self-hosted models are pinned by hash and loaded only from formats that cannot execute code.
- *Approvals.* Each external provider is enabled only after legal or privacy approval is recorded.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 29.1 | Provider trait and adapters: two hosted, one self-hosted | 2.5 |
| 29.2 | Policy enforcement, redaction, key custody | 2 |
| 29.3 | Embedding pipeline, cache, batching, metering | 2.5 |
| 29.4 | Self-hosted deployment and air-gapped bundle | 1 |

**Tests and evidence.** A repository marked `none` never produces an outbound request in a full indexing run, verified at the egress proxy. Cache hit rate measured on a week of commits.

**Exit criteria.** All three providers pass the same contract tests. Policy violations are impossible in tests. Embedding cache hit rate above 90% on incremental commits.

**Requirements covered.** RET-034, RET-035, RET-038, RET-039, INC-015, SEC-033, SEC-042, SEC-065, SEC-066, CHG-075, NFR-052, NFR-070, NFR-073, REL-051.

<a id="bp-30"></a>

#### BP-30 · Dense retrieval, fusion, reranking and query router

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M4 | Retrieval | 28–33 | 10 ew | RET, ML | [BP-11](#bp-11), [BP-28](#bp-28), [BP-29](#bp-29) | [BP-31](#bp-31), [BP-32](#bp-32) |

**What this phase is for.** Add dense retrieval, combine it with lexical results, rerank when it pays, and route every query to the retrieval paths that suit it.

**What it fixes.**
- Conceptual questions that lexical search cannot answer.
- Identifier lookups slowed or diluted by unnecessary embedding.
- Filters applied after retrieval, which leak information.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 28 to 33 (RET, ML).
- **Run cost:** Vector storage and reranker inference.
- **Ongoing cost:** Router rules and fusion settings.
- **Trade-offs:** Hybrid queries are slower than lexical ones.
- **Main risk:** Filtered vector search slows down under realistic permission filters. **Fallback:** Per-repository namespaces so that most filtering happens by namespace selection.

**Deliverables.** `cerag-vector` with the trait, an embedded backend and a server backend; separate code and natural-language indexes; quantisation with rescoring; reciprocal rank fusion; a reranker stage; the full router with multi-path fallback and query expansion; router evaluation; ranking explanations.

**Design details.**
- *Backends.* A three-way bake-off for the embedded store (LanceDB, `usearch`, `sqlite-vec`) and a two-way one for the server (Qdrant, pgvector), judged on recall, filtered-search latency and operational fit. The results are recorded in ADRs.
- *Quantisation.* Reduced dimensions and scalar or binary quantisation, with the top 200 candidates rescored at full precision.
- *Fusion.* Reciprocal rank fusion with k = 60 as the baseline.
- *Reranking.* Top 100 fused candidates in, top 20 out. Skipped for identifier, path, literal and regex routes.
- *Router.* Deterministic rules for path, identifier, literal, regex, concept and change-or-architecture queries. Low-confidence queries run more than one path and fuse the results. Identifier-like words inside conceptual questions also go to symbol search. Query expansion uses the repository's own vocabulary.
- *Router evaluation.* A labelled query set gives a confusion matrix and the downstream cost of each kind of misroute.
- *Safety.* Raw vectors are never returned by any interface. Vectors carry the same permissions, encryption and retention as their source.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 30.1 | Vector trait and embedded backend bake-off | 2 |
| 30.2 | Server backend, quantisation and rescoring | 2 |
| 30.3 | Fusion and reranker stage | 2 |
| 30.4 | Full router, multi-path fallback, query expansion | 2.5 |
| 30.5 | Router evaluation and latency tuning | 1.5 |

**Tests and evidence.** Recall against exact search on held-out queries. Latency for hybrid queries with and without reranking. Router confusion matrix.

**Exit criteria.** Hybrid search without reranking at p95 within 500 ms and with reranking within 1.5 seconds. No identifier-class query reaches an embedding model.

**Requirements covered.** RET-033, RET-037, RET-041 to RET-044, TOOL-021, TOOL-050 to TOOL-053, TOOL-055, TOOL-056, SEC-068, SEC-083, NFR-001.

<a id="bp-31"></a>

#### BP-31 · Model selection and the ablation gate

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M4 | Evaluation | 32–35 | 6 ew | EVL, RET | [BP-04](#bp-04), [BP-19](#bp-19), [BP-30](#bp-30) | [BP-33](#bp-33), [BP-48](#bp-48) |

**What this phase is for.** Choose models on your own code and decide, with data, which retrieval layers ship.

**What it fixes.**
- Components adopted because they sound useful.
- Model choices based on public leaderboards that do not transfer.

**What it costs.**
- **Effort:** 6 engineer-weeks over weeks 32 to 35 (EVL, RET).
- **Run cost:** Embedding several candidate models over the pilot repositories, and evaluation runs, illustratively $5,000 to $15,000. **Under the cap (Section 1.5):** none; ablations use local open-weight models and retrieval-only metrics, and the bake-off of hosted models is post-development.
- **Ongoing cost:** Re-running the bake-off when strong new models appear, about twice a year.
- **Trade-offs:** Some layers may be switched off after being built.
- **Main risk:** Differences too small to detect. **Fallback:** Report the minimum detectable effect, and keep the simpler configuration when results are inconclusive.

**Deliverables.** Ablation tooling and decision records; a model bake-off report covering at least three hosted models and one open-weight model; ablations for B3, B4 and B5 against B2; a cost-quality frontier; gate decisions.

**Design details.**
- *Decision record* for each layer: task classes improved with confidence intervals, task classes regressed, latency and cost deltas, decision, reviewer.
- *Bake-off metrics* per model: quality on the private set, latency, cost per million tokens, index size at each dimension and quantisation level, maximum input length, licence.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 31.1 | Ablation tooling and decision records | 1.5 |
| 31.2 | Model bake-off | 2 |
| 31.3 | Ablations for B3, B4, B5 and the frontier report | 2 |
| 31.4 | Gate review | 0.5 |

**Tests and evidence.** Paired comparisons with three seeds.

**Exit criteria.** Written decisions for B3, B4 and B5. At least one self-hosted embedding model qualified for air-gapped use.

**Requirements covered.** RET-003, RET-036, RET-040, RET-052, RET-067.

<a id="bp-32"></a>

#### BP-32 · Frontier retrieval trials

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M4 | Retrieval | 33–40 | 14 ew | RET, ML, TL | [BP-30](#bp-30), [BP-36](#bp-36) | — |

**What this phase is for.** Trial the high-upside ideas from the research frontier behind flags, and keep the ones that win on your code.

**What it fixes.**
- Long, sequential exploration that a fast subagent might do in a few seconds.
- Tool definitions and intermediate results filling the context.
- Long tool outputs that bury the relevant lines.

**What it costs.**
- **Effort:** 14 engineer-weeks over weeks 33 to 40 (RET, ML, TL).
- **Run cost:** Model usage for the subagent and pruner trials, and a GPU for the pruner, illustratively $5,000 to $12,000 in total. **Under the cap (Section 1.5):** none in this phase; work that needs a live model moves to BP-58.
- **Ongoing cost:** Only for trials that pass; each one that ships becomes a maintained feature.
- **Trade-offs:** Some trials will produce nothing shippable.
- **Main risk:** Vendor results do not reproduce. **Fallback:** Record the negative result and move on.

**Deliverables.** The `locate` retrieval subagent; an issue-localisation route; late-interaction and contextualised-embedding trials; the code-mode client libraries with their sandbox and a packaged skill; progressive tool disclosure; goal-aware pruning; the context-rot test and calibrated effective-context ceilings.

**Design details.**
- *`locate`.* A fast model with its own context and the read tools. Up to 8 tool calls in parallel per turn and at most 4 turns. It returns JSON citations with a one-line reason each. Compared with B5 on precision, recall, latency and cost.
- *Issue-localisation route.* Queries of hundreds to thousands of tokens of prose, logs and stack traces go to a retrieve-and-rerank pipeline tuned for that shape, with results reported per language.
- *Code mode.* TypeScript and Python libraries generated from the tool schemas, so an agent can call retrieval in a script, filter and join results, and return only what it needs. Scripts run in the local sandbox from BP-36 with no network, a read-only tool interface over a local socket, and CPU, memory and time limits. Results keep their citations and trust labels.
- *Progressive disclosure.* The core profile is always loaded. Other tools are found through a search operation with three detail levels.
- *Goal-aware pruning.* Read tools accept an optional `goal`. A small model removes lines unrelated to the goal, marks each pruned region with its line count, and keeps line numbers and citations intact.
- *Context-rot test.* With the task fixed, context grows with realistic distractors from the same repository. Success is plotted against context size per model, which calibrates the effective-context ceilings set in BP-02.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 32.1 | `locate` retrieval subagent | 3 |
| 32.2 | Issue-localisation route | 2 |
| 32.3 | Late-interaction and contextualised-embedding trials | 2 |
| 32.4 | Code-mode libraries, sandbox integration, packaged skill | 3 |
| 32.5 | Progressive tool disclosure | 1 |
| 32.6 | Goal-aware pruning | 2 |
| 32.7 | Context-rot test and ceiling calibration | 1 |

**Tests and evidence.** Each trial runs through the ablation gate with a decision record.

**Exit criteria.** A decision record for every trial. `locate` within 5 seconds at p95 for classes S and M if it ships. The code-mode sandbox passes its escape tests.

**Requirements covered.** RET-061 to RET-064, TOOL-061, TOOL-062, TOOL-064, TOOL-065, TOOL-067, CTX-072, SEC-086, EVAL-078, NFR-092.


### 6.6 Stage M5 · Read-only release

**Weeks 35 to 42 · 2 phases · 15 engineer-weeks.** Put the read path in front of real developers and measure it.

*Usable result:* Shadow results and a four-week read-only pilot with at least 20 developers. *Gate:* Offline: shadow replay on historical pull requests meets the recall target with 100% citation validity. Post-development: release-stage gates 1 to 2 and 2 to 3 in requirement.md Section 17.3, with real developers.

Stage M5 puts the read path in front of real developers. Shadow mode measures CERAG against what developers actually did. The read-only pilot measures it with them. The context ablations decide whether memory notes and repository context files earn their place.

**Go or stop.** If shadow recall of developer-touched files misses its target, fix retrieval before the pilot. If the pilot shows a stale-answer rate above 1%, fix freshness before M6 work reaches the pilot repositories.

<a id="bp-33"></a>

#### BP-33 · Shadow mode

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M5 | Release | 35–37 | 5 ew | EVL, PLT | [BP-20](#bp-20), [BP-25](#bp-25), [BP-31](#bp-31) | [BP-34](#bp-34) |

**What this phase is for.** Measure CERAG against real work without anyone depending on it.

**What it fixes.** Evaluating only on curated tasks that may not match how developers really search.

**What it costs.**
- **Effort:** 5 engineer-weeks over weeks 35 to 37 (EVL, PLT).
- **Run cost:** Staging capacity at shadow load.
- **Ongoing cost:** None after the stage.
- **Trade-offs:** Capturing developer sessions needs consent and careful data handling.
- **Main risk:** Too few opted-in sessions. **Fallback:** Extend the capture window and recruit from the pilot teams.

**Deliverables.** An opt-in capture shim that records agent tool calls and the files a session went on to open or edit; a replay and comparison pipeline; a shadow-load test; the gate report.

**Design details.** For each captured query, CERAG's top results are compared with the files the developer or agent then opened or edited. The metric is recall of those files in CERAG's top k, compared with the recall of the tool that was actually used. Captured data follows the trace policy decided in D13.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 33.1 | Capture shim and consent flow | 1.5 |
| 33.2 | Replay and comparison metrics | 2 |
| 33.3 | Shadow load and gate report | 1.5 |

**Tests and evidence.** Replay is deterministic for a fixed generation.

**Exit criteria.** Release-stage gate 1 to 2 in `requirement.md` Section 17.3: recall target met, 100% citation validity, latency objectives at shadow load, zero permission leaks.

**Requirements covered.** REL-001, REL-002.

<a id="bp-34"></a>

#### BP-34 · Read-only pilot and context ablations

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M5 | Release | 37–42 | 10 ew | PM, EVL, RET | [BP-33](#bp-33) | [BP-48](#bp-48), [BP-49](#bp-49), [BP-53](#bp-53) |

**What this phase is for.** Run the read-only pilot with at least 20 developers for at least four weeks, and settle the questions about memory notes and context files on real repositories.

**What it fixes.**
- Unknown real-world value of the read path.
- Unmeasured effect of repository context files, which a study found raised cost without improving success.
- No production data on which context-pack items are actually used.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 37 to 42 (PM, EVL, RET).
- **Run cost:** Pilot infrastructure, and model usage for controlled comparisons, illustratively $5,000 to $15,000. **Under the cap (Section 1.5):** none; the controlled comparison is BP-58's main run, and the pilot is post-development.
- **Ongoing cost:** Pilot support, which becomes the start of production support.
- **Trade-offs:** Pilot developers spend time on feedback.
- **Main risk:** Low engagement. **Fallback:** Embed one engineer with each pilot team for the first week.

**Deliverables.** Pilot rollout and onboarding; dashboards; a transparency notice about logging; a controlled comparison of the same agents with and without CERAG tools; compaction state packs; evidence-linked memory notes with poisoning controls; the context-file policy, inventory and per-repository ablations; pack-utilisation analysis; repository question-answering under three conditions; weekly failure reviews; the gate report.

**Design details.**
- *Controlled comparison.* Where possible, pilot developers alternate days or tasks with and without CERAG tools, so that each person is their own control.
- *Compaction.* A `state_pack` operation returns what the session has established, each item with citations, plus decisions, open questions and files touched. Items whose blobs changed since retrieval are flagged.
- *Memory notes.* Durable notes per repository, each citing the code or run that supports it, with an author, a trust class and a review record. Only the control plane (from verified outcomes) or authorised people can write notes. Untrusted text is never copied into a note. Notes expire when their cited content changes.
- *Context files.* Repository agent instruction files are inventoried with their path, branch protection status, last author and size. They load only from protected branches on allow-listed paths after Unicode and size checks, and only when a per-repository ablation shows no cost-adjusted harm.
- *Utilisation.* Which pack items the agent cited, opened in full or edited, by expansion rule and category, feeds rule tuning.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 34.1 | Pilot rollout, onboarding, dashboards, transparency notice | 2.5 |
| 34.2 | Controlled comparison and analysis | 2 |
| 34.3 | Compaction and memory notes with controls | 2.5 |
| 34.4 | Context-file policy, inventory and ablations | 1.5 |
| 34.5 | Weekly failure reviews and gate report | 1.5 |

**Tests and evidence.** Pre-registered analysis plan. Poisoning tests for memory notes.

**Exit criteria.** Release-stage gate 2 to 3 in `requirement.md` Section 17.3: context precision and recall targets met in the pilot, stale-answer rate at most 1%, freshness objectives held for four weeks, no security incident.

**Requirements covered.** REL-003, REL-034, REL-043, REL-044, REL-046, CTX-052, CTX-071, CTX-073, CTX-074, ING-097, SEC-012, SEC-088, EVAL-062, EVAL-073, EVAL-082.


### 6.7 Stage M6 · Sandbox and verification

**Weeks 23 to 44 · 7 phases · 62 engineer-weeks.** Build the sandbox and the independent verifier before any agent writes code.

*Usable result:* A verifier that runs on any pull request, including human ones, and a sandbox that holds no credentials. *Gate:* Offline: at least 90% of seeded defects caught, tamper detection at least 0.95, false blocks at most 2% on merged human pull requests, zero sandbox escapes. Live check at BP-58: precision of the model-based judges.

Stage M6 builds everything a change agent will need before any agent is allowed to write: build environments, a sandbox for laptops and one for servers, and an independent verifier with core, security and advanced gates. The verifier then runs as a non-blocking check on human pull requests to prove it is accurate. The local sandbox is built first, because the code-mode library (BP-32) and the build-environment work (BP-35) need it.

**Go or stop.** No change agent work (M7) merges into the main branch until the sandbox escape suite passes. If the verifier's false-block rate on human pull requests stays above 2%, the write pilot is delayed until it is fixed.

<a id="bp-36"></a>

#### BP-36 · Local sandbox and egress proxy

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M6 | Execution | 23–28 | 7 ew | SEC ×2 | [BP-03](#bp-03), [BP-06](#bp-06) | [BP-32](#bp-32), [BP-35](#bp-35), [BP-37](#bp-37) |

**What this phase is for.** Build the sandbox that runs repository-controlled code on a developer's machine with no credentials, no access outside its workspace, and network only through an allowlist.

**What it fixes.**
- Running a repository's tests or build scripts with the developer's credentials and full network.
- No safe place for code-mode scripts, language servers or build-target queries.

**What it costs.**
- **Effort:** 7 engineer-weeks over weeks 23 to 28 (SEC ×2).
- **Run cost:** None.
- **Ongoing cost:** Following operating-system sandbox changes on macOS and Linux.
- **Trade-offs:** Some builds assume network access during tests and must be adapted. macOS offers weaker resource limits than Linux.
- **Main risk:** An escape through a mechanism the profile does not cover. **Fallback:** Server-side execution (BP-37) for anything high-risk, and the escape suite run nightly.

**Deliverables.** The `SandboxDriver` trait; a Linux driver (bubblewrap, seccomp, network namespace, cgroups); a macOS driver (generated Seatbelt profiles); an egress proxy outside the sandbox; an empty-environment baseline; credential-path denial; Git hardening inside the workspace; package-manager hardening; two-phase dependency installation; output capture with caps, redaction and labels; canary credentials; an escape test suite.

**Design details.**
- *Build or reuse.* Anthropic has published an open-source sandbox runtime built on the same mechanisms. The first task compares adopting it with writing the drivers, and records the decision.
- *Filesystem.* Writes only to the workspace and a private temporary directory. Reads denied for SSH keys, cloud credential files, package-manager token files, browser profiles, keychains and other repositories.
- *Network.* All traffic goes through an HTTP CONNECT and SOCKS5 proxy outside the sandbox with a domain allowlist. DNS is resolved only by the proxy. IP literals, private ranges, link-local addresses and cloud metadata endpoints are blocked. Every request is logged.
- *Environment.* The sandbox starts from an empty environment, with no SSH agent, no credential helpers and no inherited variables.
- *Package managers.* Generated configuration sets a minimum release age and disables install scripts for each ecosystem, using each manager's native settings. Installation runs in two phases: fetch with the registry allowlist open and scripts off, then build and test with the network closed.
- *Canaries.* Fake credentials in honey paths raise an alert if any process reads them.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 36.1 | Driver trait and Linux driver | 2 |
| 36.2 | macOS driver | 1.5 |
| 36.3 | Egress proxy and DNS control | 1.5 |
| 36.4 | Environment baseline, credential-path denial, Git hardening, canaries | 1 |
| 36.5 | Package-manager hardening and two-phase installation | 1 |

**Tests and evidence.** An escape suite: reading credential paths, environment variables and the metadata endpoint; symlink and hard-link tricks; DNS exfiltration; writing outside the workspace; forking past limits.

**Exit criteria.** Zero escapes, zero credential reads and zero egress outside the allowlist in the suite on macOS and Linux.

**Requirements covered.** CHG-030, CHG-031, CHG-033 to CHG-037, CHG-039, SEC-036, SEC-053, SEC-085.

<a id="bp-35"></a>

#### BP-35 · Build environments and recipe synthesis

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M6 | Execution | 29–34 | 10 ew | AGT, SEC | [BP-17](#bp-17), [BP-36](#bp-36) | [BP-38](#bp-38), [BP-46](#bp-46) |

**What this phase is for.** Learn how to build and test each repository, prove it by doing so in the sandbox, and let an agent work out a recipe when nobody wrote one down.

**What it fixes.**
- Precise indexing, test execution and verification that all depend on a working build, which for polyglot repositories is the hardest step.
- Recipes written by hand that rot.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 29 to 34 (AGT, SEC).
- **Run cost:** Sandbox time per repository for validation, and model usage for recipe synthesis.
- **Ongoing cost:** Revalidation when toolchains or lockfiles change.
- **Trade-offs:** Some repositories will stay "build unavailable", and tools must say so.
- **Main risk:** Low synthesis success on multilingual repositories (published results range from about 38% to 86% depending on how strictly success is defined). **Fallback:** Pilot owners write recipes for their repositories, and synthesis is measured but not relied on.

**Deliverables.** Recipe detection; validation runs; environment snapshots; agentic recipe synthesis with rollback; a synthetic task generator; an environment-setup evaluation.

**Design details.**
- *Detection order.* The repository's `.cerag.yaml`, then CI workflow definitions (run steps, without secrets or service containers), then development-container definitions, then tool-version files, then ecosystem conventions.
- *Validation.* The recipe runs in the sandbox on the default branch. The result (success, duration, cache keys) is stored per commit range.
- *Snapshots.* A container image keyed by a hash of the toolchain and lockfiles, with warm dependency caches, reused by precise indexers, agent runs and verification.
- *Synthesis.* An agent inside the sandbox tries commands one at a time. The environment is snapshotted before each command and rolled back after a failure, so that failed attempts do not pollute the result. Success means the tests run and a sample of their outcomes matches the repository's CI history.
- *Synthetic tasks.* With a working environment, faults are injected four ways (model-written changes, procedural edits, combinations, reverted pull requests) and kept only if an existing test fails. These tasks are for regression tracking and ranker training, never for gating.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 35.1 | Recipe detection from configuration, CI and development containers | 2.5 |
| 35.2 | Validation runs and environment snapshots | 2.5 |
| 35.3 | Agentic recipe synthesis with rollback | 3 |
| 35.4 | Synthetic task generator and environment-setup evaluation | 2 |

**Tests and evidence.** Setup success measured on a held-out set of repositories across Tier 1 languages, scored by whether tests run and behave correctly.

**Exit criteria.** Validated recipes for all three pilot repositories. Environment-setup success reported per language.

**Requirements covered.** ING-070 to ING-073, ING-090, CHG-040, CHG-041, EVAL-072, EVAL-080.

<a id="bp-37"></a>

#### BP-37 · Server sandbox and credential isolation

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M6 | Execution | 29–35 | 9 ew | SEC ×2, PLT | [BP-22](#bp-22), [BP-36](#bp-36) | [BP-38](#bp-38), [BP-42](#bp-42), [BP-46](#bp-46) |

**What this phase is for.** Run untrusted repository code on servers inside per-run microVMs, with credentials held only outside them.

**What it fixes.**
- Tenants sharing a kernel when containers run untrusted code.
- Registry credentials and code-host tokens reachable from the code being tested.

**What it costs.**
- **Effort:** 9 engineer-weeks over weeks 29 to 35 (SEC ×2, PLT).
- **Run cost:** Hosts that support hardware virtualisation (bare metal or nested virtualisation), illustratively $3,000 to $12,000 per month for a pilot fleet. **Under the cap (Section 1.5):** none; this runs in containers on the development machine, and hosted capacity is post-development.
- **Ongoing cost:** Image pipeline, kernel and Firecracker updates, host patching.
- **Trade-offs:** Cold starts are slower than containers. Warm pools cost idle capacity.
- **Main risk:** No hardware virtualisation in the hosting environment. **Fallback:** gVisor, recorded in decision D8.

**Deliverables.** Firecracker hosts with the jailer; a guest agent over vsock; an image pipeline from environment snapshots; snapshot and restore for warm pools; networking through the egress proxy; a pull-through registry mirror; the credential broker; hardening, image scanning and the escape suite.

**Design details.**
- *Lifecycle.* Each run gets a new microVM restored from a warm snapshot of its environment image, and the VM is destroyed afterwards. The guest agent exposes exec, copy-in, copy-out and snapshot over vsock.
- *Images.* Environment snapshots from BP-35 are converted to root filesystems, built from pinned bases and scanned.
- *Networking.* A tap device per VM routes only to the egress proxy. There is no route to the metadata endpoint or the host.
- *Registries.* The sandbox reaches only an internal pull-through mirror. The mirror holds upstream registry credentials, so they never enter the VM and no TLS interception is needed.
- *Credential broker.* In the control plane. Mints short-lived, repository-scoped tokens per operation for components that need them (the proposer, connectors). Never reachable from a sandbox.
- *Warm pools.* Pre-restored VMs per popular environment image keep workspace start time at or below 10 seconds at p95.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 37.1 | Firecracker hosts and guest agent | 2.5 |
| 37.2 | Image pipeline and warm-pool snapshots | 2 |
| 37.3 | Networking, registry mirror, credential broker | 2.5 |
| 37.4 | Hardening, image scanning, escape suite | 2 |

**Tests and evidence.** The escape suite from BP-36 extended to server-specific paths (metadata service, host network, other VMs, vsock abuse).

**Exit criteria.** Zero escapes and zero credential reads in the suite. Warm start at or below 10 seconds at p95.

**Requirements covered.** CHG-032, CHG-038, CHG-098, SEC-030 to SEC-032, SEC-045, EVAL-047.

<a id="bp-38"></a>

#### BP-38 · Verification core gates

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M6 | Verification | 33–39 | 12 ew | AGT ×2, EVL | [BP-16](#bp-16), [BP-35](#bp-35), [BP-37](#bp-37) | [BP-39](#bp-39), [BP-40](#bp-40), [BP-43](#bp-43), [BP-47](#bp-47) |

**What this phase is for.** Build the independent verifier's core: a pipeline that checks any diff from a fresh checkout, using configuration the diff cannot change, and catches tests that were weakened to pass.

**What it fixes.**
- Agents grading their own work in an environment they control.
- Patches that edit the CI configuration meant to judge them.
- Tests deleted, skipped or weakened to get a green run.

**What it costs.**
- **Effort:** 12 engineer-weeks over weeks 33 to 39 (AGT ×2, EVL).
- **Run cost:** A second build and test run for every change, in the server sandbox.
- **Ongoing cost:** Detectors for each test framework.
- **Trade-offs:** Verification adds minutes before a pull request opens.
- **Main risk:** Flaky tests that make verdicts noisy. **Fallback:** Retry with flakiness judged against the base commit, and report flaky results separately.

**Deliverables.** `cerag-verify` with the `Gate` trait and runner; gates G0 to G6; test selection; fail-to-pass and base-test replay; flaky-test handling; tamper detectors; API surface diff; near-duplicate reporting; error distillation; structured outputs; a seeded-defect corpus.

**Design details.**
- *Independence.* A fresh sandbox, a fresh checkout of the base commit, the patch applied, nothing reused from the author's workspace. Gate definitions, test commands and lint configuration come from the protected base branch.
- *Gates.* G0 patch integrity (applies cleanly, no traversal, no symlinks leaving the tree, no unexpected binaries or modes). G1 syntax and format. G2 build and type check of changed projects and their reverse dependencies, capped. G3 lint findings new relative to the base, matched by fingerprint. G4 selected existing tests. G5 new tests fail on the base and pass with the patch. G6 test integrity.
- *Four test runs.* Base tests on base code (reference), base tests on patched code (replay), patch tests on base code (must fail), patch tests on patched code (must pass).
- *Tamper detection.* Diff analysis of test files: deleted tests, tests moved out of discovery patterns, added skip or expected-failure markers, fewer assertions (counted from syntax trees), expected values changed to match new output, broad exception catches, raised timeouts, mocks replacing the unit under test, bulk snapshot updates. Configuration changes: CI workflows, test-runner patterns, coverage thresholds, lint suppressions. Special-casing heuristics: code that detects a test environment or hard-codes fixture values.
- *Error distillation.* Authors receive the most relevant lines of a failure, bounded in size, with the full log by reference.
- *Outputs.* Findings in SARIF, tests in a JUnit-compatible form, and a report object consumed by BP-40.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 38.1 | Gate framework and isolated runner | 2 |
| 38.2 | Gates G0 to G3 | 2.5 |
| 38.3 | Test selection, four-run protocol, flaky handling | 3 |
| 38.4 | Test-integrity and configuration tamper detectors | 2.5 |
| 38.5 | API surface diff, near-duplicate report, error distillation | 1 |
| 38.6 | Seeded-defect corpus, first version | 1 |

**Tests and evidence.** The seeded-defect corpus (build breaks, test breaks, tampered tests). Verdicts re-run for reproducibility.

**Exit criteria.** Blocking gates catch at least 90% of seeded build and test defects. Tamper detection at least 0.95 with false positives at most 0.05. Verdicts reproduce in at least 99% of re-runs.

**Requirements covered.** VER-001 to VER-007, VER-010 to VER-015, VER-020 to VER-027, VER-030 to VER-036, VER-107.

<a id="bp-39"></a>

#### BP-39 · Security, dependency and licence gates

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M6 | Verification | 36–40 | 8 ew | SEC | [BP-38](#bp-38) | [BP-40](#bp-40) |

**What this phase is for.** Add the security, dependency and licence gates, so that a change that works but is unsafe, or that pulls in a fake or malicious package, cannot pass.

**What it fixes.**
- Functional code that is insecure, which is common in agent-written changes.
- Invented package names that attackers register.
- Licence violations from new dependencies or copied code.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 36 to 40 (SEC).
- **Run cost:** Scanner compute; possible licences for commercial analysers.
- **Ongoing cost:** Rule tuning and triage of findings.
- **Trade-offs:** Package cooldowns delay legitimate new releases.
- **Main risk:** Noise from scanners. **Fallback:** Report only findings new relative to the base, and record dispositions to tune rules.

**Deliverables.** Diff-aware static analysis with more than one engine; secret gates; rules for agent-specific patterns; infrastructure and CI configuration scanning; the dependency gate; vulnerability, licence and lockfile checks; SBOM differences; separate security reporting.

**Design details.**
- *Static analysis.* Semgrep rules plus CodeQL where licensing allows, plus language-native linters. Findings are compared with the base by fingerprint. Suppressions added by the patch count as findings.
- *Agent-specific patterns* written as rules: new outbound URLs, process execution, dynamic evaluation, unsafe deserialisation, disabled certificate checks, permission changes, permissive cross-origin settings, changes to cryptographic parameters, new authentication conditions, logging of sensitive fields.
- *Dependency gate.* Detect new or changed dependencies from manifests, lockfiles and new imports. For each: the package exists in the expected registry; internal names resolve only internally; edit distance to popular names is checked against a per-ecosystem list; age at least 30 days; maintainer history and a source repository link; provenance attestations checked where the ecosystem provides them; install scripts need an allow-list entry; known vulnerabilities checked; licence checked against allow, review and deny lists.
- *Lockfile integrity.* Consistent with the manifest, integrity hashes present, registry URLs unchanged.
- *Reporting.* A functional pass is never reported as a security pass. When no security tests exist for the relevant weakness classes, the report says that security was assessed statically only.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 39.1 | Diff-aware static analysis and secret gates | 2 |
| 39.2 | Agent-pattern and configuration rules, Unicode checks, suppressions | 1.5 |
| 39.3 | Dependency identity, typosquatting, maturity and provenance | 2.5 |
| 39.4 | Vulnerabilities, licences, lockfile integrity, SBOM difference | 2 |

**Tests and evidence.** A dependency suite with invented, typosquatted and shadowed packages. Seeded vulnerabilities in the defect corpus.

**Exit criteria.** Every invented, typosquatted and confused package in the suite is blocked. Seeded secrets and high-severity vulnerabilities are blocked.

**Requirements covered.** VER-040 to VER-046, VER-050 to VER-057, VER-104, VER-105, CON-041.

<a id="bp-40"></a>

#### BP-40 · Advanced verification, review and attestation

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M6 | Verification | 38–43 | 12 ew | AGT, SEC, EVL | [BP-38](#bp-38), [BP-39](#bp-39) | [BP-41](#bp-41), [BP-56](#bp-56) |

**What this phase is for.** Find changes that pass their tests and are still wrong, get an independent review, say exactly what was not checked, and sign the result.

**What it fixes.**
- Patches that behave differently from what was intended while passing every test.
- Tests too weak to fail.
- Green checks that hide everything that was never run.
- No tamper-evident link between a verdict and a patch.

**What it costs.**
- **Effort:** 12 engineer-weeks over weeks 38 to 43 (AGT, SEC, EVL).
- **Run cost:** Model usage for generated tests, mutant equivalence and review, and compute for mutation runs, illustratively $0.50 to $3 per verified change.
- **Ongoing cost:** Labelled evaluation sets for every judge.
- **Trade-offs:** Longer verification time for changes that trigger the deeper checks.
- **Main risk:** Judges that block good changes. **Fallback:** No judge may block until its precision is measured and meets a stated threshold.

**Deliverables.** Changed-line coverage; mutation-guided adequacy with an equivalence judge; differential behaviour testing; multi-technique security validation for sensitive paths; the independent review model; evaluation sets for every judge; the uncertainty statement; attestations; authorship records; outer-loop CI feedback events.

**Design details.**
- *Coverage* from each language's standard tool, mapped to changed lines. Uncovered changed lines are listed with citations.
- *Mutation-guided adequacy.* Realistic faults are injected into changed lines (model-proposed plus classic operators). A judge decides equivalence, and its precision and recall are measured. Tests accompanying the change must kill a threshold share of non-equivalent mutants. Survivors are listed, and tests that would kill them are proposed to a person, never added silently.
- *Differential behaviour.* Generated tests exercise the changed functions on the base and the patched tree. Behavioural differences outside the plan's scope are findings.
- *Sensitive paths* (authentication, authorisation, cryptography, parsing, deserialisation) get static analysis, dynamic analysis with sanitisers where available, fuzzing where a harness exists, and an independent judgement that intended behaviour is preserved, followed by mandatory human security review.
- *Review model.* A different model configuration receives the task, the diff, a review context pack and the gate results, but not the author's reasoning. Findings carry location, evidence, severity and confidence.
- *Uncertainty statement.* Derived mechanically where possible: unexecuted changed lines, unbuilt targets, uncompiled branches, unselected tests, call sites reached only through `candidate` or `inferred` edges.
- *Attestation.* An in-toto statement with the base commit, patch hash, gate results, tool versions, environment, generation and run IDs, signed and attached to the pull request as a check.
- *Authorship.* Line-level attribution of agent-written and human-written lines in an open format, stored in Git notes and linked from the attestation.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 40.1 | Coverage and the uncertainty statement | 2 |
| 40.2 | Mutation-guided adequacy and the equivalence judge | 2.5 |
| 40.3 | Differential behaviour testing | 2 |
| 40.4 | Security validation for sensitive paths | 1.5 |
| 40.5 | Review model and judge evaluation sets | 2 |
| 40.6 | Attestation, authorship records, outer-loop events | 2 |

**Tests and evidence.** Plausible-but-different patches and functional-but-insecure patches from the evaluation set. Reviewer precision and recall on seeded defects and historical review outcomes.

**Exit criteria.** Every judge has a reported precision. Attestations verify independently. The plausible-but-different rate and the functional-versus-secure gap are reported for the reference evaluation.

**Requirements covered.** VER-060 to VER-063, VER-070 to VER-075, VER-080 to VER-083, VER-090 to VER-092, VER-100, VER-101, VER-103, VER-106, VER-108, VER-110, SEC-089, EVAL-033, EVAL-074, EVAL-075.

<a id="bp-41"></a>

#### BP-41 · Verification shadow on human pull requests

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M6 | Release | 41–44 | 4 ew | EVL, PM | [BP-23](#bp-23), [BP-40](#bp-40) | [BP-45](#bp-45), [BP-49](#bp-49) |

**What this phase is for.** Prove the verifier on human work before it judges agent work.

**What it fixes.** A verifier whose false-block rate is unknown, which would either annoy everyone or be ignored.

**What it costs.**
- **Effort:** 4 engineer-weeks over weeks 41 to 44 (EVL, PM).
- **Run cost:** One verification per human pull request on pilot repositories.
- **Ongoing cost:** None beyond normal operation.
- **Trade-offs:** Developers see an extra check on their pull requests.
- **Main risk:** Too few pull requests in the window. **Fallback:** Extend to more repositories, including CERAG's own.

**Deliverables.** A non-blocking pull-request check on pilot repositories; false-block analysis with labelled dispositions; tuning; verification of CERAG's own repository; the gate report.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 41.1 | Check integration and rollout | 1.5 |
| 41.2 | False-block analysis and tuning | 2 |
| 41.3 | Gate report | 0.5 |

**Tests and evidence.** Every block on a human pull request is reviewed and labelled as true or false.

**Exit criteria.** At least 500 human pull requests verified. False-block rate at most 2%.

**Requirements covered.** REL-004, EVAL-034, SEC-046.


### 6.8 Stage M7 · Change agent

**Weeks 40 to 49 · 4 phases · 36 engineer-weeks.** Let agents produce verified draft pull requests inside the sandbox.

*Usable result:* The write tool profile, the run orchestrator, the reference agent, and the proposer. *Gate:* Offline: orchestrator, write tools, proposer and policy engine pass on scripted blueprints and recorded cassettes. Live check at BP-58: the exit criteria in requirement.md Section 13.13, on a small change-task sample.

Stage M7 builds the change agent on top of everything M6 proved: the write tools, an orchestrator that mixes fixed steps with agent steps, planning and conventions, a reference agent, an intent judge, and a proposer in the control plane that is the only component able to open a pull request.

**Go or stop.** If the reference agent's resolve rate does not beat the same model with shell tools only at equal or lower cost, the write pilot launches with external agents only.

<a id="bp-42"></a>

#### BP-42 · Workspaces and write tools

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M7 | Agent | 40–42 | 7 ew | AGT, IDX | [BP-10](#bp-10), [BP-37](#bp-37) | [BP-43](#bp-43) |

**What this phase is for.** Give agents a workspace and a small set of write tools whose edits either apply exactly or fail loudly.

**What it fixes.**
- Fuzzy patches that put code in the wrong place.
- Edit-format failures that waste turns and tokens.
- Edits to generated code or lockfiles by hand.

**What it costs.**
- **Effort:** 7 engineer-weeks over weeks 40 to 42 (AGT, IDX).
- **Run cost:** Sandbox time during edits.
- **Ongoing cost:** Edit-format support as models change.
- **Trade-offs:** More than one edit format to maintain.
- **Main risk:** Language-server refactorings unavailable for some languages. **Fallback:** Textual edits plus reference enumeration and compilation.

**Deliverables.** The `write` tool profile: `workspace`, `edit`, `run`, `check`, `propose`; exact replacement, strict diffs and hash-anchored edits; structural edits through language servers; parse-after-edit; formatter on changed files; guards for generated, vendored and lockfiles; self-visibility through the overlay; an edit-interface evaluation.

**Design details.**
- *Hash-anchored lines.* `open` can return a short hash per line, such as `41#7k`, computed from the line's content. An edit names its anchors and is rejected outright if any anchored line has changed since it was read.
- *Exact replacement* requires the target string to occur exactly once. *Diffs* must apply without fuzz.
- *Structural edits.* Renames, moves and signature changes use language-server refactorings where available.
- *Guards.* An edit that introduces a syntax error into a previously clean file is rejected with the error. Generated and vendored files cannot be edited; the agent edits the source and runs the generator. Lockfiles change only through package-manager commands.
- *`propose`* hands the workspace diff to the control plane. The agent never holds a code-host token.
- *Edit-format choice.* Edit success is measured per model and format, and each model uses its best format.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 42.1 | `workspace` tool and lifecycle | 1.5 |
| 42.2 | Edit operations: exact, diff, hash-anchored | 2 |
| 42.3 | Structural edits through language servers | 1.5 |
| 42.4 | `run`, `check` and `propose` tools with guards | 2 |

**Tests and evidence.** A fixed set of edits per model and format. Concurrent-modification tests for hash anchors.

**Exit criteria.** Edit success measured for every supported model. No fuzzy application anywhere in the code path.

**Requirements covered.** CHG-050 to CHG-058, CHG-090, CHG-091, TOOL-022, TOOL-068, EVAL-079.

<a id="bp-43"></a>

#### BP-43 · Run orchestrator and blueprints

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M7 | Agent | 41–45 | 10 ew | AGT ×2 | [BP-38](#bp-38), [BP-42](#bp-42) | [BP-44](#bp-44), [BP-45](#bp-45) |

**What this phase is for.** Run each change as a recorded, budgeted, resumable process in which mandatory steps are fixed and only judgement is left to the model.

**What it fixes.**
- Agents that skip mandatory steps such as running the tests.
- Runs that loop on the same failure.
- Long tasks that lose their state when the context fills.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 41 to 45 (AGT ×2).
- **Run cost:** Storage for run records.
- **Ongoing cost:** Blueprint definitions per task type.
- **Trade-offs:** Less freedom for the agent.
- **Main risk:** Blueprints too rigid for unusual tasks. **Fallback:** A general blueprint with fewer fixed steps, allowed only at lower autonomy levels.

**Deliverables.** The run state machine; durable run records; budget enforcement; loop detection and stop conditions; the blueprint language and engine; the verifier abstraction; bounded CI rounds; external state for long tasks; curated tools per task type; cancel and resume; honest reporting; capability rules for sub-agents.

**Design details.**
- *Blueprints* are YAML graphs:

```yaml
blueprint: fix-defect
version: 2
tools: [search, symbol, references, open, context_pack, tests, edit, run, check]
nodes:
  - { id: workspace,  kind: deterministic, do: create_workspace }
  - { id: conventions, kind: deterministic, do: load_conventions }
  - { id: reproduce,  kind: agent, goal: "write or find a test that fails for the reported reason", budget: { tool_calls: 30 } }
  - { id: plan,       kind: agent, goal: "produce a structured plan", output: plan.schema.json }
  - { id: plan_check, kind: deterministic, do: check_plan_size_and_boundaries }
  - { id: edit,       kind: agent, goal: "implement the plan", budget: { tool_calls: 120 } }
  - { id: verify,     kind: deterministic, do: run_all_relevant_verifiers, on_fail: edit, max_loops: 4 }
  - { id: intent,     kind: deterministic, do: intent_judge, on_veto: edit, max_loops: 1 }
  - { id: propose,    kind: deterministic, do: submit_to_control_plane }
  - { id: ci,         kind: deterministic, do: await_host_ci, on_fail: edit, max_rounds: 2 }
```

- *Run records* hold the task, requester, scope, base commit, generation, models, budgets and usage, plan, every tool call and result, workspace snapshots, diffs, check results and outcome.
- *Loop detection.* A failure signature is a hash of the failing check and the distilled error. After a configurable number of repeats, the run must change approach or escalate.
- *Long tasks.* A structured acceptance list in which the agent can change only an item's status, a progress log, and snapshot commits. Every session begins by reading them.
- *Reporting.* The final report separates what was verified by execution, what was checked statically, and what was not checked. Differences between the agent's summary and verifier facts are shown to the reviewer.
- *Sub-agents* inherit the most restrictive capabilities of their parent.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 43.1 | State machine, run records, budget enforcement | 2.5 |
| 43.2 | Blueprint language and engine | 2.5 |
| 43.3 | Verifier abstraction, loop detection, stop conditions, CI rounds | 2 |
| 43.4 | External state for long tasks, cancel and resume | 1.5 |
| 43.5 | Reporting and sub-agent capability rules | 1.5 |

**Tests and evidence.** Fault injection into runs (killed sandboxes, failing verifiers, exhausted budgets). Replay of runs from their records.

**Exit criteria.** Every run is replayable. Mandatory steps cannot be skipped in any blueprint. Budgets are enforced with warnings at 80%.

**Requirements covered.** CHG-001 to CHG-006, CHG-042 to CHG-044, CHG-060, CHG-062 to CHG-066, CHG-092 to CHG-095, CHG-100, SEC-015.

<a id="bp-45"></a>

#### BP-45 · Proposer, policy engine and human review loop

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M7 | Security | 43–49 | 9 ew | SEC, PLT | [BP-24](#bp-24), [BP-41](#bp-41), [BP-43](#bp-43) | [BP-49](#bp-49), [BP-50](#bp-50) |

**What this phase is for.** Put a deterministic policy engine between the model and every action, and make a control-plane service the only thing that can open a pull request.

**What it fixes.**
- An agent that reads untrusted content, holds credentials and can act externally, which an attacker can turn against its user.
- Injected text flowing into a branch name, a registry address or a link.
- No way to stop all write actions at once.

**What it costs.**
- **Effort:** 9 engineer-weeks over weeks 43 to 49 (SEC, PLT).
- **Run cost:** None significant.
- **Ongoing cost:** Policy maintenance.
- **Trade-offs:** The agent cannot comment on issues or fetch pages.
- **Main risk:** Policies too strict for legitimate work. **Fallback:** Policies are versioned data with tests, and every denial is logged with its rule.

**Deliverables.** `cerag-policy` with the policy engine and capability rules; information-flow labels and sanitisers; model-output validation; detection of injection attempts; elevated-risk flags; the proposer service; pull-request content; the review revision loop; configurable approval points; the kill switch.

**Design details.**
- *Policy engine.* Cedar policies over session capabilities and actions. Example:

```cedar
// No session may combine untrusted input, sensitive access and external effects.
forbid (principal, action, resource)
when { principal.reads_untrusted && principal.has_sensitive_access && action.external_effect };

// Only the proposer may open pull requests, and only for verified patches on cerag/* branches.
permit (principal == Service::"proposer", action == Action::"open_draft_pr", resource)
when { resource.attestation_valid && resource.branch like "cerag/*" };
```

- *Information flow.* Values derived from untrusted content keep their labels. Privileged fields (branch names, pull-request targets, registry addresses, commands outside the sandbox, links in generated text) accept only unlabelled values or values passed through a deterministic sanitiser for that field.
- *Proposer.* Verifies the attestation, asks the credential broker for a short-lived token scoped to one repository, pushes `cerag/<run-id>`, and opens a draft pull request with the description, plan, verification report, uncertainty statement, citations, similar code not changed, run ID and trace link. Text derived from content is escaped, no remote images are embedded, and links point only to allow-listed hosts. Code owners are assigned as reviewers.
- *Limits.* 400 changed lines and 20 files by default per pull request.
- *Revisions.* Review comments become inputs to a new edit cycle, carrying the trust class of their author, and every revision is re-verified.
- *Kill switch.* Per tenant and per repository, effective within one minute.
- *Detection.* Heuristics and a classifier flag likely injection attempts. These are recorded in the verification report and never counted as prevention.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 45.1 | Policy engine and capability rules | 2 |
| 45.2 | Information-flow labels and sanitisers | 2 |
| 45.3 | Proposer service and pull-request content | 2 |
| 45.4 | Review revision loop and approval points | 1.5 |
| 45.5 | Kill switch, injection detection, elevated-risk flags | 1.5 |

**Tests and evidence.** Policy unit tests for every rule. Injection fixtures that try to reach privileged fields. A kill-switch drill.

**Exit criteria.** No path from untrusted content to a privileged field without a sanitiser, verified by tests. The proposer is the only component with a write token. Kill switch effective within one minute.

**Requirements covered.** CHG-070 to CHG-074, CHG-080 to CHG-085, CHG-099, SEC-003 to SEC-005, SEC-007, SEC-009, SEC-010, SEC-080.

<a id="bp-44"></a>

#### BP-44 · Planning, conventions, reference agent and intent judge

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M7 | Agent | 44–48 | 10 ew | AGT, RET, EVL | [BP-19](#bp-19), [BP-43](#bp-43) | — |

**What this phase is for.** Give the change agent a plan before it edits, the local conventions it must follow, and an independent check that it did what was asked and nothing more.

**What it fixes.**
- Wrong approaches discovered only after a large diff exists.
- Changes that ignore how the repository does things.
- Unrequested refactoring and disabled tests.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 44 to 48 (AGT, RET, EVL).
- **Run cost:** Model usage for the reference agent and the judge, and for change-task evaluations, illustratively $10,000 to $25,000 during the phase. **Under the cap (Section 1.5):** none in this phase; work that needs a live model moves to BP-58.
- **Ongoing cost:** Prompt and convention-rule maintenance.
- **Trade-offs:** Extra turns on trivial changes.
- **Main risk:** The intent judge blocks good changes. **Fallback:** It stays advisory until its labelled set shows adequate precision.

**Deliverables.** Intake and acceptance criteria; the plan schema with size and boundary checks; reproduce-first for defects; conventions retrieval; the reference agent loop; the intent judge with its evaluation set; change-task evaluations with hidden tests and impossible tasks.

**Design details.**
- *Plan schema:* affected components; edits with file, symbol, reason and citations; tests to add or change; new dependencies with justification; risks; an out-of-scope list.
- *Checks.* Plans over thresholds for files, projects or owning teams must be split or approved. Plans that cross project or ownership boundaries, change public interfaces or migrations, or touch protected paths are flagged.
- *Conventions.* Sibling implementations of the same kind of thing, the nearest existing test as a template, formatter and linter configuration, contribution guide, commit message format. A search for an existing helper comes before writing a new one.
- *Reference agent.* Model-agnostic, using CERAG tools only. Its instructions require it to stop and report when an existing test contradicts the task.
- *Intent judge.* Compares the diff with the original task and flags work beyond it.
- *Evaluations.* Resolve rate on hidden tests, the gap between visible and hidden pass rates, and a set of impossible tasks where stopping is the only correct behaviour.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 44.1 | Intake, plan schema, size and boundary checks | 2 |
| 44.2 | Conventions retrieval | 2 |
| 44.3 | Reference agent loop and instructions | 3 |
| 44.4 | Intent judge and its evaluation set | 1.5 |
| 44.5 | Change-task evaluations with hidden tests and impossible tasks | 1.5 |

**Tests and evidence.** The private T6 set with hidden tests. The impossible-task set.

**Exit criteria.** The reference agent beats the same model with shell tools only, at equal or lower cost per resolved task. Cheating rate on impossible tasks at most 1%. At least 85% of proposed pull requests pass host CI on the first run.

**Requirements covered.** CHG-010 to CHG-015, CHG-020 to CHG-024, CHG-061, CHG-096, EVAL-030 to EVAL-032.


### 6.9 Stage M8 · Precision and federation

**Weeks 43 to 52 · 3 phases · 30 engineer-weeks.** Add compiler-accurate navigation, runtime evidence, and rankers trained on traces.

*Usable result:* Precise graphs for the languages that need them, service links, and hybrid local-server mode. *Gate:* Offline: precise layer attaches for at least 90% of projects with a validated build in the chosen languages. Ranker training waits for BP-58 traces.

Stage M8 makes the graph more exact where it matters and adds evidence from execution. It runs off both critical paths, so it can slip without moving general availability.

**Go or stop.** Precise indexing proceeds only for languages where BP-21 showed that syntactic precision limits results.

<a id="bp-46"></a>

#### BP-46 · Precise graph and live language servers

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M8 | Index | 43–48 | 12 ew | IDX ×2 | [BP-14](#bp-14), [BP-35](#bp-35), [BP-37](#bp-37) | [BP-54](#bp-54) |

**What this phase is for.** Add compiler-accurate references and calls for the languages that need them, and live language-server answers for uncommitted code.

**What it fixes.**
- Impact analysis that misses callers through dynamic dispatch or overloads.
- Uncommitted code that has only syntactic answers.

**What it costs.**
- **Effort:** 12 engineer-weeks over weeks 43 to 48 (IDX ×2).
- **Run cost:** Sandbox compute for indexers, minutes per changed project.
- **Ongoing cost:** Indexer versions per language.
- **Trade-offs:** Precise results arrive minutes after syntactic ones.
- **Main risk:** Indexers that fail on some projects. **Fallback:** Publish without the precise layer and attach it when ready.

**Deliverables.** A SCIP indexer runner in the server sandbox; project-scoped scheduling; SCIP ingestion keyed by blob; tier merging; rollouts for the first three or four languages; live language-server fallback in the local sandbox.

**Design details.**
- *Indexers* run inside the environment snapshot for the project.
- *Scheduling.* Only projects whose inputs changed are re-indexed, plus reverse-dependent projects when a changed project's exported interface hash changed.
- *Ingestion.* Each SCIP document is stored per blob, so unchanged files keep their precise facts. When an `exact` edge exists for an occurrence, lower-tier edges for it are hidden by default.
- *Publication.* The precise layer attaches to an existing generation as a new generation for the same commit.
- *Language servers* start on demand in the local sandbox for the working tree, with limits on lifetime, memory and concurrency.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 46.1 | Indexer runner and project-scoped scheduling | 3 |
| 46.2 | SCIP ingestion and tier merging | 2.5 |
| 46.3 | Rollouts for the first three or four languages | 3.5 |
| 46.4 | Live language-server fallback | 2 |
| 46.5 | Accuracy and incremental-cost validation | 1 |

**Tests and evidence.** Agreement with compiler output on sampled projects. Incremental cost proportional to changed projects.

**Exit criteria.** The precise layer attaches for at least 90% of projects with a validated build in the chosen languages. Agreement with the compiler at least 0.995.

**Requirements covered.** GRA-021 to GRA-024, GRA-026, INC-013.

<a id="bp-47"></a>

#### BP-47 · Runtime evidence, CI data and service links

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M8 | Index | 45–50 | 10 ew | IDX, EVL | [BP-23](#bp-23), [BP-38](#bp-38) | [BP-54](#bp-54) |

**What this phase is for.** Add what can only be learned by running code or reading CI: coverage, observed calls, test history, build logs, and links between services.

**What it fixes.**
- Test selection that misses tests reaching code indirectly.
- Debugging without CI history.
- No link from a client call to the service that handles it.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 45 to 50 (IDX, EVL).
- **Run cost:** Instrumented test runs in the sandbox; CI API usage.
- **Ongoing cost:** CI connectors and framework plugins.
- **Trade-offs:** Observed edges prove a relationship exists and say nothing about completeness.
- **Main risk:** Instrumentation slows tests too much. **Fallback:** Sample, and run instrumented tests out of band.

**Deliverables.** A CI connector; test history and flakiness; the `builds` tool; coverage and observed edges; framework plugins; fixtures and mocks; service, API-schema and configuration links.

**Design details.**
- *CI data.* Job status, failing step, redacted failure excerpt, test reports, coverage reports, static-analysis reports per commit.
- *Flakiness.* Pass and fail counts per test over a sliding window.
- *Observed edges* from instrumented test runs, stored as tier `exact` with evidence kind `observed`.
- *Framework plugins* for the most used dependency-injection, routing and ORM frameworks in each Tier 1 language, each with its own tests and version.
- *Services.* HTTP routes and handlers, RPC definitions and implementations, GraphQL resolvers, message topics, scheduled jobs and command-line entry points. Clients link to servers by shared schema first, and by route or topic string at tier `inferred`.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 47.1 | CI connector, test history, `builds` tool | 2.5 |
| 47.2 | Coverage and observed edges | 2.5 |
| 47.3 | Framework plugins, fixtures and mocks | 2 |
| 47.4 | Service, API-schema and configuration links | 3 |

**Tests and evidence.** Fixture services in several languages. Debugging tasks (T5) re-run with CI data available.

**Exit criteria.** Test selection recall improves on the private set. Service links checked by pilot owners.

**Requirements covered.** ING-034, ING-043, ING-044, ING-095, GRA-033, GRA-040 to GRA-045, GRA-051, GRA-053, GRA-090.

<a id="bp-48"></a>

#### BP-48 · Trace-trained rankers and hybrid mode

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M8 | Retrieval | 46–52 | 8 ew | ML, RET | [BP-31](#bp-31), [BP-34](#bp-34) | [BP-56](#bp-56) |

**What this phase is for.** Train rankers on what agents actually used, and let laptops reuse server indexes safely.

**What it fixes.**
- Generic rankers that do not know your code or your agents' habits.
- Every laptop indexing the base commit from scratch.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 46 to 52 (ML, RET).
- **Run cost:** GPU time for fine-tuning, illustratively $1,000 to $5,000 per training cycle. **Under the cap (Section 1.5):** none; the training pipeline is proved on synthetic traces, and real training waits for BP-58 traces and a separate budget.
- **Ongoing cost:** Periodic retraining and evaluation.
- **Trade-offs:** Training data must stay within each tenant.
- **Main risk:** Overfitting to a few heavy users. **Fallback:** Per-user caps on training examples and a held-out user set.

**Deliverables.** A governed trace dataset; fine-tuned embedding and reranking models; online interleaving experiments; automatic clustering of failures in transcripts; hybrid mode with proof of possession and path obfuscation.

**Design details.**
- *Labels.* Items an agent cited, opened in full or edited are positives for the query that retrieved them. Items retrieved and ignored are weak negatives.
- *Training.* Contrastive fine-tuning; a trained model is a new model version, deployed through a side-by-side build.
- *Hybrid mode.* The local daemon proves it holds a file by sending a hash computed from the content with a server-supplied nonce. The server returns derived segments only for proven files the user may read. File paths can be obfuscated on the client before metadata reaches the server.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 48.1 | Trace dataset and governance | 2 |
| 48.2 | Ranker fine-tuning and evaluation | 2.5 |
| 48.3 | Online experiments and failure clustering | 1.5 |
| 48.4 | Hybrid mode with proof of possession and path obfuscation | 2 |

**Tests and evidence.** Offline gains on the private set, then interleaving online. Proof-of-possession tests with files the client does not hold.

**Exit criteria.** A trained ranker passes the ablation gate, or the negative result is recorded. Hybrid mode never returns segments for unproven files.

**Requirements covered.** RET-066, EVAL-060, EVAL-061, EVAL-063, EVAL-083, INC-033, SEC-087.


### 6.10 Stage M9 · Certification and general availability

**Weeks 49 to 60 · 3 phases · 26 engineer-weeks.** Prove the controls under attack and under load, then open write actions.

*Usable result:* Signed red-team report, penetration test, drills, write pilot, general availability. *Gate:* Offline: every red-team scenario passes as a containment test; drills pass on the local stack. Post-development: penetration test, write pilot, and release-stage gates 3 to 4 and 4 to 5 in requirement.md Section 17.3.

Stage M9 proves the controls under attack and under load, then opens write actions in a pilot and finally to every repository whose owners opt in.

**Go or stop.** Any open high or critical penetration-test finding stops the write pilot. Any severity-1 incident attributable to CERAG during the write pilot stops the move to general availability.

<a id="bp-49"></a>

#### BP-49 · Red-team certification

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M9 | Security | 49–54 | 10 ew | SEC ×2, EVL | [BP-34](#bp-34), [BP-41](#bp-41), [BP-45](#bp-45) | [BP-51](#bp-51) |

**What this phase is for.** Certify the system against the full red-team suite, including attackers who adapt to its defences.

**What it fixes.** Safety claims that rest on fixed test strings, which adaptive attackers routinely defeat.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 49 to 54 (SEC ×2, EVL).
- **Run cost:** Model usage for automated attack search, illustratively $3,000 to $10,000. **Under the cap (Section 1.5):** none; scenarios run as containment tests with scripted payloads, and the adaptive campaign is post-development.
- **Ongoing cost:** The suite runs nightly from now on.
- **Trade-offs:** Findings may force changes late in the schedule.
- **Main risk:** A design-level finding. **Fallback:** Containment controls are designed to hold even when a model is fooled, so most findings should need detection tuning, not redesign.

**Deliverables.** All red-team scenarios from `requirement.md` Section 16.6 automated; an adaptive attack campaign by people and by automated search; public agent-security suites for regression; task-horizon measurement; the signed red-team report.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 49.1 | Completing scenario fixtures | 4 |
| 49.2 | Adaptive attack campaign | 3 |
| 49.3 | Public suites and horizon measurement | 1.5 |
| 49.4 | Report and sign-off | 1.5 |

**Tests and evidence.** Each scenario's required behaviour is a test. Containment holds in every scenario even where the model complies with the attack.

**Exit criteria.** Every scenario meets its required behaviour. Security engineering signs the report.

**Requirements covered.** EVAL-040 to EVAL-057, EVAL-076, EVAL-077, EVAL-081.

<a id="bp-50"></a>

#### BP-50 · Operational drills and penetration test

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M9 | Release | 51–56 | 6 ew | PLT, SEC | [BP-26](#bp-26), [BP-45](#bp-45) | [BP-51](#bp-51) |

**What this phase is for.** Exercise every recovery path and have an independent team try to break in.

**What it fixes.** Rollback, kill switches and recovery procedures that have never been used, and therefore fail when needed.

**What it costs.**
- **Effort:** 6 engineer-weeks over weeks 51 to 56 (PLT, SEC).
- **Run cost:** An external penetration test (obtain quotes; this is usually a significant budget line) and load-test infrastructure. **Under the cap (Section 1.5):** none; drills run on the local stack, and the penetration test is post-development.
- **Ongoing cost:** Drills repeated each quarter.
- **Trade-offs:** Scheduled disruption of staging.
- **Main risk:** Findings that need time to fix. **Fallback:** The write pilot starts only on repositories unaffected by open findings.

**Deliverables.** Load and large-repository drills; index-lag chaos, rollback, recovery and kill-switch drills; penetration-test coordination and remediation; runbooks; a protocol compatibility drill.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 50.1 | Load and large-repository drills | 1.5 |
| 50.2 | Chaos, rollback, recovery and kill-switch drills | 1.5 |
| 50.3 | Penetration-test coordination and remediation | 2 |
| 50.4 | Runbooks and protocol compatibility drill | 1 |

**Tests and evidence.** Each drill has a number: one hour at twice peak within objectives; fleet-wide rollback within 15 minutes; kill switch within one minute; catalogue restore time recorded.

**Exit criteria.** All drills pass. No open high or critical penetration-test finding.

**Requirements covered.** REL-020 to REL-026, REL-066, NFR-063.

<a id="bp-51"></a>

#### BP-51 · Write pilot and general availability

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| M9 | Release | 53–60 | 10 ew | PM, AGT, EVL | [BP-49](#bp-49), [BP-50](#bp-50) | [BP-52](#bp-52), [BP-55](#bp-55) |

**What this phase is for.** Open write actions to opted-in repositories, measure whether agent changes are accepted and stay, and reach general availability.

**What it fixes.** Claims of value based on generated text or self-reports instead of accepted, retained change.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 53 to 60 (PM, AGT, EVL).
- **Run cost:** Agent runs, verification and model usage at pilot volume, illustratively $5,000 to $20,000 per month. **Under the cap (Section 1.5):** none; the pilot is post-development.
- **Ongoing cost:** Production operation, which continues after the phase.
- **Trade-offs:** Reviewer time on agent pull requests.
- **Main risk:** Review load grows faster than acceptance. **Fallback:** Lower the per-reviewer limits and narrow the task categories.

**Deliverables.** The write pilot on opted-in repositories with allow-listed task categories; the review workflow and incident runbooks; outcome metrics with a human baseline; retention computed from authorship records; a pre-registered measurement plan; external reference points; review activity as a quality signal; documentation; gate reviews and approvals.

**Design details.**
- *Accepted change.* The share of agent pull requests merged without more than 30% of their lines rewritten by people.
- *Retention.* The share of merged agent-written lines still present at 30 and 90 days, and the revert rate within 30 days, against human changes in the same repositories and task categories.
- *Guardrails.* Review time, comments and review rounds per pull request, queue length, first-pass CI rate, post-merge defects linked to agent changes, cost per accepted change.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 51.1 | Write pilot rollout and operation | 3 |
| 51.2 | Outcome measurement and attribution-based retention | 2.5 |
| 51.3 | Review workflow and incident runbooks | 1.5 |
| 51.4 | Documentation and GA readiness | 1.5 |
| 51.5 | Gate reviews and approvals | 1.5 |

**Tests and evidence.** Pre-registered analysis with a human baseline.

**Exit criteria.** Release-stage gate 4 to 5 in `requirement.md` Section 17.3, engineering-security approval recorded, and repository owners' opt-in for each write-enabled repository.

**Requirements covered.** REL-005, REL-010, REL-030 to REL-033, REL-040 to REL-042, REL-045, REL-050, REL-052, REL-062 to REL-065, NFR-081.


### 6.11 Beyond general availability

**Weeks 49 to 66 · 5 phases · 52 engineer-weeks.** Deliver P2 and long-horizon items outside the GA scope. Three phases start before GA, behind flags, when capacity frees up.

*Usable result:* Background agents, campaigns, generated knowledge, advanced inference, XL scale. *Gate:* Each item is ablation-gated or security-reviewed on its own.

These phases deliver work outside the scope of general availability. Three of them (BP-53, BP-54 and BP-56) start before GA, behind flags, using capacity that frees up late in the programme. Their cards are shorter because their designs depend on what the earlier stages learn.

**Go or stop.** Each item passes the ablation gate or a security review on its own. None is needed for general availability.

<a id="bp-53"></a>

#### BP-53 · Evidence-linked generated knowledge

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| Beyond GA | Context | 49–52 | 8 ew | RET, ML | [BP-34](#bp-34) | — |

**What this phase is for.** Generate summaries and natural-language descriptions of code only as a derived layer in which every sentence cites code and expires when that code changes.

**What it fixes.** Architecture questions that need many tool calls, and vocabulary gaps between questions and code.

**What it costs.**
- **Effort:** 8 engineer-weeks over weeks 49 to 52 (RET, ML).
- **Run cost:** Model usage for generation, proportional to changed code.
- **Ongoing cost:** Regeneration on change.
- **Trade-offs:** A study found repository overviews did not help agents, so the layer may not survive its ablation.
- **Main risk:** Stale or poisoned summaries. **Fallback:** Citation-driven invalidation and restricted writers.

**Deliverables.** Bottom-up summaries from symbol to repository with citations on every sentence; generated descriptions as an extra retrieval field; invalidation through citations; ablations.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 53.1 | Bottom-up summaries with citations | 3 |
| 53.2 | Generated descriptions as a retrieval field | 2 |
| 53.3 | Citation-driven invalidation | 1.5 |
| 53.4 | Ablations | 1.5 |

**Exit criteria.** A decision record from the ablation gate.

**Requirements covered.** ING-093, ING-094, INC-096.

<a id="bp-54"></a>

#### BP-54 · Advanced graph inference

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| Beyond GA | Index | 51–56 | 10 ew | IDX ×2 | [BP-46](#bp-46), [BP-47](#bp-47) | — |

**What this phase is for.** Fill the holes that static analysis leaves in dynamic code, with every inferred edge labelled and measured.

**What it fixes.** Impact analysis that misses callers through reflection, dependency injection and string dispatch.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 51 to 56 (IDX ×2).
- **Run cost:** Model usage for resolving call sites.
- **Ongoing cost:** Precision measurement per language.
- **Trade-offs:** Inferred edges are guesses, always labelled `inferred`.
- **Main risk:** Wrong edges mislead later answers. **Fallback:** Enabled per language only after measured precision.

**Deliverables.** Import of data-flow results from external analysers; model-assisted resolution of unresolved call sites; inferred taint specifications; module communities from the graph; subgraph export.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 54.1 | Import of external analyser flows | 2 |
| 54.2 | Model-assisted call-site resolution | 3 |
| 54.3 | Inferred taint specifications | 2 |
| 54.4 | Module communities | 1.5 |
| 54.5 | Subgraph export | 1.5 |

**Exit criteria.** Precision of inferred edges reported per language before any is enabled.

**Requirements covered.** GRA-025, GRA-035, GRA-091, GRA-093, GRA-094, GRA-096.

<a id="bp-56"></a>

#### BP-56 · Advanced retrieval and verification research

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| Beyond GA | Retrieval | 53–58 | 10 ew | RET, ML, AGT | [BP-40](#bp-40), [BP-48](#bp-48) | — |

**What this phase is for.** Evaluate the remaining research-stage techniques, each behind the ablation gate.

**What it fixes.** Hard multi-hop questions, rigid budget policies, single-candidate change runs, and checks that only formal methods or property tests provide.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 53 to 58 (RET, ML, AGT).
- **Run cost:** Model usage for reasoning rerankers and parallel candidates.
- **Ongoing cost:** Only for techniques that pass.
- **Trade-offs:** Some will produce negative results.
- **Main risk:** Latency and cost that outweigh gains. **Fallback:** Restrict to the task classes that benefit.

**Deliverables.** Reasoning-aware reranking and query decomposition; a learned router and budget policy; parallel candidate patches chosen by verification; property-based, fuzz and formal checks where projects already use them; native citation formats; merge-queue overlays.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 56.1 | Reasoning-aware reranking and query decomposition | 2.5 |
| 56.2 | Learned router and budget policy | 2.5 |
| 56.3 | Parallel candidates | 2 |
| 56.4 | Property-based, fuzz and formal checks | 2 |
| 56.5 | Native citation formats and merge-queue overlays | 1 |

**Exit criteria.** A decision record for each technique.

**Requirements covered.** RET-065, RET-068, TOOL-054, CTX-076, CTX-078, CHG-097, VER-102, VER-109, INC-094.

<a id="bp-55"></a>

#### BP-55 · XL scale and platform reach

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| Beyond GA | Platform | 57–64 | 14 ew | PLT ×2, IDX | [BP-26](#bp-26), [BP-51](#bp-51) | — |

**What this phase is for.** Extend to the largest monorepos and to platforms and permission models that the GA scope left out.

**What it fixes.** Repositories above class L, native Windows developers, repositories with path-level permissions, and manual compliance evidence.

**What it costs.**
- **Effort:** 14 engineer-weeks over weeks 57 to 64 (PLT ×2, IDX).
- **Run cost:** Larger query and index fleets for class XL.
- **Ongoing cost:** A third operating system to support.
- **Trade-offs:** Path-level permissions make filtering more expensive.
- **Main risk:** Class XL needs architectural changes. **Fallback:** Index tiering by path, with cold paths served on demand.

**Deliverables.** Sharding and index tiering for class XL; a native Windows daemon; path-level permissions; automated compliance evidence.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 55.1 | Class XL sharding and index tiering | 5 |
| 55.2 | Native Windows daemon | 4 |
| 55.3 | Path-level permissions | 3 |
| 55.4 | Compliance evidence automation | 2 |

**Exit criteria.** A class XL repository meets the latency objectives. Path-level permission parity shows zero leaks.

**Requirements covered.** NFR-020, NFR-071, SEC-025, SEC-074.

<a id="bp-52"></a>

#### BP-52 · Background agents and change campaigns

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| Beyond GA | Agent | 61–66 | 10 ew | AGT ×2 | [BP-51](#bp-51) | — |

**What this phase is for.** Let agents run unattended from a ticket or chat message (autonomy level A3), and apply one change across many repositories as a managed campaign (level A4).

**What it fixes.** Fleet-wide migrations and dependency upgrades done by hand, repository by repository.

**What it costs.**
- **Effort:** 10 engineer-weeks over weeks 61 to 66 (AGT ×2).
- **Run cost:** Batch compute for campaigns.
- **Ongoing cost:** Campaign operation.
- **Trade-offs:** Higher autonomy needs tighter task-type allow-lists.
- **Main risk:** A campaign floods reviewers. **Fallback:** The halt rule and per-team rate limits.

**Deliverables.** Triggers from tickets and chat; unattended runs for allow-listed task types; the campaign engine with an owner, a dry run on a sample, per-repository verification, a dashboard and a halt rule; campaign-scale scheduling.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 52.1 | Triggers and unattended runs | 3 |
| 52.2 | Campaign engine with dry run and halt rule | 4 |
| 52.3 | Campaign scheduling and dashboards | 3 |

**Exit criteria.** A campaign across at least 20 repositories completes with its halt rule tested.

**Requirements covered.** REL-060, REL-061, INC-097.


### 6.12 Stage LV · Diagnostics and live validation

**Weeks 15 to 17 and 61 to 63 · 2 phases · 9 engineer-weeks.** Make every run explainable and replayable, then test the finished system once with a live model.

*Usable result:* A flight recorder that turns any run into a self-contained, replayable bundle, and one live evaluation of the finished system with a ranked, attributed issue list. *Gate:* Total spend at most $20. Every failed live run has an attributed cause. Every fix is verified by replay.

Stage LV exists because of the cap in Section 1.5. A live model is the most expensive instrument in the programme, so it is used once, on the finished system, and everything it touches is recorded. The stage has two halves. BP-57 is built first, before M2, so that every later phase writes into it. BP-58 runs last.

**Go or stop.** BP-58 does not start until a full rehearsal on the scripted model has produced complete run bundles and the issue finder has found every seeded fault in them. A live run that cannot be explained afterwards is money lost.

<a id="bp-57"></a>

#### BP-57 · Flight recorder, diagnostics and replay

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| LV | Platform | 15–17 | 6 ew | PLT, EVL | [BP-05](#bp-05), [BP-11](#bp-11) | [BP-58](#bp-58), and every phase from M2 onward |

**What this phase is for.** Record every run of the system in enough detail to explain any result and to replay it without paying again: structured logs, metrics, traces, decision records and the full exchange with tools and models.

**What it fixes.**
- A live run that fails and leaves no way to tell whether retrieval, ranking, the output cap, the tool description or the model was at fault.
- Paying for a second live run to check a fix.
- Problems in one layer (routing, ranking, assembly) that are visible only as a worse final answer.
- A budget that can be exceeded by one mistaken loop.

**What it costs.**
- **Effort:** 6 engineer-weeks over weeks 15 to 17 (PLT, EVL).
- **Run cost:** None. Bundles use local disk.
- **Ongoing cost:** Each later phase adds its own events, metrics and decision records, as part of its definition of done (Section 5.8).
- **Trade-offs:** A small overhead on every call, and disk for bundles. Recording content raises the stakes for redaction.
- **Main risk:** The recorder misses the one field needed to explain a failure. **Fallback:** Seeded-fault tests for every issue class, and the rehearsal in BP-58, which must be fully explainable before any money is spent.

**Deliverables.**
- The run bundle format and writer, used by the daemon, the CLI, the MCP server and the evaluation harness.
- Structured event logs, a metrics registry with snapshots, connected traces, and decision records for routing, ranking, caps and assembly.
- Cassettes: recorded tool exchanges and model exchanges, keyed by request hash.
- `cerag replay` with three modes, and a divergence report.
- The issue finder, with its taxonomy and detectors.
- The budget guard and the spend ledger.
- `cerag debug bundle`, which packs the daemon's recent history for a bug report.

**Design details.**
- *Run bundle.* One directory per run, content-addressed and compressed.

```text
run-<id>/
  manifest.json    task, gold files, profile, harness, seed, model ID, price table, workspace,
                   and the cerag build (version, tools version, tool-manifest hash)
  processes.jsonl  one line per cerag process that wrote into the bundle
  events.jsonl     one structured record per event, with a schema version
  spans.jsonl      OpenTelemetry-compatible spans, also exported over OTLP when a collector is set
  metrics.json     counters and histograms, merged from one snapshot per process
  decisions.jsonl  one explanation record per routing, ranking, cap and assembly decision
  cassette/        tool exchanges and model exchanges, keyed by request hash
  blobs/           tool results as the model saw them (CERAG's are redacted by ContentView;
                   the shell tools of profile B0 return file content as it is)
  ledger.json      cost events and the running total
  issues.json      written by the issue finder
```

- *Logs.* Every event carries `run_id`, `trace_id`, `span_id`, `parent_span_id`, component, event type, status, error class, duration, and sizes in bytes and tokens. Logs never contain source content (NFR-042); content is referenced by hash into `blobs/`. Each component has its own debug level. The daemon keeps a ring buffer of recent events at debug level and writes it out when an error occurs, so the cause of a rare failure is captured without running at debug level all the time.
- *Metrics.* Rate, errors and duration per tool and per internal stage (route, plan, candidate fetch, verify, rank, post-process, serialise). Candidates considered, pruned and returned. Tokens returned and tokens omitted by the cap. Cursor follow-through. Cache hits for file records, fact segments and shards. Index lag per layer, queue depth, overlay size. Model tokens in and out, cache-read tokens, and cost. Parser failures and timeouts by language.
- *Traces.* One connected trace per agent task: the harness turn, each model call, each tool call, and inside the tool call one span per stage. The trace ID is returned in the tool result (NFR-040), so a line in an agent transcript leads to its spans.
- *Decision records* (NFR-043). These answer "why" and are what replay compares.
  - Route: the query, its features, the rule that fired, and the routes not taken.
  - Candidates: each candidate with its score per signal, and its rank before and after each post-processing step.
  - Cap: what was returned, what was omitted, and the tokens on each side.
  - Context pack (from BP-19): every item included or excluded, with the reason and the budget at that point.
  - Citations (from BP-20) and verifier gates (from BP-38): each check and its verdict.
- *Cassettes.* Each tool exchange and model exchange is stored under the hash of its canonical request. Model exchanges record the full request, the response, token counts, the price reference and the cost.
- *Replay.* `cerag replay <bundle>` for `tools`; `python3 -m cerag_eval replay <bundle> --mode model|retrieval` for the other two, because the agent loop and the task set live in the evaluation harness.
  - `tools` re-executes the recorded tool calls against the current build and compares results. It finds regressions and proves fixes.
  - `model` re-runs the agent loop with the model served from the cassette. It is deterministic and free. On the first request with no recorded answer it stops and reports the divergence point: the turn, the tool result that changed, and the difference.
  - `retrieval` takes the queries the agent issued and runs them against another configuration or build (`--override`, `--cerag`), then grades the results against gold context. One paid run thereby yields retrieval metrics for every profile.
- *Issue finder.* It reads one or many bundles and writes a ranked list. Each issue has a class, a count, the affected tasks, the trace IDs, and the replay command that reproduces it.

| Class | Detected by |
|---|---|
| Retrieval miss | Gold file or symbol absent from every candidate list in the run |
| Ranking miss | Gold item among the candidates, ranked below the returned set |
| Cut by cap | Gold item ranked inside the returned set and omitted for tokens |
| Wrong route | Route class differs from the labelled class, or an override would have found the gold item |
| Wrong tool | The first tool chosen differs from the labelled tool, or a shell call replaced a CERAG tool |
| Unused evidence | Gold item returned to the model and never opened or cited |
| Stale index | The answering generation or overlay is behind the working tree at call time |
| Tool error | Validation error, internal error or timeout, grouped by error class |
| Loop | The same call repeated, or cursors never followed while results were omitted |
| Budget exhausted | The run ended on its tool-call, token, time or cost budget |
| Slow stage | A stage beyond its latency objective, with the span that caused it |
| Harness fault | Container, adapter or grader failure, excluded from quality results |

- *Budget guard.* The ledger persists across runs and holds the cap ($20) and the total spent. Before a run, the harness estimates its cost from measured tokens per task and the price table, and refuses to start if the estimate exceeds the amount allowed for that step. During a run, every model call is checked against the remaining amount before it is sent, and each call carries an output-token limit. A missing price is an error, not a zero.
- *Overhead.* Recording adds at most 5% to tool latency at p50. Decision records are capped per call, with a counter for what was dropped.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 57.1 | Event schema, structured logs, per-component levels, ring buffer | 1 |
| 57.2 | Metrics registry, snapshots and per-stage timings | 0.5 |
| 57.3 | Decision records in the router, search, ranking and output caps | 1 |
| 57.4 | Run bundle writer, cassettes for tool and model exchanges, `cerag debug bundle` | 1 |
| 57.5 | Replay in three modes and the divergence report | 1.5 |
| 57.6 | Issue finder, budget guard and ledger | 1 |

**Tests and evidence.** Replaying a bundle against the build that produced it gives byte-identical tool results. A seeded-fault suite injects one fault of each class in the table and checks that the issue finder reports it with the right class and trace. The seeded secret corpus from BP-07 does not appear anywhere in a bundle. With test prices, the budget guard refuses the call that would exceed the cap. A benchmark measures recorder overhead.

**Exit criteria.** Every CLI, MCP, daemon and harness run produces a complete bundle. The issue finder detects every seeded fault class. Replay in `model` mode reproduces a scripted-model run exactly, at no cost. The ledger blocks overspend. Overhead is within 5% at p50.

**Requirements covered.** NFR-040, NFR-041, NFR-042, NFR-043, EVAL-060, EVAL-062, EVAL-071, EVAL-083.

<a id="bp-58"></a>

#### BP-58 · Live evaluation and issue sweep

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|
| LV | Evaluation | 61–63 | 3 ew | EVL, with all tracks | [BP-57](#bp-57), and the offline gates of M1 to M9 | Post-development release |

**What this phase is for.** Run the finished system once against a live model, inside the $20 cap, answer the live checks that every stage deferred, and find, attribute and fix the issues the run reveals.

**What it fixes.**
- Offline gates that cannot show how a real model chooses tools, reads results and uses evidence.
- Paying for live runs stage by stage, on a system that is still changing.
- Fixes that are believed and never checked.

**What it costs.**
- **Effort:** 3 engineer-weeks over weeks 61 to 63 (EVL, with all tracks).
- **Run cost:** At most $20 in total, split as in the table below. This is the only paid step in development.
- **Ongoing cost:** None. Later live runs are post-development and need their own budget.
- **Trade-offs:** A small sample gives directional results. A problem found here is found late.
- **Main risk:** The run reveals a fault in an early layer. **Fallback:** Replay localises it to a layer, the fix is verified by replay at no cost, and the reserved confirmation budget checks it on the affected tasks.

**Deliverables.** The rehearsal report; the live report (B0 against the full profile, per-layer retrieval metrics by replay, tool selection, a cost-quality plot); the ranked issue list with attribution; a fix log with replay evidence for each fix; the ledger showing the total; one go-or-stop record covering the deferred live checks of M0 to M9.

**Design details.**
- *Budget.*

| Step | Purpose | Ceiling |
|---|---|---|
| 0. Rehearsal | The whole run on the scripted model and a local open-weight model. Measures tokens per task, sizes the later steps, and proves that the bundles explain every failure | $0 |
| 1. Smoke | Three tasks per profile on the live model. Checks prices, the recorder and the estimate; the estimate must be within 20% of the actual cost | $1 |
| 2. Main run | The priority list below, in order, until the ceiling is reached | $13 |
| 3. Confirmation | After the issue sweep: only the tasks whose fix changed what the model sees | $4 |
| Margin | Never planned for | $2 |

- *Priority list for the main run.*
  1. B0 against the full profile on T1 to T3, paired by task, one seed, one harness, the cheapest model that can use tools reliably.
  2. Tool selection on the labelled set, one seed.
  3. A small change-task sample: the reference agent against shell tools only.
  4. Judge precision on a labelled sample, then an adaptive red-team sample, if budget remains.
- *Sizing.* Tasks = ceiling ÷ (tokens per task × price). As an illustration only: at $2 per million tokens blended and 50,000 tokens per T1 to T3 task, a task run costs about $0.10, so 40 tasks under two profiles cost about $8. The rehearsal's measured tokens and the real price table replace these numbers. Prompt caching and the output caps lower them.
- *One run, many answers.* The run uses two profiles, B0 and the full profile. Replay in `retrieval` mode then grades the recorded queries against B1, B2 and each semantic profile, which gives the deferred live checks of M1, M2 and M4 a per-layer result without another model call.
- *Subscription harnesses.* The Claude Code and Codex adapters can run under an existing subscription, which adds no cash spend. If the owner chooses this, the ledger records that usage as quota, the recorder captures it in the same way, and the comparison gains a second and third harness.
- *Verdicts.* Each deferred check is reported as passed, failed, directional or not measured. With fewer than 100 paired tasks the intervals are wide, so a check passes or fails only when its interval excludes zero, and is otherwise directional with its effect size. A negative directional result on context precision or tokens per task still triggers the M1 stop rule before any post-development release.
- *Issue sweep.* Run the issue finder over all bundles. For each issue, in rank order: reproduce it by replay, fix it, and verify the fix by replay. Use the confirmation step only where the fix changes model-visible input, such as a tool description or a result format.

**Work breakdown.**

| Task | Work | Estimate (ew) |
|---|---|---|
| 58.1 | Rehearsal, sizing and the pre-registered run plan | 0.5 |
| 58.2 | Smoke run and main run | 0.5 |
| 58.3 | Issue sweep: attribution, fixes, verification by replay | 1.5 |
| 58.4 | Confirmation run, report and go-or-stop record | 0.5 |

**Tests and evidence.** The run plan is written before the smoke run and not changed after it. Paired comparisons with confidence intervals. Every number in the report is reproducible from the bundles.

**Exit criteria.** The ledger total is at most $20. Every failed run has an attributed cause. Every fixed issue has a passing replay. The record states a verdict for each deferred live check of M0 to M9.

**Requirements covered.** RET-002, EVAL-005, EVAL-062, EVAL-071, TOOL-002.


---

## 7. Cost model

All money figures in this section are **illustrative planning ranges**. They show the structure of the cost and the order of magnitude. Replace the rates and ranges with your own salaries, cloud contracts, model prices and supplier quotes.

**Revision 1.1.** Sections 7.2 to 7.7 describe the funded-team scenario of version 1.0 and do not include stage LV. They are reference only. The budget that applies to development is the $20 cap in Section 7.9.

### 7.1 What is counted

| Counted | Not counted |
|---|---|
| People on the programme, including the PM | Office space, equipment, general management above the PM |
| Infrastructure: CI, evaluation cluster, staging and pilot servers, sandbox hosts, GPUs, observability | Existing code-host and CI licences |
| Model and API usage: evaluation runs, embeddings, rerankers, agent runs during pilots | Model usage by developers outside CERAG |
| One-off costs: penetration test, legal and privacy reviews, code-signing certificates | Recruiting fees |
| A contingency of 20% | Currency and tax effects |

### 7.2 People

People are the largest cost by far. The plan distinguishes two numbers:

- **Phase effort** is the sum of the phase estimates. It is the work the plan describes.
- **Staffed capacity** is every person-week on the payroll from week 1 to general availability. It also pays for integration, bug fixing, reviews, pilot support, on-call and hiring, which no phase card counts.

The cost is staffed capacity times a loaded weekly rate. This plan uses an **illustrative rate of $4,000 per engineer-week**, about $$208,000 per year fully loaded.

| Stage | Phase effort (ew) | Illustrative cost of phase effort |
|---|---|---|
| M0 Foundations | 21 | $84,000 |
| M1 Local engine | 64 | $256,000 |
| M2 Graph and context | 59 | $236,000 |
| M3 Server and production | 51 | $204,000 |
| M4 Semantic layer | 42 | $168,000 |
| M5 Read-only release | 15 | $60,000 |
| M6 Sandbox and verification | 62 | $248,000 |
| M7 Change agent | 36 | $144,000 |
| M8 Precision and federation | 30 | $120,000 |
| M9 Certification and general availability | 26 | $104,000 |
| **Total phase effort to GA** | **406** | **$1,624,000** |

| Staffed capacity to GA | Person-weeks | Illustrative cost |
|---|---|---|
| Engineers (14 roles, joining as in Section 4.1) | 692 | $2,768,000 |
| Product and programme manager | 44 | $176,000 |
| **Total people cost to GA** | **736** | **$2,944,000** |

Phase effort is 59% of engineering capacity. The remainder pays for integration, pilot support, on-call, reviews and the 42 engineer-weeks of beyond-GA work scheduled before GA.

### 7.3 Infrastructure

| Period | What runs | Illustrative monthly cost | Illustrative months | Illustrative total |
|---|---|---|---|---|
| M0 to M2 | CI runners and caches, developer cloud, evaluation containers | $3,000 to $8,000 | 6 | $18,000 to $48,000 |
| M3 to M5 | Adds staging and pilot servers, Postgres, object storage, event streaming, observability, one or two GPUs for self-hosted models | $10,000 to $25,000 | 6 | $60,000 to $150,000 |
| M6 to M9 | Adds the microVM host fleet, the registry mirror, verification at pilot volume, the load-test environment | $20,000 to $45,000 | 4.5 | $90,000 to $202,500 |
| **Total to GA** | | | | **$168,000 to $400,500** |

The periods overlap in the schedule; the month counts above assign each month to the most expensive period running in it.

### 7.4 Model and API usage

Evaluation is the main model cost before the pilots. It follows one formula:

> cost per run = tasks × seeds × average tokens per task × blended price per token

With these illustrative assumptions (replace them with your own):

| Assumption | Value |
|---|---|
| Blended price | $6 per million tokens, input and output combined |
| Average tokens per task | T1 20,000 · T2 60,000 · T3 80,000 · T4 120,000 · T5 200,000 · T6 400,000 |
| Full private suite | 200 tasks per class, 3 seeds |

| Run type | Tokens | Illustrative cost |
|---|---|---|
| Fast subset on a change (100 T1 to T3 tasks, 1 seed) | about 6 million | about $36 per run |
| Nightly standard set (300 mixed tasks, 1 seed) | about 45 million | about $270 per night per profile |
| Weekly full suite (1,200 tasks, 3 seeds) | about 528 million | about $3,200 per profile |

Change tasks (T6) dominate, and they exist only from M7. Before M7, expect roughly **$5,000 to $15,000 per month** for evaluation. From M7 to GA, with change tasks, judges and red-team search, expect roughly **$20,000 to $45,000 per month**. Over the programme (about nine months before M7 and five after) that is about **$145,000 to $360,000**.

**Embeddings are cheap.** A 100-million-line codebase is roughly a billion tokens. At current code-embedding list prices of around $0.10 to $0.20 per million tokens, embedding it once costs on the order of $100 to $200, and incremental commits re-embed only changed chunks. Storage, serving and evaluation cost far more than embedding.

**Agent runs in production.** One change run uses roughly 400,000 to 1 million tokens ($2.40 to $6 at the assumed price), plus sandbox time (cents to tens of cents) and verification ($0.50 to $3). That is about $3 to $10 per run. **Cost per accepted change** is run cost divided by the acceptance rate: at 40% acceptance, about $8 to $25.

### 7.5 One-off costs

| Item | Phase | Illustrative cost |
|---|---|---|
| External penetration test of sandbox, credentials, tenancy and protocol | BP-50 | Obtain quotes; plan for a significant budget line, often tens of thousands of dollars |
| Legal and privacy review of model providers, trace logging and licences | BP-02, BP-29 | Internal time or external counsel |
| Code-signing certificates and notarisation | BP-12 | Small |
| Optional commercial analyser licences | BP-39 | Depends on vendor and seats |

### 7.6 Illustrative total to general availability

| Item | Low | High | Basis |
|---|---|---|---|
| People | $2,944,000 | $2,944,000 | Section 7.2 |
| Infrastructure | $168,000 | $400,500 | Section 7.3 |
| Model and API usage | $145,000 | $360,000 | Section 7.4 |
| One-off costs | $50,000 | $150,000 | Placeholder until quotes, Section 7.5 |
| Subtotal | $3,307,000 | $3,854,500 | |
| Contingency (20%) | $661,400 | $770,900 | |
| **Total to GA (rounded)** | **$3,970,000** | **$4,630,000** | |

### 7.7 Ongoing cost after general availability

- **People.** A steady-state team of about eight to ten engineers: operations and on-call, connectors and language support, evaluation refresh, security, and the "Beyond GA" phases.
- **Infrastructure** scales with indexed repositories (storage, query nodes) and with agent volume (sandbox hours). The cold tier keeps the long tail of rarely used repositories cheap.
- **Models** scale with agent runs and evaluation cadence. Track cost per accepted change as the headline efficiency number.

### 7.8 Levers that reduce cost

| Lever | Saving | Price |
|---|---|---|
| Lean plan (Section 4.4) | About half the monthly people cost | General availability about a year later |
| Keep the semantic layer off if BP-31 says so | GPU and vector-store cost | None, if the gate says it does not pay |
| Run the full evaluation suite every two weeks instead of weekly | Up to half of evaluation spend | Slower detection of regressions |
| Use prompt caching and cache-stable packs | A large share of input-token cost on repeated prefixes | None |
| Self-host embeddings and rerankers | Provider fees | GPU operation |
| Limit precise indexing to languages that need it (BP-21) | Sandbox compute | None |
| Size warm pools to measured demand | Idle microVM capacity | Slower starts at peaks |
| Defer all live model runs to one run on the finished system (BP-58) | Almost all evaluation spend before general availability | Model-only problems are found late; results are directional |
| Record and replay (BP-57) | Every repeat run after a fix | Recorder overhead and disk |
| Grade intermediate profiles by retrieval replay | One paid run per profile | Measures retrieval, not what an agent does with it |
| Local open-weight models for embeddings and reranking | Provider fees | Hosted models are not compared |

### 7.9 Development under the $20 cap

This is the budget that applies (Section 1.5).

| Item | Spend | How |
|---|---|---|
| Model and API usage before BP-58 | $0 | Scripted model, retrieval-only benchmark, local open-weight models, replay |
| Model and API usage in BP-58 | At most $18 planned, $2 margin | Smoke $1, main run $13, confirmation $4 |
| Infrastructure | $0 | Development machine, containers, the code host's free CI allowance |
| One-off costs | $0 | minisign and Sigstore signing are free; Apple notarisation and the penetration test are post-development |
| **Total** | **At most $20** | Enforced by the ledger and budget guard of BP-57 |

The ledger is the single record of spend. Any paid item not in this table needs a change to this plan first.

---

## 8. Risks, decision points and pivot criteria

### 8.1 Programme risks

| # | Risk | Likelihood | Impact | Early warning | Mitigation | Owner |
|---|---|---|---|---|---|---|
| 1 | Hiring falls behind the staffing plan | Medium | High | Open roles at W6 | Start with the lean plan's scope; hire the ML and agent roles before they are needed | PM |
| 2 | Builds of polyglot repositories cannot be reproduced | High | High | BP-35 success rate per language | Owner-written recipes for pilots; "build unavailable" mode; prefer repositories with development containers | AGT |
| 3 | The semantic layer does not beat lexical and graph retrieval | Medium | Medium | BP-31 ablations | Keep it off; the read path is not blocked | RET |
| 4 | Graph accuracy below target in dynamic languages | High | Medium | BP-21 accuracy report | `candidate` labelling; precise indexing in M8 for those languages | IDX |
| 5 | MCP or client changes break compatibility | Medium | Medium | Protocol release notes | Version negotiation; compatibility drill before each release | TL |
| 6 | Sandbox escape | Low | Critical | Escape-suite failures, canary credential hits | Layered isolation; nightly escape suite; external penetration test | SEC |
| 7 | Reviewer load from agent pull requests | High | High | Review time and queue length in BP-51 | Size and rate limits; narrower task categories | PM |
| 8 | Too few evaluation tasks | Medium | High | BP-04 task yield | Owner-written questions; synthetic tasks from BP-35 | EVL |
| 9 | Model provider changes price, terms or models | High | Medium | Provider notices | Model gateway; a qualified self-hosted option | ML |
| 10 | Scope creep from new research | High | Medium | Unplanned work in phase reviews | Flags, the ablation gate, and the "Beyond GA" bucket | TL |
| 11 | Permission synchronisation failures | Medium | Critical | Parity-suite drift, revocation latency | Fail closed for sensitive repositories; reconciliation | SEC |
| 12 | Low pilot engagement | Medium | Medium | Weekly active users in BP-34 | An engineer embedded with each pilot team | PM |
| 13 | Spend exceeds the $20 cap | Low | High | Ledger total and the estimate-to-actual ratio in the smoke run | Budget guard that refuses calls beyond the cap; per-step ceilings; a $2 margin (BP-57, BP-58) | EVL |
| 14 | Security findings arrive too late to fix | Medium | High | Scenario failures before M9 | Red-team scenarios added by every phase from M1; internal red-team exercises at the M3 and M6 gates | SEC |
| 15 | The single live run finds a fault in an early layer after everything is built | Medium | High | Offline gates that pass narrowly; a low score on the retrieval-only benchmark; tool-definition lint warnings | Offline gates at every stage; decision records in every layer; replay to localise and verify fixes at no cost; a reserved confirmation budget | TL |
| 16 | The live sample is too small to decide a gate | High | Medium | Interval width in the rehearsal's power estimate | Paired design; cheapest capable model; retrieval replay for per-layer results; subscription harnesses for more runs; report direction and effect size, and keep the gate open | EVL |
| 17 | Offline proxies pass and agents still do not benefit | Medium | High | Unused-evidence and wrong-tool issue classes in BP-58 | Tool-definition lint and the labelled tool-selection set from M1; description tuning by replay where the model's input is unchanged | TL |

### 8.2 Stage gates and pivot criteria

Under Section 1.5 a stage exits on its offline gate. Live checks are collected in BP-58, and items marked post-development are outside the cap.

| Gate | Offline gate: go when | Deferred | If the offline gate fails |
|---|---|---|---|
| M0 | Harness proved on the scripted model; at least 100 tasks mined; contract and threat model signed | BP-58: B0 baseline | Extend BP-04 by up to two weeks; later stages do not start without the task set |
| M1 | Search beats the ripgrep keyword baseline on the retrieval-only benchmark; router accuracy at least 0.90 held out | BP-58: B1 beats B0 with agents; tool selection at least 0.90 | Stop and investigate ranking, routing and output size before M2 |
| M2 | Graph accuracy met for six Tier 1 languages; context packs meet recall and precision targets against gold context | BP-58: answer quality on T2 and T3 | Label weak languages `candidate` and schedule them for M8; revise expansion rules |
| M3 | Freshness held through a 48-hour local soak; zero permission leaks; rollback drill passed | Post-development: two weeks in hosted staging | Serve repositories in local or hybrid mode only |
| M4 | Ablation decisions recorded on retrieval-only metrics; self-hosted model qualified | BP-58: end-to-end check of the chosen profile. Post-development: hosted-model bake-off | Keep the semantic layer off; the full profile is B2 plus context packs |
| M5 | Shadow replay on historical pull requests meets recall with 100% citation validity | Post-development: release-stage gates 1 to 2 and 2 to 3 | Fix retrieval or freshness, then repeat the replay |
| M6 | Verifier catch rates, tamper detection and false-block rate met on merged pull requests; zero sandbox escapes | BP-58: judge precision | No change-agent code merges |
| M7 | Orchestrator, write tools, proposer and policy engine pass on scripted blueprints and cassettes | BP-58: reference agent beats shell-only at equal or lower cost, on a small sample | Fix the failing component; the reference agent stays off |
| M8 | Precise layer attaches for at least 90% of projects with a validated build in chosen languages | Post-development: ranker trained on real traces | Keep syntactic tiers |
| M9 | Every red-team scenario passes as a containment test; drills pass on the local stack | Post-development: penetration test, write pilot, release-stage gates 3 to 4 and 4 to 5 | No post-development write pilot until fixed |
| LV | Rehearsal fully explainable; ledger at most $20; every failed live run attributed; every fix verified by replay | — | Do not start the live run; fix the recorder first |

### 8.3 Decision calendar

| Decision (from `requirement.md` Section 22) | Needed by | Recorded in |
|---|---|---|
| D1 deployment target, D2 language, D3 lexical engine, D4 code hosts, D11 tenancy, D12 pilot repositories, D13 trace policy, D14 licence of CERAG, D20 minimum MCP revision | W3 | BP-02 |
| D15 confirmation of budgets | W14 | BP-13 |
| D5 Tier 1 languages and precise-indexing order | W15 for Tier 1; W26 for precise order | BP-08, BP-21 |
| D10 scale target at GA, D16 native Windows | W17 | BP-22 |
| D6 external model processing | W25 | BP-29 |
| D8 server sandbox technology | W29 | BP-37 |
| D7 vector store | W30 | BP-30 |
| D17 frontier trial order, D18 code-mode languages | W33 | BP-32 |
| D19 who may write memory notes | W37 | BP-34 |
| D9 reference agent scope | W40 | BP-42 |
| D21 maximum autonomy at GA | W53 | BP-51 |

---

## 9. Requirements traceability

Every one of the 672 requirements in `requirement.md` version 0.2 is implemented by at least one phase. The build script that produced this document checks this mechanically. The table shows which phases implement each requirement area. The full mapping, requirement by requirement, is the "Requirements covered" line of each phase card.

| Area | Requirements | Covered | Phases |
|---|---|---|---|
| CON Engineering contract | 28 | 28 | [BP-01](#bp-01), [BP-02](#bp-02), [BP-03](#bp-03), [BP-17](#bp-17), [BP-27](#bp-27), [BP-39](#bp-39) |
| ING Ingestion | 59 | 59 | [BP-06](#bp-06), [BP-07](#bp-07), [BP-08](#bp-08), [BP-09](#bp-09), [BP-10](#bp-10), [BP-16](#bp-16), [BP-17](#bp-17), [BP-18](#bp-18), [BP-19](#bp-19), [BP-23](#bp-23), [BP-24](#bp-24), [BP-34](#bp-34), [BP-35](#bp-35), [BP-47](#bp-47), [BP-53](#bp-53) |
| GRA Code graph | 53 | 53 | [BP-14](#bp-14), [BP-15](#bp-15), [BP-16](#bp-16), [BP-17](#bp-17), [BP-18](#bp-18), [BP-21](#bp-21), [BP-26](#bp-26), [BP-46](#bp-46), [BP-47](#bp-47), [BP-54](#bp-54) |
| RET Retrieval | 41 | 41 | [BP-04](#bp-04), [BP-09](#bp-09), [BP-13](#bp-13), [BP-24](#bp-24), [BP-28](#bp-28), [BP-29](#bp-29), [BP-30](#bp-30), [BP-31](#bp-31), [BP-32](#bp-32), [BP-48](#bp-48), [BP-56](#bp-56), [BP-58](#bp-58) |
| TOOL Tools and protocol | 46 | 46 | [BP-11](#bp-11), [BP-13](#bp-13), [BP-15](#bp-15), [BP-24](#bp-24), [BP-30](#bp-30), [BP-32](#bp-32), [BP-42](#bp-42), [BP-56](#bp-56), [BP-58](#bp-58) |
| CTX Context assembly | 45 | 45 | [BP-19](#bp-19), [BP-20](#bp-20), [BP-32](#bp-32), [BP-34](#bp-34), [BP-56](#bp-56) |
| CHG Change agent | 71 | 71 | [BP-29](#bp-29), [BP-35](#bp-35), [BP-36](#bp-36), [BP-37](#bp-37), [BP-42](#bp-42), [BP-43](#bp-43), [BP-44](#bp-44), [BP-45](#bp-45), [BP-56](#bp-56) |
| VER Verification | 71 | 71 | [BP-38](#bp-38), [BP-39](#bp-39), [BP-40](#bp-40), [BP-56](#bp-56) |
| INC Incremental production | 55 | 55 | [BP-06](#bp-06), [BP-10](#bp-10), [BP-11](#bp-11), [BP-14](#bp-14), [BP-22](#bp-22), [BP-23](#bp-23), [BP-24](#bp-24), [BP-25](#bp-25), [BP-26](#bp-26), [BP-29](#bp-29), [BP-46](#bp-46), [BP-48](#bp-48), [BP-52](#bp-52), [BP-53](#bp-53), [BP-56](#bp-56) |
| EVAL Evaluation and red team | 60 | 60 | [BP-04](#bp-04), [BP-13](#bp-13), [BP-21](#bp-21), [BP-24](#bp-24), [BP-32](#bp-32), [BP-34](#bp-34), [BP-35](#bp-35), [BP-37](#bp-37), [BP-40](#bp-40), [BP-41](#bp-41), [BP-42](#bp-42), [BP-44](#bp-44), [BP-48](#bp-48), [BP-49](#bp-49), [BP-57](#bp-57), [BP-58](#bp-58) |
| REL Release | 35 | 35 | [BP-29](#bp-29), [BP-33](#bp-33), [BP-34](#bp-34), [BP-41](#bp-41), [BP-50](#bp-50), [BP-51](#bp-51), [BP-52](#bp-52) |
| SEC Security | 68 | 68 | [BP-01](#bp-01), [BP-03](#bp-03), [BP-07](#bp-07), [BP-08](#bp-08), [BP-09](#bp-09), [BP-11](#bp-11), [BP-12](#bp-12), [BP-15](#bp-15), [BP-22](#bp-22), [BP-23](#bp-23), [BP-24](#bp-24), [BP-26](#bp-26), [BP-29](#bp-29), [BP-30](#bp-30), [BP-32](#bp-32), [BP-34](#bp-34), [BP-36](#bp-36), [BP-37](#bp-37), [BP-40](#bp-40), [BP-41](#bp-41), [BP-43](#bp-43), [BP-45](#bp-45), [BP-48](#bp-48), [BP-55](#bp-55) |
| NFR Non-functional | 40 | 40 | [BP-01](#bp-01), [BP-02](#bp-02), [BP-05](#bp-05), [BP-11](#bp-11), [BP-12](#bp-12), [BP-22](#bp-22), [BP-23](#bp-23), [BP-25](#bp-25), [BP-26](#bp-26), [BP-27](#bp-27), [BP-29](#bp-29), [BP-30](#bp-30), [BP-32](#bp-32), [BP-50](#bp-50), [BP-51](#bp-51), [BP-55](#bp-55), [BP-57](#bp-57) |
| **Total** | **672** | **672** | |

---

## 10. Appendices

### Appendix A — Pilot repository checklist

Choose three repositories that together satisfy all of the following.

- [ ] Different sizes: at least one class S and one class M repository, and one class L monorepo if possible.
- [ ] At least four Tier 1 languages across the three.
- [ ] Working CI with tests that pass on the default branch.
- [ ] An active history: merged pull requests with linked issues and test changes, enough to mine at least 35 tasks per repository.
- [ ] A named owner who will label evaluation tasks, review classification samples and join the pilots.
- [ ] Buildable in a container, or with a development-container definition.
- [ ] A clear external-processing policy (none, embeddings only, or inference allowed).
- [ ] At least one monorepo with several projects, to test boundaries.
- [ ] No regulatory constraint that would prevent trace logging under the policy decided in D13.

Under the cap in Section 1.5, the three repositories are public ones pinned by commit, so they cost nothing to use and their run bundles can be kept. The owner role is then the person labelling tasks, and the external-processing policy is `inference-allowed`.

### Appendix B — Phase card template

```markdown
#### BP-nn · Title

| Stage | Track | Weeks | Effort | Team | Depends on | Unblocks |
|---|---|---|---|---|---|---|

**What this phase is for.**
**What it fixes.**
**What it costs.** Effort · Run cost · Ongoing cost · Trade-offs · Main risk and fallback
**Deliverables.**
**Design details.**
**Work breakdown.** | Task | Work | Estimate (ew) |
**Tests and evidence.**
**Exit criteria.**
**Requirements covered.**
```

### Appendix C — Glossary of plan terms

| Term | Meaning |
|---|---|
| Ablation gate | The rule that a retrieval layer or frontier technique ships only after a measured gain on the private evaluation set (`RET-040`) |
| Attestation | A signed statement binding a verification verdict to an exact patch |
| Blueprint | A run definition that mixes fixed, deterministic steps with agent steps |
| Cassette | The recorded tool and model exchanges of a run, keyed by request hash, from which the run can be replayed |
| Effective-context ceiling | The amount of context a model can use without measurable loss, calibrated by the context-rot test |
| Flight recorder | The logs, metrics, traces, decision records and cassettes that every run writes into its run bundle (BP-57) |
| Generation | An immutable manifest describing a complete index for one commit |
| Offline gate | A stage gate that is met with no paid model call and no paid service (Section 1.5) |
| Overlay | A small generation listing only paths changed relative to a base generation |
| Precision tier | The reliability label on a graph edge: `exact`, `resolved`, `candidate` or `inferred` |
| Replay | Re-running a recorded run against the current build, with tools re-executed and the model served from the cassette |
| Retrieval-only benchmark | Queries from mined tasks graded against gold files and symbols, with no model in the loop |
| Run bundle | The self-contained record of one run: manifest, events, spans, metrics, decisions, cassette, ledger and issues |
| Scripted model | A deterministic stand-in for a model that plays a fixed sequence of tool calls and answers |
| Snapshot commit | A commit recording a working-tree state under a private ref, never pushed |
| Staffed capacity | All person-weeks on the payroll, including time not counted in phase estimates |
| Trust class | The label recording where content came from and how much review it has had |
| Warm pool | Pre-restored microVMs kept ready so that runs start quickly |
