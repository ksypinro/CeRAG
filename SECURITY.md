# Security Policy

CeRAG reads source code, runs builds and tests in a sandbox, and can propose code changes, so we take security reports seriously. Thank you for helping keep it and its users safe.

## Supported versions

CeRAG is pre-release. Security fixes are made on `main` and included in the next release.

| Version | Supported |
|---|---|
| `main` | Yes |
| 0.1.x | Yes |
| Older | No |

## Reporting a vulnerability

**Please do not report security vulnerabilities through public issues, discussions or pull requests.**

Report them privately through GitHub's private vulnerability reporting:

1. Go to <https://github.com/ksypinro/CeRAG/security/advisories/new>.
2. Describe the issue and how to reproduce it.

Please include as much of the following as you can:

- the type of issue (for example sandbox escape, path traversal, secret disclosure, prompt injection that bypasses a trust label, authorisation bypass, or a crash on untrusted input);
- the affected component or crate, and the version or commit;
- the configuration needed to reproduce it (local or server mode, profile, flags);
- step-by-step reproduction instructions, and a proof of concept if you have one;
- the impact, and how an attacker could exploit it.

## What to expect

- We aim to acknowledge your report within **5 business days**.
- We will confirm whether the issue is accepted, keep you informed while we work on a fix, and agree a disclosure date with you. We ask for up to **90 days** before public disclosure.
- Once a fix is released, we will publish a security advisory and credit you, unless you prefer to stay anonymous.

## Scope

In scope:

- the `cerag` binary and every crate in `crates/`;
- the MCP server and its tool contract;
- the sandbox, the verification gates and the change agent;
- server mode, including authentication, authorisation, tenancy and the audit log;
- the install script (`scripts/install.sh`) and release artefacts;
- the deployment configuration in `deploy/`.

Out of scope:

- vulnerabilities in third-party dependencies that are already publicly known (report them upstream; we track advisories with `cargo deny`);
- findings that need a compromised host or a malicious local administrator;
- denial of service through extreme but legitimate load, without a specific defect;
- reports from automated scanners without a demonstrated impact.

## Safe harbour

We will not pursue legal action against researchers who act in good faith: who avoid privacy violations, data destruction and service disruption, test only against their own installations, and give us reasonable time to fix an issue before disclosing it.

## Security design

The threat model, the registered controls and the red-team suite are documented in [docs/security/](docs/security/), with the sandbox in [docs/sandbox.md](docs/sandbox.md) and access control in [docs/access-control.md](docs/access-control.md).
