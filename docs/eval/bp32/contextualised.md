# Contextualised chunk embeddings (RET-063)

**Decision: not run.**

## Why

Document-aware chunk embeddings embed each chunk with the rest of its document in view. Examples are voyage-context-3, and late chunking with a long-context model.

None of the embedding models OpenRouter listed on 2026-11-17 offers a contextualised endpoint. Late chunking needs token-level output from a long-context model run locally, which means downloads.

CERAG's current approach is the deterministic situating header (RET-032, BP-28). It is already in every embedded chunk, so the question is whether a learned context beats it.

## What the trial would compare

On the repository-level set:
- contextualised embeddings against qwen3-embedding-4b over chunks with the header;
- and the same model over chunks without the header.

It would report quality, the cost of embedding a whole document per chunk, and whether chunk overlap is still needed.

The without-header comparison needs no new model. It costs about $0.13 to embed the set once more, but it was not run because BP-32 was offline only.

## Review

- Reviewer: _(to be signed)_
