# CeRAG

CodebaseEngineeringRAG (CERAG): repository-scale retrieval and safe code changes for any coding agent.

This repository starts with the design documents. Implementation follows the build phases in the plan, one pull request per phase.

| Document | What it is |
|---|---|
| [`requirement.md`](requirement.md) | Requirements specification, version 0.2 (672 numbered requirements) |
| [`implementation-plan.md`](implementation-plan.md) | Implementation plan: 51 build phases to general availability, plus 5 beyond it |
| [`requirement-book.html`](requirement-book.html) | Design book explaining each decision; open it in a browser |

## Workflow

1. Branch from `main` for one build phase, for example `phase/bp-01-bootstrap`.
2. Implement the phase until its exit criteria in `implementation-plan.md` are met.
3. Open a pull request, review, and merge into `main`.
4. Update local `main` and start the next phase.
