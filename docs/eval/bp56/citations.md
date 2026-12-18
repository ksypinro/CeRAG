# Native citation formats (CTX-078)

**Decision: ENABLE as an opt-in output (`native: "anthropic"` on `context_pack`, `cerag context --native
anthropic`).** It is additive: the text pack is unchanged, and packs without the argument are byte-identical
to BP-55. Anthropic's Messages API is the only provider with a native mechanism for citing content the client
supplies, so it is the only adapter. Other providers keep the text formats, whose citations are already
`path:start-end@commit`.

## Format

Each pack item becomes one `search_result` content block, in pack order:

```json
{"type": "search_result",
 "source": "app/service.py@3eb3375",
 "title": "app/service.py",
 "content": [{"type": "text", "text": "…lines 1 to 8…"}, {"type": "text", "text": "…lines 9 to 13…"}],
 "citations": {"enabled": true}}
```

- **`source`.** The item's CeRAG citation, which `open` accepts as it is.
- **Exact text blocks.** Items shown in full are split into text blocks of 8 lines. A whole file counts as
  starting at line 1.
- **Single blocks.** Signature, elided and name-only items are one block. A name-only item's block names it
  ("file pricing.py (listed by name; open … for its text)"), because the API refuses empty text blocks.
- **No citations on text blocks.** From API version 2026-10-21 a `user` turn may not carry them.
- **`lines`.** The result also carries `lines`, each block's first and last line. A model's
  `search_result_location` citation (`search_result_index`, `start_block_index`, `end_block_index`, which is
  exclusive, and `cited_text`) resolves through `cerag_context::native::resolve` to:
  - exact lines (`app/service.py:9-13@3eb3375`) for split items;
  - the item's own citation for single-block items;
  - `grounded`: whether `cited_text` occurs in the cited blocks, with whitespace collapsed.

## Evidence

- **Unit test** (`native.rs`):
  - a 20-line item gives blocks for lines 10–17, 18–25 and 26–29;
  - a citation of blocks 1..3 resolves to lines 18–29 and is grounded;
  - made-up text is not grounded;
  - other citation types, out-of-range indexes and empty ranges are refused;
  - the map survives a JSON round trip (`to_value` and `from_value`).
- **Tool test** (`context_tools.rs`) on the BP-19 fixture repository:
  - there is one block per included item;
  - every whole-result citation resolves and is grounded;
  - for each split item, the resolved lines read from the repository equal the blocks' text;
  - a citation of the second block starts 8 lines further down;
  - `native: "gemini"` is refused.
- **No model was called.** The format follows Anthropic's documented `search_result` block and
  `search_result_location` citation. Whether a model cites at block granularity in practice, and how often its
  `cited_text` is grounded, is the next measurement. It needs an Anthropic API budget this phase did not have.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
