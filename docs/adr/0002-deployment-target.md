# 0002. Deployment target: local first, server second

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** D1 in `requirement.md` Section 22
- **Owners:** Tech lead
- **Review date:** M1 gate

## Context

CERAG must serve coding agents, which mostly run on developer machines against uncommitted code, and must also serve fleets of repositories. A server-only design is blind to the working tree and adds a network hop to every search; a local-only design has no shared index or fleet-wide queries.

## Options

| Option | Pros | Cons |
|---|---|---|
| Local first (M1), team server at M3 | Serves where agents run today; sees uncommitted code; no code leaves the machine | Server features arrive later |
| Server first | Central operations, shared index from day one | Blind to working trees; slower hot path; code leaves machines |
| Both at once | Everything early | Doubles M1 scope |

## Decision

Build the local daemon first (M1) and the team server in M3, with identical segment formats and tool contracts so the two modes can later combine (hybrid mode, BP-48).

## Consequences

Storage formats must work embedded (SQLite, local files) and on object storage. Server-only concerns (permission mirroring, tenancy) are designed now but implemented in M3. Accepted by default under the BP-02 rule: a blocking decision not made within the phase takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.
