# Progressive disclosure (TOOL-062)

**Decision: ship as an opt-in profile; the default is unchanged.** It was measured offline only, and the agent trial was not run.

## What was built

- A `progressive` profile (`cerag mcp --profile progressive`). It loads the eight core tools and `find_tools`.
- **`find_tools`** returns the other tools that match a description of the task, at one of three detail levels: the name, the name with its description, or the full input schema. Any tool it finds can then be called in this profile.
- **The core profile is unchanged.** It is still at most 8 tools and 3,000 tokens (TOOL-001). To make room for `open`'s new `goal` parameter, the wording of four core descriptions was tightened; the core profile now sits at about 3,000 tokens.

BP-47 extends the discovery set to the non-core tools in `full` plus `builds`. `builds`
is discoverable at all three detail levels. The measurements below describe BP-32.

## Measured offline

| | Value |
|---|---|
| Tool definitions loaded, full profile | ~6,621 tokens |
| Tool definitions loaded, progressive profile | ~3,363 tokens (−49%) |
| Labelled tool-selection queries for non-core tools | 31 |
| `find_tools` ranks the labelled tool first | 18 of 31 |
| `find_tools` ranks it in the top 3 | 27 of 31 |

The token counts are the core-budget estimator's (`definitions.rs`). Discovery uses the labelled queries in `eval/sets/tool-selection.jsonl` whose tool is outside the core profile (`disclosure.rs`).

## Not measured

The cost of the extra `find_tools` call, against the definition tokens saved, needs agent runs with a model, and BP-32 ran no model.

A ranking that puts the right tool in the top 3 for 87% of queries means the agent usually needs one more call. That is a reasonable trade for half the definition tokens, but it is not shown with task success.

## Review

- Reviewer: _(to be signed)_
