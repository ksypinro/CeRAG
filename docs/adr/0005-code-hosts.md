# 0005. Code hosts at first release: GitHub and GitLab

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** D4 in `requirement.md` Section 22
- **Owners:** Platform lead
- **Review date:** M3 gate

## Context

Connectors are needed for webhooks, permissions, pull requests and issues (BP-23, BP-24).

## Options

| Option | Pros | Cons |
|---|---|---|
| GitHub and GitLab | Covers most pilots; both have mature APIs and webhooks | Two connectors to maintain |
| GitHub only | Least work | Excludes GitLab users |
| Add Bitbucket and Gerrit now | Wider reach | More scope before the core is proven |

## Decision

Support GitHub and GitLab at first release behind the `Connector` trait. Bitbucket and Gerrit follow at P1.

## Consequences

The connector trait (implementation plan Section 5.2) must not assume GitHub-specific concepts. Accepted by default under the BP-02 rule: a blocking decision not made within the phase takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.
