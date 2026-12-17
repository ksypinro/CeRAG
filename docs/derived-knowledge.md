# Evidence-linked generated knowledge (BP-53)

CeRAG can ask a model to describe code, but only as a **derived layer**: every sentence cites code, the
text is keyed by what it was built from, and it stops counting the moment the cited code changes. The
layer is off in retrieval until its ablation passes (RET-040); the decision records are in
[`docs/eval/bp53/`](eval/bp53/README.md).

Requirements: ING-093 (summaries), ING-094 (descriptions as a retrieval field), INC-096 (invalidation
through citations), SEC-088 (restricted writers).

## What is generated

Bottom-up, in four levels (`crates/cerag-derived`):

| Level | Subject | Evidence shown to the model | What each sentence cites |
|---|---|---|---|
| Chunk description | one symbol or block | its code (masked, at most 900 characters) | that chunk's lines |
| File summary | one file | its chunks' descriptions | the chunks the sentence rests on |
| Module summary | one directory | its files' summaries | whole files (line 1 to the last chunk's end) |
| Repository summary | the repository | its directories' summaries | the code those summaries cite |

Citations are always code ranges with the blob they had, never other summaries, so every sentence at
every level can be checked against code.

Only code chunks are described. The classes that are never sent to a model are skipped: sensitive,
binary, generated, vendored, lockfiles and ignored files. Code is the masked text used for embedding, so
secrets are already replaced.

## The checks (SEC-088)

A model's reply becomes an artefact only if every sentence:

- cites at least one item of the evidence it was shown, by number; an item it was not shown is refused;
- does not copy 40 or more consecutive characters of the code it cites (whitespace runs counted as one
  space, case ignored);
- carries no control, bidirectional or zero-width characters, and no instruction-like phrasing ("ignore
  previous", "you must", "system prompt", …);
- is at most 400 bytes; an artefact has one to six sentences (summaries keep the first four).

Refusals are counted by reason in the generator's report. Only the control plane writes artefacts:
`cerag derived generate`, from a model reached through the gateway under a spend cap. Artefacts are
files under `$CERAG_HOME/derived/<repository hash>/`, readable only by their owner; every artefact read
from disk is checked again (format, author, sentence count, a citation on every sentence), so an edited
file is dropped.

## Keys and invalidation (ING-093, INC-096)

An artefact's key hashes the format, prompt version, model, kind, level, subject and every input it was
shown (each citation's path, lines and blob, and the evidence text). Unchanged code reuses its artefact
by key and costs no model call; a changed chunk gets a new description, and the file, directory and
repository above it get new summaries because their inputs changed.

An artefact is valid only while every path it cites still has the cited blob. Stale artefacts are
dropped when the layer is loaded, and again at query time: a generated field's hit counts only if the
file still has the blob the artefact cites.

Trust: an artefact's trust class is the least trusted class of what the model was shown (vendored code
is third-party). Generated text is never more trusted than its sources.

## Retrieval (ING-094)

Two extra BM25 fields, fused with the other paths by reciprocal rank on Concept and Change routes:

- `described`: chunk descriptions; a hit points at the described chunk's lines;
- `summarised`: file summaries; a hit points at the file.

Each field contributes its top 50 hits; each file is looked up once per query to check its blob.

Both are off by default (`RetrievalLayers.descriptions`, `RetrievalLayers.summaries`). Set
`CERAG_DERIVED=descriptions` (or `descriptions,summaries`) to turn them on: the engine then loads the
generated layer of each repository it serves from `$CERAG_HOME/derived`, if one was written, and
creates nothing otherwise. They only rank: `search` results show code and citations, never the
generated text. Path, Identifier, Literal and Regex routes never use them.

**Decision (2026-12-17, [`docs/eval/bp53`](eval/bp53/README.md)):** descriptions passed the gate
(+0.115 MRR@10 over lexical retrieval, +3 ms p50) and ship opt-in, because the evaluation corpus is
public code a model may have seen; file summaries did not help retrieval and stay off.

## Commands

```
cerag derived generate --repo DIR --model ID --ledger FILE [--cap USD] [--workers N] [--only PREFIX]
                       [--report FILE] [--estimate]
cerag derived check --repo DIR
cerag derived show --repo DIR (--path PATH | --module DIR | --repository)
```

- `generate --estimate` counts the chunks not already in the store and prices a pass; it makes no call.
- `generate` runs in parallel workers, each owning whole top-level directories; the spend cap and its
  ledger hold across workers and runs. A missing key or a reached cap stops the pass; whatever was
  written stays in the layer.
- `check` reports valid, stale and broken artefacts at the current commit.
- `show` prints a summary with its citations, its trust class, its model and its key.

The model must have an approval in the gateway register for inference (`DataClass::InferenceAllowed`),
and the repository's policy must allow inference. The BP-53 approval covers the public evaluation corpus
only. Reasoning is switched off for these calls (`reasoning.enabled = false` on OpenRouter): the replies
are short and formatted, and hidden reasoning used up the output budget in the pilot.

## Evaluating it

```
cerag eval ablate --repo eval/data/crates/repo --queries eval/data/crates/queries.jsonl \
  --profiles B2,B2D,B2S,B2DS --ledger docs/eval/bp53/spend.jsonl --out docs/eval/bp53/runs
python -m cerag_eval derived --ablation docs/eval/bp53/runs --out docs/eval/bp53 \
  --generation docs/eval/bp53/generation.json --spend docs/eval/bp53/spend.jsonl
```

Lexical-only profiles need no model and make no paid call. `B2D` adds descriptions, `B2S` file
summaries, `B2DS` both; each is decided against B2 under the BP-31 rules.
