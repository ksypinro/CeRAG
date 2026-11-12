# 0010. MCP revisions: 2026-07-28 target, 2025-11-25 minimum

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** D20 in `requirement.md` Section 22
- **Owners:** Tech lead
- **Review date:** Each protocol revision

## Context

MCP revision 2026-07-28 made the protocol stateless and changed handshakes; many clients still speak 2025-11-25.

## Options

| Option | Pros | Cons |
|---|---|---|
| Target 2026-07-28, support 2025-11-25 | Current protocol, still works with older clients | Two code paths during the deprecation window |
| 2026-07-28 only | One code path | Breaks older clients |
| 2025-11-25 only | Widest client support today | Builds on deprecated features |

## Decision

Implement 2026-07-28 and negotiate down to 2025-11-25. Drop 2025-11-25 when its deprecation window ends and pilot clients have moved.

## Consequences

BP-11 implements both; REL-066 drills compatibility before each release. Accepted by default under the BP-02 rule: a blocking decision not made within the phase takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.
