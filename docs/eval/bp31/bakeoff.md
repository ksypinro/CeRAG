# Embedding model bake-off (RET-036)

Set: **cosqa** (20,604 documents, 500 judged queries), through OpenRouter at prices of 2026-11-17. Quality is nDCG@10 with a bootstrap interval; latency is one query embedded per request, from this machine.

| Model | Weights | Licence | nDCG@10 | MRR@10 | Recall@100 | Query p50 / p95 ms | $ per M tokens | Dimensions | Max input | Index MB (f32) |
|---|---|---|---|---|---|---|---|---|---|---|
| qwen/qwen3-embedding-4b | open | Apache-2.0 | 0.350 [0.321, 0.378] | 0.260 | 0.966 | 758 / 1189 | $0.02 | 2560 | 32,768 | 211.0 |
| mongodb/voyage-4-lite | hosted | proprietary | 0.322 [0.292, 0.351] | 0.241 | 0.950 | 518 / 531 | $0.02 | 1024 | 32,000 | 84.4 |
| baai/bge-base-en-v1.5 | open | MIT | 0.287 [0.258, 0.316] | 0.211 | 0.904 | 592 / 1036 | $0.005 | 768 | 512 | 63.3 |
| mongodb/voyage-code-4 | hosted | proprietary | 0.284 [0.255, 0.315] | 0.215 | 0.930 | 527 / 610 | $0.12 | 1024 | 32,000 | 84.4 |
| sentence-transformers/all-minilm-l6-v2 | open | Apache-2.0 | 0.279 [0.248, 0.307] | 0.212 | 0.912 | 1139 / 1538 | $0.005 | 384 | 512 | 31.6 |
| openai/text-embedding-3-small | hosted | proprietary | 0.266 [0.236, 0.294] | 0.196 | 0.884 | 666 / 913 | $0.02 | 1536 | 8,192 | 126.6 |

## Index size and quality at each precision

| Model | Precision | nDCG@10 | Loss against f32 | Scan bytes per vector | Index MB |
|---|---|---|---|---|---|
| baai/bge-base-en-v1.5 | f32 | 0.287 | +0.000 | 3,072 | 63.3 |
| baai/bge-base-en-v1.5 | int8+rescore | 0.287 | +0.000 | 772 | 15.9 |
| baai/bge-base-en-v1.5 | binary+rescore | 0.287 | +0.000 | 96 | 2.0 |
| baai/bge-base-en-v1.5 | f32@384 | 0.276 | +0.011 | 1,536 | 31.6 |
| baai/bge-base-en-v1.5 | f32@192 | 0.258 | +0.029 | 768 | 15.8 |
| mongodb/voyage-4-lite | f32 | 0.322 | +0.000 | 4,096 | 84.4 |
| mongodb/voyage-4-lite | int8+rescore | 0.322 | +0.000 | 1,028 | 21.2 |
| mongodb/voyage-4-lite | binary+rescore | 0.323 | -0.001 | 128 | 2.6 |
| mongodb/voyage-4-lite | f32@512 | 0.327 | -0.005 | 2,048 | 42.2 |
| mongodb/voyage-4-lite | f32@256 | 0.309 | +0.013 | 1,024 | 21.1 |
| mongodb/voyage-code-4 | f32 | 0.284 | +0.000 | 4,096 | 84.4 |
| mongodb/voyage-code-4 | int8+rescore | 0.284 | +0.000 | 1,028 | 21.2 |
| mongodb/voyage-code-4 | binary+rescore | 0.285 | -0.000 | 128 | 2.6 |
| mongodb/voyage-code-4 | f32@512 | 0.276 | +0.009 | 2,048 | 42.2 |
| mongodb/voyage-code-4 | f32@256 | 0.267 | +0.017 | 1,024 | 21.1 |
| openai/text-embedding-3-small | f32 | 0.266 | +0.000 | 6,144 | 126.6 |
| openai/text-embedding-3-small | int8+rescore | 0.266 | +0.000 | 1,540 | 31.7 |
| openai/text-embedding-3-small | binary+rescore | 0.266 | +0.000 | 192 | 4.0 |
| openai/text-embedding-3-small | f32@768 | 0.254 | +0.012 | 3,072 | 63.3 |
| openai/text-embedding-3-small | f32@384 | 0.243 | +0.023 | 1,536 | 31.6 |
| qwen/qwen3-embedding-4b | f32 | 0.350 | +0.000 | 10,240 | 211.0 |
| qwen/qwen3-embedding-4b | int8+rescore | 0.350 | +0.000 | 2,564 | 52.8 |
| qwen/qwen3-embedding-4b | binary+rescore | 0.350 | +0.000 | 320 | 6.6 |
| qwen/qwen3-embedding-4b | f32@1280 | 0.349 | +0.001 | 5,120 | 105.5 |
| qwen/qwen3-embedding-4b | f32@640 | 0.351 | -0.001 | 2,560 | 52.7 |
| sentence-transformers/all-minilm-l6-v2 | f32 | 0.279 | +0.000 | 1,536 | 31.6 |
| sentence-transformers/all-minilm-l6-v2 | int8+rescore | 0.279 | +0.000 | 388 | 8.0 |
| sentence-transformers/all-minilm-l6-v2 | binary+rescore | 0.279 | +0.000 | 48 | 1.0 |
| sentence-transformers/all-minilm-l6-v2 | f32@192 | 0.257 | +0.021 | 768 | 15.8 |
| sentence-transformers/all-minilm-l6-v2 | f32@96 | 0.231 | +0.047 | 384 | 7.9 |

Reduced dimensions keep the first components; only models trained for it (Matryoshka) are meant to be truncated, so the loss for the others is expected.

## Self-hosted qualification (exit criterion)

| Model | Qualifies | Why |
|---|---|---|
| baai/bge-base-en-v1.5 | yes | nDCG@10 -0.035 against mongodb/voyage-4-lite (paired difference -0.035 [-0.056, -0.013]) |
| qwen/qwen3-embedding-4b | yes | nDCG@10 +0.028 against mongodb/voyage-4-lite (paired difference +0.028 [+0.008, +0.049]) |
| sentence-transformers/all-minilm-l6-v2 | yes | nDCG@10 -0.043 against mongodb/voyage-4-lite (paired difference -0.043 [-0.066, -0.021]) |

Every paid call, with its tokens and dollars, is in the spend ledger (`spend.jsonl`).

Quality was measured with each model served by OpenRouter's providers. Qualification for air-gapped use means the same weights, bundled (`cerag models bundle`) and served by the self-hosted adapter; running them on CERAG's own server is still to be done.
