# Pre-registered analysis plan: the read-only pilot (BP-34)

This plan is written before any pilot data exists, so that the analysis cannot be fitted to the data.

**Status.** Registered on 2026-11-19, in BP-34. It is to be signed by a reviewer before the pilot starts. Changes after the pilot starts are listed at the end, with their date and reason.

## 1. Controlled comparison: the same agents with and without CERAG (REL-003)

- **Design.**
  - **Pairing.** Each pilot developer is their own control: they alternate days with CERAG's tools (profile B4: dense retrieval and reranking, the shipped profile) and without them (their agent's own tools only, B0).
  - **Order.** The order is set by a seeded draw per developer (seed: the developer's pilot id).
  - **Exclusions.** Days with fewer than three agent tasks are excluded from both arms.
- **Population.** At least 20 developers for at least 4 weeks: about 10 days per arm per developer.
- **Primary outcome.** Task success, as the developer marks it at the end of each task (success, partial, failure), on T1 to T5 tasks. Read-only: no change tasks.
- **Secondary outcomes:**
  - tokens per task;
  - time to first useful result;
  - files opened that the task did not need (context precision);
  - stale answers.
- **Analysis.**
  - **Method.** Mixed-effects logistic regression of success on the arm, with a random intercept per developer and task class as a fixed effect.
  - **Reporting.** The arm effect with a 95% interval, and the minimum detectable effect at 80% power.
  - **Secondary outcomes** use paired differences per developer, with bootstrap intervals over developers.
- **Decision.** CERAG helps if the interval of the arm effect on success lies above zero, or if success is no worse (the lower bound above −5 points) and tokens per task fall. Anything else is reported as inconclusive, never as a win.
- **Stopping.** No interim looks at outcomes. Only a safety stop: a security incident, or a stale-answer rate above 1% for a week.

## 2. Repository question answering under three conditions (EVAL-073)

**Set.** The T2 set of each pilot repository.

**Conditions:**
- **(a) No repository access.** Profile `QA-none`: no tools, nothing from the repository in the prompt.
- **(b) Code only.** CERAG's tools with documentation excluded (`exclude: ["docs"]`).
- **(c) Code and documentation.** Profile B4.

**What it separates.**
- **(b − a)** is what retrieval of code adds over the model's memory.
- **(c − b)** is what documentation adds.
- A question answered in (a) as well as in (c) measures memory, not CERAG.

**Analysis.** Paired by question, with a bootstrap over questions using three seeds.

## 3. Context-file and memory-note ablation (EVAL-082)

For each repository with an agent context file or memory notes, its change tasks are run under four arms:
- without either;
- with context files only;
- with memory notes only;
- with both.

**Analysis.** Success and cost per task, paired by task.

**Rule (CTX-073, CTX-074).** An arm is "no cost-adjusted harm" when:
- success is not significantly lower;
- the lower bound is above −5 points;
- cost per successful task is not above the baseline arm's by more than 10%.

Only then may the repository's policy load the file (`ablation_passed` in `context-files.json`), or the `memory_notes` layer be turned on for it.

## 4. Pack utilisation (CTX-052)

From run bundles: the share of context-pack items cited, opened in full, or edited, per expansion rule and per category (`python -m cerag_eval utilisation`).

A rule whose items are used less than 10% of the time, over at least 200 items, is proposed for retuning in BP-19's rule data. The proposal is evaluated like any other change.

## 5. What is reported every week (REL-046, EVAL-062)

- The dashboard's read-path measures.
- Shadow replay of captured sessions.
- Utilisation.
- A sample of 10 failures per profile, with attribution.

Recurring failure modes become regression tasks.

## Changes after registration

None yet.
