# deploy

Deployment of CERAG's server storage (BP-22). Owned by BP-22 and BP-37.

- `compose/compose.yaml`: Postgres (with WAL archiving) and MinIO for development and for the
  `cerag-server` tests that need live services (`CERAG_TEST_POSTGRES`, `CERAG_TEST_S3`).
  - `compose/dev-certs.sh` makes a development certificate authority and a server certificate;
    with them in `compose/certs/`, both services serve TLS.
  - `compose/pitr-drill.sh` runs the point-in-time recovery drill: base backup, writes on both sides
    of a target time, replay of the WAL archive into a fresh container, and a check of what came back.
- `helm/cerag`: the chart.
  - The server configuration (`server.toml`, a ConfigMap; secrets come from Kubernetes Secrets as
    environment variables).
  - The catalogue migration job: a pre-install and pre-upgrade hook running `cerag server migrate`.
  - The garbage-collection CronJob: `cerag server gc`, one run at a time.
  - Query nodes, index workers and the admin API arrive with BP-23 to BP-27.
  - The chart has not been rendered with Helm here (no Helm binary on the development machine).

Terraform for hosted capacity is post-development (Section 1.5 of the plan: no hosted spend under the
cap). See `docs/server-storage.md`.
