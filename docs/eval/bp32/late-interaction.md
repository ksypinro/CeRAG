# Late-interaction retrieval (RET-062)

**Decision: not run.**

## Why

A multi-vector retriever (ColBERT-style) embeds every token, then scores query and document by the best match per query token. It needs a model that returns token-level vectors.

None of the embedding models OpenRouter listed on 2026-11-17 does that: each returns one vector per input. Running an open late-interaction model locally (ColBERTv2, jina-colbert, answerai-colbert-small) means downloading its weights and a runtime. In BP-31 the project owner chose hosted models over downloads.

## What the trial would compare

Against the single-vector dense index (qwen3-embedding-4b, BP-31), on the repository-level set and on CoSQA:
- quality, at equal storage, with token vectors compressed (residual or binary) to match the single-vector index's bytes per chunk;
- in local mode, combined with a regular-expression prefilter.

## What to do

- Decide whether to download one small late-interaction model (about 130 MB) with a runtime.
- Or keep the trial for when a hosted multi-vector endpoint exists.

## Review

- Reviewer: _(to be signed)_
