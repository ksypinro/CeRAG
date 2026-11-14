# 0017. The link step: syntactic resolution with tiers, memoised queries with early cutoff

- **Status:** Accepted
- **Date:** 2026-11-14
- **Decision:** implementation plan BP-14 (link step and syntactic graph)
- **Owners:** Index
- **Review date:** BP-21 (graph accuracy on the pilot repositories), BP-45 (precise indexers)

## Context

BP-08 extracts facts per file: outline, occurrences with roles, imports, scopes. The graph needs those
references resolved across files, with every edge labelled by how certain it is (GRA-010), and it must
stay incremental: a commit or a save may re-resolve only what it affects (INC-011, INC-092). There is
no mutable global graph (GRA-005).

## Decision

1. **Facts carry member qualifiers.** Facts version 2 records, for a name in member position, what it is
   accessed on (`self`, `os.path`, `Store`). Resolution needs that, and it is cheap in the parser.
2. **Per-file summaries.** What other files can see of a file (symbols, imports, declared supertypes),
   with an *interface hash* per symbol (kind, qualified name, normalised signature, visibility,
   supertypes) and a separate *body hash*. Cached by facts key.
3. **Resolution through recorded queries.** A file is resolved against the symbol table only through
   queries (`Name`, `Top`, `Members`, `Module`, …) that record a hash of their answers: keys and
   interface hashes. The result is cached with its queries. It is reused while the file's facts are
   unchanged and every query still gives the same answer. This is INC-092's demand-driven
   memoisation with early cutoff, so INC-011 is not a separate rule: a body-only edit changes no
   interface hash, so no other file's queries change.
4. **Tiers by evidence, not by heuristics.**
   - **`resolved`:** an import, a scope, a module rule or a qualifier makes the answer unique.
   - **`candidate`:** several answers, a global name match, or dynamic dispatch (overrides of a method
     called through `self`, members of a receiver of unknown type).
   - **Unresolved call sites** are kept with their name and reason.
   - **`exact`** is reserved for precise indexers.
5. **Columnar link table per generation**, edges sorted by source with a reverse index by destination;
   bounded traversal on top.
6. **The graph is part of every generation and overlay.** Overlays re-link through the cache, so a save
   re-resolves the saved file and the files whose queries it changed.

## Alternatives considered

- **Hand-written invalidation** (re-link importers of a changed file): misses indirect dependencies
  (re-exports, wildcard imports, class hierarchies) and over-invalidates on body edits.
- **A persistent mutable graph database**: violates GRA-005 and makes rollback and overlays harder.
- **Precise indexers first**: they need builds; BP-14 is the syntactic tier that works everywhere, and
  precise edges arrive as `exact` (BP-45) on top.

## Consequences

- A link reads every file's summary and checks every cached file's queries. That cost is proportional to
  the repository, not the change, but it is cheap compared with resolution. The measurements are in
  `docs/graph.md`.
- The hierarchy pass runs over every type with declared supertypes on each link (it is header-only).
- Syntax cannot follow types through variables. Calls on a receiver of unknown type are `candidate`
  sets, bounded at 20, by design.
