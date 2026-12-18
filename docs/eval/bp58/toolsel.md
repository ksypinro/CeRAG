# Tool selection

Threshold: 90% per harness (TOOL-002, M1 gate).

| Harness | Choices | Accuracy (95% CI) | Argument agreement | Errors | Passes |
|---|---|---|---|---|---|
| shell | 39 | 76.9% [61.7%, 87.4%] | 75% | 0 | no |

## shell

| Expected | Recall | Chosen instead |
|---|---|---|
| repo_map | 4/4 | — |
| tree | 4/4 | — |
| search | 7/9 | symbol ×1, open ×1 |
| outline | 2/3 | search ×1 |
| open | 3/5 | symbol ×1, repo_map ×1 |
| symbol | 4/4 | — |
| references | 3/4 | symbol ×1 |
| history | 3/6 | search ×2, repo_map ×1 |

Misses:

- `search` → `symbol`: Find where parse_config is defined
- `search` → `open`: This stack trace mentions src/worker.ts:88 — what is going on there?
- `outline` → `search`: Show the structure of the auth module file before I read it
- `open` → `symbol`: Show me the body of the function at src/server.py#HttpServer.handle_request
- `open` → `repo_map`: Show the rest of that file, I need the next page
- `history` → `search`: What commits touched the payment module recently?
- `history` → `repo_map`: Why was this function written this way? Show its change history
- `history` → `search`: When did the config loader last change, and who changed it?
- `references` → `symbol`: Where is Store.add called? I want to change its signature
