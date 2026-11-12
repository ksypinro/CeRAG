# Pilot repositories

Decision D12. Three pilot repositories drive evaluation (BP-04), classification samples (BP-07), the read-only pilot (BP-34) and the write pilot (BP-51). Choose them with the checklist below (implementation plan, Appendix A).

## Chosen repositories

| Repository | Size class | Languages | Monorepo | Owner | External processing | Confirmed |
|---|---|---|---|---|---|---|
| | | | | | | |
| | | | | | | |
| | | | | | | |

## Checklist

- [ ] Different sizes: at least one class S and one class M, and one class L monorepo if possible.
- [ ] At least four Tier 1 languages across the three.
- [ ] Working CI with tests that pass on the default branch.
- [ ] Merged pull requests with linked issues and test changes, enough for at least 35 tasks per repository.
- [ ] A named owner who will label evaluation tasks, review classification samples and join the pilots.
- [ ] Buildable in a container, or with a development-container definition.
- [ ] A clear external-processing policy: `none`, `embeddings-only` or `inference-allowed`.
- [ ] At least one monorepo with several projects.
- [ ] No regulatory constraint that would prevent trace logging under the policy in ADR 0008.

Each pilot repository gets a `.cerag.yaml` that passes `cerag config check`.
