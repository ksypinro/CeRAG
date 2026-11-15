# deploy

Deployment of CERAG's server storage (BP-22). Owned by BP-22 and BP-37.

- `compose/compose.yaml`: Postgres (with WAL archiving) and MinIO for development and for the
  `cerag-server` tests that need live services (`CERAG_TEST_POSTGRES`, `CERAG_TEST_S3`).
- `helm/cerag`: the chart. Today it holds the catalogue migration job (a pre-install and pre-upgrade
  hook running `cerag catalog migrate`) and the storage configuration. Query nodes, index workers and
  the admin API arrive with BP-23 to BP-27, and the garbage-collection job with them, because it runs
  against the server's catalogue and object storage.

Terraform for hosted capacity is post-development (Section 1.5 of the plan: no hosted spend under the
cap). See `docs/server-storage.md`.
