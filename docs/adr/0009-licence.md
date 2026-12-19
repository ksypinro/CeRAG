# 0009. Licence of CERAG

- **Status:** Accepted
- **Date:** 2026-11-13 (proposed), 2026-12-19 (accepted)
- **Decision:** D14 in `requirement.md` Section 22
- **Owners:** Project owner

## Context

The licence decides dependency choices (CON-043), whether the repository can be public, and whether artefacts can be signed through public transparency logs without revealing a private project.

## Options

| Option | Pros | Cons |
|---|---|---|
| Proprietary | Full control | No outside contributions |
| Open core | Community plus commercial features | Boundary must be designed |
| Open source (Apache-2.0 or MIT) | Adoption, outside contributions | No licence-based revenue |

## Decision

Open source under the MIT License (`LICENSE` at the repository root). The workspace licence in `Cargo.toml` is `MIT`.

## Consequences

- Outside contributions are accepted under the same licence (inbound equals outbound), as `CONTRIBUTING.md` states; no contributor licence agreement is required.
- Dependencies must stay compatible with MIT distribution: `deny.toml` keeps allowing permissive licences only, with copyleft licences banned.
- The repository can be made public, and release artefacts can be signed through public transparency logs.
- Crates are still not published to crates.io (`publish = false`); that is a separate decision.
