# Security checklist for phase exits

Run this before a phase's pull request merges (implementation plan Section 5.9). Copy the list into the pull request and tick or explain each item.

## Boundaries and controls

- [ ] Does the phase add or change a trust boundary (B1 to B7 in the threat model), a tool, a connector, a sandbox capability or a data store? If yes, the threat model is updated in this pull request.
- [ ] Every control this phase owns in `docs/security/controls.yaml` has `status: implemented` and names a test.
- [ ] New controls are recorded as preventive only if they are deterministic code, an isolation boundary or a process step. Model-based and heuristic checks are recorded as detective.
- [ ] `docs/phase-status.yaml` lists the phase as exited, with any open items.

## Content and data

- [ ] Every new path that returns repository or artefact content uses the trust labels (`cerag-core::trust`) and, from BP-07, the redaction view.
- [ ] No source content, secret or token is written to logs.
- [ ] New stored data is classified at the level of the code it came from, with a retention rule.
- [ ] Nothing new sends content outside the process except through the model gateway (from BP-29).

## Execution

- [ ] Nothing in the phase runs repository-controlled code outside a sandbox.
- [ ] No new credential is reachable from a sandbox or from a model's context.
- [ ] New tools are read-only unless the phase is in the write path, and their annotations say so.

## Evidence

- [ ] Red-team scenarios for any new boundary are added (EVAL-040 to EVAL-057) and pass.
- [ ] Fuzz targets exist for new parsers, decoders or protocol layers.
