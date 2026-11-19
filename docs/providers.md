# Model provider data-handling register

Required by CON-042 and SEC-065. No external model or embedding provider may receive repository content until its row is complete and approved by legal or privacy (REL-051). The model gateway (BP-29) refuses requests to providers that are not approved here.

The gateway reads approvals from `[[models.approval]]` in the server configuration (provider, data-handling class, approver, date). Each must mirror a completed, approved row here; a provider without one is refused, with or without a key. See `docs/models.md`.

Fill each row from the provider's current contract and data-processing terms, not from marketing pages. Record the document and date you used.

| Provider | Models in scope | Data-handling class | Retention of inputs and outputs | Used for training | Processing region | Source document and date | Approved by | Date |
|---|---|---|---|---|---|---|---|---|
| Self-hosted (open weights) | Qualified in BP-31: `qwen3-embedding-4b` (best on the bake-off), `bge-base-en-v1.5`, `all-MiniLM-L6-v2` (`docs/eval/bp31/bakeoff.md`); not yet deployed | `self-hosted` | Under our control | No | Our deployment region | Internal | Not needed | |
| OpenRouter | BP-31 bake-off candidates (`cerag_models::adapters::openrouter::candidates`) | `embeddings-only` | Per routed provider; not reviewed | Per routed provider; not reviewed | Per routed provider | Not reviewed: approved by the project owner on 2026-11-17 for **public evaluation data only** (CoSQA, public crates), under a $2 cap | Project owner (evaluation only) | 2026-11-17 |
| Hosted provider 1 | | | | | | | | |
| Hosted provider 2 | | | | | | | | |

## Data-handling classes

| Class | Meaning | Allowed for repositories whose `external_processing` is |
|---|---|---|
| `self-hosted` | Runs inside our infrastructure | any value |
| `embeddings-only` | External provider approved for embeddings and reranking only | `embeddings-only`, `inference-allowed` |
| `inference-allowed` | External provider approved for embeddings, reranking and generation | `inference-allowed` |

## Model licences

Open-weight models used in production must allow commercial use. Weights under non-commercial licences may be evaluated but never become defaults (RET-035).

| Model | Licence | Commercial use | Checked by | Date |
|---|---|---|---|---|
| `Qwen/Qwen3-Embedding-4B` | Apache-2.0 | Yes | BP-31 bake-off (model card) | 2026-11-19 |
| `BAAI/bge-base-en-v1.5` | MIT | Yes | BP-31 bake-off (model card) | 2026-11-19 |
| `sentence-transformers/all-MiniLM-L6-v2` | Apache-2.0 | Yes | BP-31 bake-off (model card) | 2026-11-19 |
| `nvidia/nemotron-3.5-rerank-8b` | NVIDIA Open Model License | Not checked; not a default | — | — |
