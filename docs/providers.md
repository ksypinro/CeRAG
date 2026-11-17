# Model provider data-handling register

Required by CON-042 and SEC-065. No external model or embedding provider may receive repository content until its row is complete and approved by legal or privacy (REL-051). The model gateway (BP-29) refuses requests to providers that are not approved here.

The gateway reads approvals from `[[models.approval]]` in the server configuration (provider, data-handling class, approver, date). Each must mirror a completed, approved row here; a provider without one is refused, with or without a key. See `docs/models.md`.

Fill each row from the provider's current contract and data-processing terms, not from marketing pages. Record the document and date you used.

| Provider | Models in scope | Data-handling class | Retention of inputs and outputs | Used for training | Processing region | Source document and date | Approved by | Date |
|---|---|---|---|---|---|---|---|---|
| Self-hosted (open weights) | To be chosen in BP-31 | `self-hosted` | Under our control | No | Our deployment region | Internal | Not needed | |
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
