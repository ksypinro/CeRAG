# languages

One directory per language: the language registry, query packs and line patterns (BP-08). `cerag-parse`
embeds this directory at build time; adding a pattern-based language needs only a directory here and tests,
and adding a grammar-based one also needs its grammar crate (ING-009). See `docs/parsing.md`.

| File | What |
|---|---|
| `language.yaml` | Name, tier, extensions, file names, shebangs, modelines; for grammar languages the grammar, identifier and string node kinds, body kinds, qualified-name separator, visibility rule and docstrings; for pattern languages the `patterns` and `imports` regexes |
| `tags.scm` | Definitions (`@definition.<kind>` with `@name`) and references (`@reference.call`, `@reference.impl`, `@reference.type` with `@name`) |
| `imports.scm` | Imports and exports (`@import` with `@import.source`, `@import.name`, `@import.alias`, `@import.wildcard`, `@import.reexport`) |
| `locals.scm` | Local bindings (`@local.definition`) and extra scopes (`@local.scope`) for intra-file definition-use |

The query packs are written for CERAG, consulting the `tags.scm` files shipped with the MIT-licensed
tree-sitter grammars for node names. Each language's extractor version is a hash of its files and its
grammar crate version, so changing one language invalidates only that language's fact segments (ING-026).
