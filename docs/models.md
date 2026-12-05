# Model gateway and embedding pipeline (BP-29)

The one path through which CERAG talks to any model. Data-handling policy is enforced in code: what a
repository allows decides what may leave, and nothing leaves unredacted.

Code:
- `crates/cerag-models/src/`:
  - `lib.rs`: the interfaces;
  - `adapters/`: the provider adapters;
  - `gateway.rs`: approvals, policy, redaction, keys and metering;
  - `pipeline.rs`: exclusions, cache, batching, rate limits;
  - `bundle.rs`: air-gapped weights;
  - `config.rs`: `[models]`.
- `crates/cerag-catalog/src/embed.rs`: a generation's chunks embedded through the gateway.
- `crates/cerag-cli/src/models_cmd.rs`: `cerag models bundle|verify` and `cerag debug embed-cache`.
- `deploy/helm/cerag/templates/embeddings.yaml`: a self-hosted server with no egress.

## One interface per kind (RET-034, NFR-070)

There are three traits: `EmbeddingProvider`, `ChatProvider` and `Reranker`.

**What each model declares** (`ModelInfo`):
- provider, id and version (`provider/id@version` is recorded with every vector);
- dimensions offered and the input limit;
- query and document instructions;
- similarity and quantization;
- price per million tokens and data-handling class.

**What the adapters handle:** request shapes, authentication, token accounting and tool-call formats.
The core uses no vendor-specific feature.

| Adapter | Kind | Protocol | Class |
|---|---|---|---|
| `openai` | Embeddings, chat | `/v1/embeddings`, `/v1/chat/completions`; bearer key. Also any server speaking this protocol | External |
| `voyage` | Embeddings (with input types), rerank | `/v1/embeddings`, `/v1/rerank`; bearer key | External |
| `anthropic` | Chat (tool use, prompt-cache accounting) | `/v1/messages`; `x-api-key`, `anthropic-version` | External |
| `tei` | Embeddings, rerank | text-embeddings-inference `/embed`, `/rerank`; no key. Instructions are added client-side; tokens are estimated | Self-hosted |
| `local` | Embeddings, rerank | Built in: feature hashing of identifiers and character trigrams. No weights, no network | Self-hosted |

The `local` embedder is not a learned model. It keeps the pipeline exercised end to end without weights
or network (tests, development, air-gapped checks), and is never a default for retrieval quality.
BP-31 qualified three open-weight models for air-gapped use (`docs/eval/bp31/bakeoff.md`); the
best, `qwen3-embedding-4b`, was also the best of all six candidates on the public set.

**OpenRouter** (`adapters::openrouter`, BP-31). One key (`CERAG_KEY_OPENROUTER`) for many providers'
embedding models, through the OpenAI-compatible adapter, and rerank models through `/v1/rerank`
(billed per token, which `Reranker::priced_per_token` and `rerank_metered` report). Approved for
public evaluation data only.

**Spend cap** (`gateway::SpendCap`). With a cap, an external call is sent only when its estimated cost
fits under the limit after everything already spent; a ledger file of JSON lines (no content) keeps the
spend across processes, and a model without a price is refused. `cerag eval` always runs under one.

**Long inputs and transient failures.** The pipeline cuts an input to the model's limit at two bytes a
token (a WordPiece model counted 513 tokens in 1,536 bytes of Python) and counts the cuts in its
report. A provider's 5xx or a transport error is retried with backoff, like a `429`; a refusal or a
4xx is not.

**Transport.** HTTPS to any host but this machine. Plain HTTP is refused unless the provider is marked
`allow_plaintext`, for a TLS-terminating mesh. Keys travel only in request headers.

## The gateway (SEC-033, SEC-065, SEC-066, CHG-075, REL-051)

Every call goes through `Gateway::embed`, `rerank` or `complete`. A refused call sends nothing.

1. **Approval (REL-051).** An external provider must have an approval (provider, class, approver,
   date) mirroring a completed row of `docs/providers.md`. Without one it is refused, with or without a
   key. Self-hosted models need no approval. A model is used as the narrower of its declared class and
   its approved class.
2. **Policy (SEC-065).** The repository's external-processing mode against the provider's class and
   the call's purpose:

   | Repository mode | Self-hosted | Embeddings-only provider | Inference-allowed provider |
   |---|---|---|---|
   | `none` | everything | nothing | nothing |
   | `embeddings-only` | everything | embeddings, rerank | embeddings, rerank |
   | `inference-allowed` | everything | embeddings, rerank | everything |

   On servers the tenant's mode (`[models] external_processing`) applies, with per-repository modes
   under `[models.repos]`. A repository's own configuration can only tighten it: it is content anyone
   with write access can change.
3. **Redaction (SEC-066).** Every text, including system prompts, messages, queries and documents, goes
   through `ContentView`: secrets become `⟦redacted:rule⟧` and hidden characters become visible. A text
   the scanner cannot cover completely is not sent.
4. **Keys (SEC-033).**
   - **Where they come from.** The key store: environment variables `CERAG_KEY_<PROVIDER>`, overridden
     per tenant by `CERAG_KEY_<PROVIDER>__<TENANT>`, set from the control plane's secret store.
   - **When they are used.** A key is added to a request at the last moment.
   - **Where they never appear.** Not in logs, not in errors (`Secret` prints as `Secret(…)`), and never
     given to a sandbox or a model.
5. **Metering.** Tokens and cost per call, attributed to tenant, repository, task class and task (the
   BP-27 ledger and showback), and prompt-cache reads for chat (NFR-094).

