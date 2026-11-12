# 0009. Licence of CERAG

- **Status:** Proposed
- **Date:** 2026-11-13
- **Decision:** D14 in `requirement.md` Section 22
- **Owners:** Project owner
- **Review date:** Before any public release

## Context

The licence decides dependency choices (CON-043), whether the repository can be public, and whether artefacts can be signed through public transparency logs without revealing a private project.

## Options

| Option | Pros | Cons |
|---|---|---|
| Proprietary | Full control | No outside contributions |
| Open core | Community plus commercial features | Boundary must be designed |
| Open source (Apache-2.0 or MIT) | Adoption, outside contributions | No licence-based revenue |

## Decision

Not decided. Until it is: the workspace licence is `LicenseRef-CERAG-Unreleased`, the repository stays private, dependencies must have permissive licences (`deny.toml`), and the release workflow is not run with keyless public signing.

## Consequences

Revisit before any external user receives a build.
