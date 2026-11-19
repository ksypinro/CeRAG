# The read-only pilot (REL-003, BP-34)

**What it is.** At least 20 developers use CERAG's read tools in their own agents for at least four weeks, by opt-in. It is release stage 2. Under the development budget it runs after development (implementation plan, Section 1.5). BP-34 builds what it needs, and rehearses what can be rehearsed on fixtures.

## Onboarding (per developer)

1. **Read the transparency notice** (`transparency-notice.md`) and opt in.
2. **Install CERAG** and index the repository: `scripts/install.sh`, then `cerag index`.
3. **Connect your agent:** `cerag mcp --profile full`. Use `core` for agents with a small context, or `progressive` to load the core tools and find the rest (TOOL-062).
4. **Capture (optional).** The repository's owner turns capture on: `cerag capture enable --by NAME`. Point your agent's hooks at `cerag capture event` for the files it edits.
5. **Long sessions.** Before clearing earlier tool results, compact with `context_pack` and its `state` argument (CTX-071). The state pack rechecks every citation and flags the ones whose file changed.

## During the pilot

- **Dashboard (REL-046).** The `cerag-operations` Grafana dashboard (`deploy/observability/`) carries the live read-path measures:
  - Quality proxies: empty-result rate, stale-answer rate and citation validity;
  - Efficiency: tool tokens per successful task;
  - Freshness and the objectives.
- **Weekly report (REL-046, EVAL-062).** Built from captured sessions and agent run bundles:
  - shadow replay of the week's sessions: `cerag shadow replay`;
  - explored against used, and the read-path outcomes (CTX-052, REL-043): `python -m cerag_eval utilisation --runs DIR`;
  - a sample of failures for review, with attribution: `python -m cerag_eval review`.

  Each recurring failure mode becomes a regression task.
- **Controlled comparison** (`analysis-plan.md`): each developer alternates days with and without CERAG tools.
- **Feedback.** Satisfaction is collected in the pilot channel, and is not a gate (REL-044).

## Repository context

These features are off by default. Each needs a decision per repository.

- **Memory notes** (CTX-073, SEC-088), managed with `cerag notes`:
  - written by authorised people (`CERAG_NOTE_AUTHORS`) or by the control plane from verified outcomes;
  - reviewed by a second person;
  - expired when their evidence changes;
  - served in context packs only when the `memory_notes` layer is on.
- **Agent context files** (ING-097, SEC-012, CTX-074), listed with `cerag context-files`. They load for change tasks only, when the policy in `$CERAG_HOME/context-files.json` allows them:
  - from a protected ref;
  - from an allow-listed path;
  - with no Unicode hazard;
  - within the size limit;
  - after a passing ablation.

The ablation that decides both (EVAL-082) is in `analysis-plan.md`.

## The gate (stage 2 to 3)

`docs/eval/bp34/gate.md`.