## The embedding pipeline (RET-038, RET-039, INC-015, NFR-052)

`embed_generation` embeds each chunk of a generation as its header and content
(`cerag_chunk::embedding_text`).

| Step | What |
|---|---|
| **Exclusions (RET-039)** | Chunks of generated, vendored, binary, sensitive or ignored files are not embedded. Lockfiles never get chunks (their lexical policy is path-only) |
| **Cache (RET-038)** | A vector is stored under a key derived from the embedded text, `provider/id@version`, the dimensions (the model's default when none is requested) and the precision. Only texts never embedded before are sent (INC-015). A model upgrade is a new key space, so new vectors are built beside the old (INC-070) |
| **Batching** | Up to 64 inputs or about 16,000 tokens a request; identical texts in one run are sent once |
| **Rate limits** | At most `requests_per_minute`; a `429` is retried after its `Retry-After`, three times |
| **Quantization (NFR-052)** | Vectors stored as 32-bit floats or as 8-bit integers with a scale |

The vectors a generation uses are listed in an `EmbeddingSet`, which also packs them in order into
blocks of 16,384 so that a search loads them with a few reads. `cerag index --embed local[:DIMS]`
publishes the set as the generation's `vector` layer; the set's key is part of the published
generation's identity (`model_versions.embedding_set`). Searching it is described in `docs/tools.md`
(Router) and `docs/adr/0018-vector-store.md`.

## Weights and the air-gapped bundle (RET-035, SEC-042, NFR-073)

A bundle is a directory with `cerag-model.json` listing every file with its BLAKE3 and size, the
licence and whether it allows commercial use.

- **Safe formats only.** Weights are safetensors, GGUF or ONNX; other files are JSON or text.
  Pickle-based formats (`.bin`, `.pt`, `.pth`, `.ckpt`, `.pkl`) can run code when loaded, and are
  refused.
- **Pinned.** `verify` checks every hash and refuses files not listed. The model's version is the hash
  of the file list.
- **Licences.** A model whose licence does not allow commercial use may be evaluated, never made a
  default.

| Command | What it does |
|---|---|
| `cerag models bundle DIR --model ID --licence SPDX --dimensions N [--non-commercial]` | Writes the manifest |
| `cerag models verify DIR` | Checks it |

The Helm chart's `embeddings.selfHosted` runs text-embeddings-inference:
- it serves a verified bundle from a read-only volume, with `HF_HUB_OFFLINE=1`;
- a NetworkPolicy allows CERAG's pods in and nothing out.

## Configuration

```toml
[models]
external_processing = "embeddings-only"   # the tenant's mode
embedding = "tei"                          # which provider embeds chunks

[models.repos]
"github.com/acme/vault" = "none"           # tighter for one repository

[[models.provider]]
name = "tei"
kind = "tei"
url = "http://cerag-embeddings:8080"
model = "bge-small-en-v1.5"
version = "<bundle version>"
dimensions = 384
data_class = "self-hosted"
allow_plaintext = true                     # inside the cluster, behind the mesh

[[models.provider]]
name = "openai"
kind = "openai"
url = "https://api.openai.com"
model = "text-embedding-3-small"
dimensions = 1536
data_class = "embeddings-only"
usd_per_mtok_in = 0.02

[[models.approval]]                        # mirrors docs/providers.md; no approval, no calls
provider = "openai"
data_class = "embeddings-only"
approved_by = "privacy@acme"
approved_on = "2026-11-01"
```

## Evidence

| Claim | Evidence |
|---|---|
| **One contract for three providers:** OpenAI-compatible, Voyage and the self-hosted TEI adapter (and the built-in embedder) pass the same embedding suite: one unit vector per input, in input order (the server answers out of order), the declared dimensions, the same vector for the same text, `429` as a rate limit, a key required for hosted providers and sent only in headers. Chat (OpenAI, Anthropic) and rerank (Voyage, TEI, built-in) adapters share their own contracts | `crates/cerag-models/tests/contract.rs` |
| **A repository marked `none` never produces an outbound request in a full indexing run**, while the self-hosted model embeds it. Counted at the stand-in egress proxy | `crates/cerag-catalog/tests/embed.rs` `a_repository_marked_none_never_reaches_a_hosted_provider` |
| **Policy violations are refused:** an unapproved provider with a key; generation for `embeddings-only`; secrets never in a request body; vendored content never sent; costs metered per repository | `an_embeddings_only_repository_is_embedded_redacted_and_metered`, `gateway.rs` tests |
| **Only changed chunks are embedded:** after a one-file change, 1 chunk; the same commit again sends nothing | `an_incremental_commit_is_served_from_the_cache` |
| **Cache hit rate** on this repository's last 11 commits (each a whole squash-merged phase, the hardest case): median 94.4%, lowest 89.2%. Commits of 3,300 to 5,200 chunks re-embed 112 to 494 | `cerag debug embed-cache --commits 12` |
| **Bundles:** pinned hashes, unlisted files and pickle formats refused, non-commercial licences never defaults | `bundle.rs` tests |
| **Plain HTTP refused** except to this machine or a marked mesh | `contract.rs` `plain_http_is_refused_except_to_this_machine` |

No model provider was called and no model weights were downloaded. Hosted adapters were tested against
local servers speaking their protocols.

## Trace-trained proxy reranker

BP-48 adds the local versioned `cerag-trace-linear` reranker. It uses the
existing `Reranker` interface and a side-by-side model directory. The fixture
ablation rejected it. See [trace training and rollout](trace-rankers.md).
