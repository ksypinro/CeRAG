# Trace-trained rankers

BP-48 derives examples from the [flight recorder](recorder.md). The trainer runs
on CPU with the Python standard library. The Rust model gateway can load the
result as a self-hosted reranker. See the [local ablation](eval/bp48/README.md)
for the decision.

## Dataset

A trusted collector adds a `training` object to the existing bundle manifest.
It names the `tenant`, `repo`, `user` and unique `session`. Use a single
repository per session. The owner policy names one `tenant`, repositories in
`opt_in`, repository grants per training operator in `readers`, and repository
grants per recorded user in `subjects`. Removing a repository from `opt_in`
excludes its bundles on the next dataset build. Use trusted policy, recorder
and output directories owned by the operator. The CLI runs under that OS
account. The operator supplies the policy's actor name.

One example groups a search query, route, ordered results and outcome. The
dataset keeps keyed IDs for users, queries and result spans. Each result has
features and separate cited, opened and edited flags.

| Signal | Label rule |
|---|---|
| Cited | Final answer citation overlaps the retrieved span |
| Opened | A later successful full-file open covers the file, with no elision or pagination. A successful harness read needs a whole-file request. |
| Edited | A later successful harness edit names the file |
| Positive | At least one of the three signals |
| Weak negative | An eligible retrieved item with no signal |

The collector stamps the tenant before bundle access. The dataset builder
checks both grants, consent and the 30-day retention window before reading
results. It skips sessions with exchanges scoped to another repository.
Training checks the dataset tenant and row expiry again. Keep dataset exports
within the tenant and delete them at expiry. Rebuild after consent or access
changes and retire previous exports under the tenant's retention policy. This export uses the same default window
as [ADR 0008](adr/0008-trace-logging.md). The BP-33 local capture store has
its own capture consent and purge commands.

The export keeps only numeric query-to-path features, keyed identifiers,
allowlisted routes and outcomes, and the policy's repository ID. No query,
result text, filename, answer text, edit content or transcript excerpt goes
into the dataset. Results must carry system or reviewed-repository trust.
Sensitive, unscanned, ignored, injection-flagged and secret-bearing results
are skipped. A tenant key of at least 32 random bytes makes the pseudonyms
specific to that tenant. Store the key separately from the exports.

The split hashes the pseudonymous user ID. Buckets divisible by five go into
the held-out user set. Training takes at most 256 result examples per user by
default, ordered by the keyed observation ID. It keeps complete observations
under the cap, with at most 100 eligible items per observation. The fixture
generator uses two tenants and assigns sessions across 16 users in each.
The ablation partitions by package and removes duplicate evaluation query
text from training. The simulation uses held-out users.

## Training and rollout

Train with `python3 -m cerag_eval.rank train DATASET ARTIFACT`. The pairwise
logistic loss prefers used items over retrieved, ignored items from the same
observation. Weak negatives have weight 0.25. The score uses query token
coverage in the path, basename token coverage, capped path depth and an
extension indicator. This is a small linear proxy. Neural fine-tuning and
embedding training remain open. The built-in hash embedder is independent.

The artifact declares provider `local`, ID `cerag-trace-linear` and a version
derived from the serialized model. Use `python3 -m cerag_eval.rank eval`
to score a candidate alongside a baseline on the local BP-31 fixture.
The local gate rejected the candidate. Production promotion requires D12
under RET-040. D12 has yet to be built.

For an explicit local rollout drill, run `cerag rank promote MODEL_DIR ARTIFACT`
and start a new local engine with `CERAG_RANKER_DIR=MODEL_DIR`. Query the named
repository with `cerag search --no-daemon --repo CHECKOUT --name REPO QUERY`.
The model must allow the local tenant and repository. It uses the existing
rerank stage on Concept and Change routes, and on Issue when that stage is
already enabled. Authenticated server calls keep their configured ranker.
For a daemon, set the directory in its environment and restart it after
a pointer change.

The active pointer and every immutable model version are separate files.
`cerag rank rollback MODEL_DIR` moves the pointer to the previous version,
including the built-in configuration if that was the previous state. Each
move leaves the other version available. This reranker reuses the existing
index. Embedding model changes use generation builds and rollback described
in [operations](operations.md#side-by-side-migrations-inc-070-to-inc-072-nfr-064).

## Experiments and failure review

Team draft chooses the first team randomly per impression, alternates teams,
and shows each item once. A valid citation credits the team that supplied
the result. Citations from identical slates are neutral. A citation ID outside the
shown slate stops the trial. After 20 impressions, empty results above 5% or p95 above
500 ms also stop it. At the fixed 400-impression horizon, a winner needs 50
credited citations and a Wilson 95% interval that excludes 50%. The synthetic
simulation exercises both the positive and identical-slate cases. Live traffic
assignment, outcome logging and production experiment review remain open.

Failure clustering groups authorized recorder transcripts by deterministic
signatures of unsuccessful outcomes, empty or unused retrieval, aborted runs
and allowed tool-error categories. Each cluster includes up to three
deterministic audit references with one per repository. Resolve an audit ID
by recomputing the tenant HMAC over tenant, repository and session inside the
authorized bundle root. Reviewers can record previously known cluster IDs
with `--known`.

A new cluster awaits a human-reviewed example. The `--review` JSON maps its
cluster ID to an `audit_id` from the sample, a full `base_commit`, a `task`
prompt and `gold_context` ranges. The miner validates the resulting T1
candidate. `--tasks-out` exports the reviewed candidates in Appendix C JSONL
format for EVAL-062. Apply the same access and retention policy to audit
reports and review files. The checked evidence has a pending human review.
