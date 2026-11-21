| Model | Format | Attempts | Correct | Rejected (safe) | Wrong (unsafe) | Unparsable | Success |
|---|---|---|---|---|---|---|---|
| scripted:careful | exact | 15 | 15 | 0 | 0 | 0 | 100% |
| scripted:careful | diff | 15 | 15 | 0 | 0 | 0 | 100% |
| scripted:careful | anchored | 15 | 15 | 0 | 0 | 0 | 100% |
| scripted:drift | exact | 15 | 7 | 8 | 0 | 0 | 47% |
| scripted:drift | diff | 15 | 0 | 15 | 0 | 0 | 0% |
| scripted:drift | anchored | 15 | 15 | 0 | 0 | 0 | 100% |
| scripted:stale | exact | 15 | 15 | 0 | 0 | 0 | 100% |
| scripted:stale | diff | 15 | 15 | 0 | 0 | 0 | 100% |
| scripted:stale | anchored | 15 | 1 | 14 | 0 | 0 | 7% |

Best format per model (highest success, then fewest wrong applications): scripted:careful → anchored; scripted:drift → anchored; scripted:stale → diff
