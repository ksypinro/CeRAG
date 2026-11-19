# Cost-quality frontier (RET-067)

Quality is MRR@10 over the repository-level set; cost is model spend per 1,000 queries. Indexing is a one-time cost: $0.1294 for the whole repository with the embedding model. Differences under 0.005 MRR or 5% in cost are ties.

| Profile | MRR@10 | $ per 1,000 queries | On the frontier |
|---|---|---|---|
| B2 | 0.346 | $0.0000 | yes |
| B3 | 0.509 | $0.0006 | yes |
| B4 | 0.694 | $0.3071 | yes |
| B5 | 0.694 | $0.2949 | yes |

By task class (a profile enters production only if it is on the frontier for at least one class):

| Class | Profile | Queries | MRR@10 | $ per 1,000 queries | On the frontier |
|---|---|---|---|---|---|
| change | B2 | 26 | 0.368 | $0.0000 | yes |
| change | B3 | 26 | 0.468 | $0.0015 | yes |
| change | B4 | 26 | 0.808 | $0.5161 | yes |
| change | B5 | 26 | 0.808 | $0.4997 | yes |
| concept | B2 | 212 | 0.268 | $0.0000 | yes |
| concept | B3 | 212 | 0.486 | $0.0006 | yes |
| concept | B4 | 212 | 0.707 | $0.3713 | yes |
| concept | B5 | 212 | 0.707 | $0.3560 | yes |
| literal | B2 | 53 | 0.705 | $0.0000 | yes |
| literal | B3 | 53 | 0.705 | $0.0000 | yes |
| literal | B4 | 53 | 0.705 | $0.0000 | yes |
| literal | B5 | 53 | 0.705 | $0.0000 | yes |
| regex | B2 | 9 | 0.000 | $0.0000 | yes |
| regex | B3 | 9 | 0.000 | $0.0000 | yes |
| regex | B4 | 9 | 0.000 | $0.0000 | yes |
| regex | B5 | 9 | 0.000 | $0.0000 | yes |

![Cost against MRR@10](frontier.svg)
