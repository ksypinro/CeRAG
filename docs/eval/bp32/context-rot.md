# Context-rot test (EVAL-078)

**Decision: the harness is built; the test was not run. The effective-context ceilings (CON-070) are not calibrated.** BP-32 called no chat model.

## What was built (`cerag_eval.context_rot`)

- **The task.**
  - **Query:** a query from the repository-level set, the function's doc comment, removed from the code.
  - **Context:** numbered excerpts of 40 lines from the same repository: the gold function and distractor functions. The most similar distractors come first; they share the most words with the query.
  - **Answer:** the model names the excerpt the query describes.
- **The position.** The gold excerpt's slot is drawn by a seeded hash per query and size, so it moves through the context.
- **Sizes:** 2,000, 8,000, 32,000 and 128,000 tokens, at three characters a token.
- **The curve:** success per size, with a Wilson interval.
- **The ceiling:** the largest size before success first falls below 90% of the success at the smallest size.
- **The chart:** `context_rot.svg`.
- **Tests:** a scripted model that fails beyond a known length produces the expected curve and ceiling. Prompts fill to their size and move the gold excerpt.

## The run it needs

100 queries at the four sizes take about 17 million input tokens. That is $0.51 per model with qwen3.7-flash ($0.03 per million input tokens). The model has a 1M-token context, so a 512,000-token size could be added.

The plan calls for at least two models, to set the ceilings of the profiles in BP-02's contract.

## Review

- Reviewer: _(to be signed)_
