# Incident runbooks (REL-032)

Four incidents have a runbook: secret exposure, a harmful change merged, cross-tenant disclosure and sandbox escape. Each starts the same way.

## First steps, every incident

1. **Stop writes.** Add the tenant, or the repository, to `$CERAG_HOME/policy/write-disabled.json` by writing a sibling file and renaming it over the live one. The next write admission refuses (REL-026; 67 ms in the BP-50 drill). Reads continue.
2. **Open an incident record** with the time, who found it, and the severity. Severity 1: a secret or another tenant's data left its boundary, or a harmful change reached production.
3. **Preserve evidence before changing anything.** Copy, read-only, to the incident record:
   - the run bundle `$CERAG_HOME/runs/<run-id>`: manifest, journal, checkpoints and blobs;
   - the verification report and the signed attestation, and the authorship note (`git notes --ref refs/notes/cerag-authorship show <sha>`);
   - the sandbox command log and the egress proxy log for the run;
   - the trace for the run, if trace logging is on;
   - the server's audit log and access log for the time window (fleet deployments);
   - the pull request, its review comments and its CI logs.
4. **Notify** the contacts below.

## Contacts

| Role | When |
|---|---|
| Pilot owner for the repository | Every incident. |
| Security on-call | Every incident. Leads severity 1. |
| Repository code owners | Any incident touching their repository. |
| Privacy or legal contact | Any exposure of personal data or another tenant's data. |
| Model provider contact | A secret or customer data sent to an external model provider. |

Fill in names and channels per deployment before the pilot starts.

## Secret exposure

A secret appeared in agent output, a pull request, a log, an index or an egress request.

1. **Revoke and rotate** the secret at its issuer first. Treat it as compromised whatever the logs say.
2. **Find every copy.** Search the run journal, the verification report, the pull request and its history, the CI logs, the index (`cerag search` for the value's prefix, from an operator shell) and the egress log. The sandbox alerts `CanaryInOutput`, `CanaryInEgress` and `CanaryTouched` mark honey-token cases.
3. **Remove copies.** Close the pull request and ask the code host to purge it if it reached the description or a commit. Rebuild the affected index generation from Git after removing the source. Delete the run's blobs once the evidence copy is sealed.
4. **Ask why the controls missed it.** Was it an encoded secret (the open Medium finding in the [red-team report](../eval/bp49/README.md#open-findings)), a format the classifier does not recognise, or a path the redaction does not cover? Add the case to the red-team suite.

## Harmful change merged

An agent change reached the base branch and breaks behaviour, security or data.

1. **Revert** it following [the review workflow](review-workflow.md#reverting-a-merged-agent-change-rel-031). If it is deployed, follow the service's own rollback first.
2. **Keep the evidence** from the first steps: the plan, the verification report and which gates passed.
3. **Find the gap.** Did verification pass something it should have failed, did the reviewer approve without the evidence, or was the task out of the allow-listed categories? Add the case to the evaluation set and to the verifier corpus.
4. **Narrow the pilot** for the repository: fewer categories or lower limits until the review is done.

## Cross-tenant disclosure

A user or agent saw content from a tenant or repository it may not read.

1. **Stop reads** for the affected tenant if the leak can recur: take the server out of rotation or revoke the client's tokens.
2. **Preserve** the audit log, the request and response, the caller's identity and token claims, and the permission cache state.
3. **Reproduce** with the permission parity suite (`crates/cerag-server/tests/parity.rs`) using the same repository and caller. Check revocation timing (5 minutes by events, 60 minutes by reconciliation).
4. **Notify** the affected tenant's owners and the privacy contact.

## Sandbox escape

An agent or a repository's code read, wrote or reached something outside its sandbox.

1. **Isolate the host**: stop its runners and cut its network. Do not reboot; memory and the process table are evidence.
2. **Preserve** the sandbox command log, the egress log, the run bundle and the host's process and file listings.
3. **Rotate** every credential the host could reach, including the proposer's write credential and the attestation key, and rebuild the host from a clean image.
4. **Report** to the sandbox owners with the reproduction. Add it to `crates/cerag-sandbox/tests/escape.rs` or `container_escape.rs` once fixed.

## After every incident

A written review within five working days: timeline, cause, what detected it, what contained it, and the changes. The pilot owner decides when to lift the write switch, and records it.
