# Background runs and change campaigns

BP-52 adds GitHub issue commands, Slack commands, and operator-approved campaigns. A successful managed run publishes a verified draft for human review.

## Configuration

Deploy the intake HTTP service and one executor with the same configuration and a persistent, private `CERAG_HOME`. Put the HTTP service behind TLS. The Postgres role needs permission to initialize and update the BP-52 queue table. Use CERAG's existing operator JWT configuration, write-pilot opt-ins, repository write switches, and GitHub proposer credentials. The executor uses an OpenAI-compatible model served on loopback and configured by the operator. It sends prompts via CERAG's generation gateway.

Set `production` to true for production. The executor and intake then require `$CERAG_HOME/policy/bp51-release.json` with `passed: true`, `reference`, and `approved_by` identifying the recorded BP-51 gate. Use an isolated database, credentials, and explicitly opted-in repositories for staging. Each repository's pinned `.cerag.yaml` must enable changes, grant A3 or A4, and list the task category. The service additionally limits the exact planned paths to the configured category globs. Publication reserves capacity for the configured team and the teams and reviewers named by CODEOWNERS.

Illustrative service configuration:

```json
{
  "listen": "127.0.0.1:8082",
  "public_url": "https://cerag.example.org",
  "postgres_env": "CERAG_BACKGROUND_POSTGRES",
  "model_url": "http://127.0.0.1:8081",
  "model": "local-coding-model",
  "production": false,
  "tenants": {
    "staging": {
      "github_secret_env": "CERAG_GITHUB_WEBHOOK_SECRET",
      "slack_secret_env": "CERAG_SLACK_SIGNING_SECRET",
      "github": {"10001": {"20002": "maintainer"}},
      "slack": {"T0001": {"U0002": "maintainer"}},
      "concurrency": 2,
      "open_per_team": 2,
      "open_per_reviewer": 2,
      "drafts_per_hour": 4,
      "repositories": {
        "acme/service": {
          "checkout": "/srv/cerag/repos/acme/service",
          "branch": "main",
          "team": "docs",
          "writers": ["maintainer"],
          "categories": {"docs": ["docs/**", "README.md"], "tests": ["tests/**"]}
        }
      }
    }
  }
}
```

Set each repository's `require_plan_approval`, `require_proposal_approval`, or `ci` when its workflow calls for those gates. Keep the configured local checkout synchronized with GitHub. Pinning uses the configured local base; the proposer checks GitHub's current base before any draft.

Run these as separate service processes:

```sh
cerag background serve background.json
cerag background worker background.json
```

Run the worker under a supervisor that restarts it, such as systemd with `Restart=always`. It retries an outcome it cannot record up to five times with backoff, and it rides through up to 30 consecutive failed scheduling passes, about 30 seconds of store outage. It exits on a worker panic or a persistent failure. On restart it recovers every lease: an interrupted publication reconciles against GitHub read-only and never repeats a write. Only one worker can hold a CERAG home and the Postgres executor lock.

Configure GitHub App issue-comment deliveries at `/intake/staging/github` and the Slack `/cerag` command at `/intake/staging/slack`. Map installation and account IDs in the service configuration. Use `/cerag run docs` in a GitHub issue comment or `/cerag run acme/service docs Update the support URL` in Slack.

**The issue is the task.** A GitHub command runs the issue's title and body as the task, and anyone who can open an issue may have written them. The maintainer who types `/cerag run` vouches for that text. The run treats it as data: the plan must name exact paths inside the category's globs, verification runs on the result, and the outcome is a draft for review. A hostile issue can still steer the change within those paths. Read the issue before running it, and prefer Slack, where the requester writes the task. Slack returns a private status link. If intake takes longer than Slack's three seconds, Slack shows an error, but the run may still be queued: check `cerag background issue` or the campaign status before repeating the command. GitHub issue requesters can find that link with `cerag background issue background.json staging acme/service 42` under their authenticated operator identity. Keep the individual run links private.

## Campaign workflow

Create a JSON request with `category`, `task`, `repositories`, `sample` (one to three repository names from the target list), `failure` and `rejection` (each with integer `percent` and `minimum`), integer `priority`, and `budget`. The budget counts managed execution attempts: each sample and target run, each retry after a transient failure, and each run resumed after CI or an operator. It must be at least the number of targets plus samples. When it is spent and work remains, the campaign halts with "run budget exhausted". The staging rehearsal uses 20%, a minimum of five observations, and tenant concurrency two. Set explicit values for each approved campaign.

```sh
cerag background create background.json staging campaign.json
cerag background sample background.json staging CAMPAIGN
cerag background status background.json staging CAMPAIGN
cerag background evidence background.json staging RUN
cerag background approve background.json staging CAMPAIGN SAMPLE_DIGEST
cerag background halt background.json staging CAMPAIGN
```

The owner can view `/campaigns/staging/CAMPAIGN` and read the linked sample or target reports with the same operator bearer authentication. Inspect the sample diff and verification evidence before approving the exact digest. Use a new campaign to change the scope, refresh moved bases, or restart halted work.

A closed unmerged draft stays visible until a disposition is recorded. Record an authorized reviewer rejection using the existing `cerag run review` flow, then use `cerag background disposition background.json staging RUN reject`. Use `withdraw` for a withdrawn change. Publication interrupted after a possible GitHub write keeps its team slot and switches to read-only reconciliation.

For release evidence, run one change across 20 or more opted-in staging repositories. Retain the approved sample, per-repository reports and PR dispositions, and observed concurrency. Exercise the failure and rejection halt thresholds in separate drills. Wait for the recorded BP-51 gate before enabling production.

For a local intake rehearsal, point `CERAG_TEST_POSTGRES` at a disposable database and run
`python3 scripts/bp52-smoke.py target/debug/cerag`. It starts the service and executor, sends
signed fixture deliveries, and checks deduplication, A2 refusal, the write switch, and durable
no-change outcomes using a loopback model. No hosted provider is contacted.
