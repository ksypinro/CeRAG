# 0006. Tenancy: single organisation first, multi-tenant isolation designed in

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** D11 in `requirement.md` Section 22
- **Owners:** Security lead
- **Review date:** M3 gate

## Context

Tenancy decides how strictly data is separated. Retrofitting tenant isolation is a rewrite.

## Options

| Option | Pros | Cons |
|---|---|---|
| Single organisation, isolation designed in | Simple to operate; no rewrite later | Some unused structure early |
| Multi-tenant service now | Ready for a managed offering | Large security and operations scope before value is proven |
| Single organisation, no isolation | Least work | Rewrite if CERAG becomes a service |

## Decision

Ship for one self-hosted organisation first. Every stored record still carries a tenant ID, each tenant gets its own index namespace and encryption key, and tenants are selected by namespace, never by a filter.

## Consequences

Tenant IDs appear in schemas from BP-06 onward. Physical separation is implemented in BP-22 and BP-24. Accepted by default under the BP-02 rule: a blocking decision not made within the phase takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.
