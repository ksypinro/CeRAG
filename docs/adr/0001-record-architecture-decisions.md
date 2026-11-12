# 0001. Record architecture decisions

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** none
- **Owners:** tech lead
- **Review date:** at the M1 gate

## Context

The implementation plan leaves many choices open until a phase reaches them, and `requirement.md`
lists 21 open decisions. Without a written record, the reasoning behind a choice is lost and revisiting
it becomes expensive.

## Options

| Option | Pros | Cons |
|---|---|---|
| Lightweight records in the repository | Versioned with the code, reviewed in pull requests | Needs discipline |
| A wiki | Easy to edit | Drifts from the code, no review |
| No records | No effort | Decisions are re-argued |

## Decision

Keep architecture decision records in `docs/adr/`, numbered, using `0000-template.md`, reviewed in
pull requests.

## Consequences

Every phase that makes a choice from Section 5.3 of the plan adds a record before its interface is
frozen. Superseded records stay in place with a pointer to their replacement.
