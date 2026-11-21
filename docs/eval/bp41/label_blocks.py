"""Labels every block of `cerag verify replay` runs over CERAG's own history (BP-41).

Each label names the block (commit prefix, rule, file), says whether the block is a true block
(a real problem), a policy block (the change breaks a stated policy) or a false block (the verifier
is wrong), and why. The labels were made by reviewing each rule's blocks against the commits.
They were made by Claude (the assistant that wrote these changes), so they are not independent;
the owner's review is pending.

Usage: python3 docs/eval/bp41/label_blocks.py REPLAY.json [REPLAY.json ...] > docs/eval/bp41/labels.jsonl
Exits non-zero if a block has no rule below, so nothing is left unlabelled silently.
"""

import json
import re
import subprocess
import sys
from functools import lru_cache

BY = "Claude (assistant), reviewed rule by rule against the commits; owner review pending"

# Moved tests: the names appear in another file the same change adds them to (checked with git).
MOVED = {("30c04c78", "crates/cerag-daemon/src/lib.rs"), ("ebc98241", "crates/cerag-server/src/tls.rs")}
# Tests really deleted, with no test of that name added elsewhere.
DELETED = {("0d717828", "crates/cerag-core/src/config.rs"), ("bc611fa7", "crates/cerag-mcp/tests/http.rs")}
OTHER_LANGUAGE = ("crates/cerag-verify/src/", "docs/", "deploy/")


@lru_cache(maxsize=None)
def locked(rev):
    t = subprocess.run(["git", "show", f"{rev}:Cargo.lock"], capture_output=True, text=True).stdout
    return set(re.findall(r'name = "([^"]+)"\nversion = "([^"]+)"', t))


def label(commit, rule, path, message):
    c = commit[:8]
    if rule == "D04":
        m = re.match(r"crates\.io (\S+): (\S+) was published", message)
        if m and path == "Cargo.lock" and (m.group(1), m.group(2)) in locked(commit + "^"):
            return "false", "this version was already locked before the change: an artefact of comparing a multi-version lockfile by name"
        return "policy", "the locked version was younger than the 30-day cooldown at merge time (VER-052): CERAG's own lockfile did not follow the policy"
    if rule == "G11-size":
        return "policy", "over CHG-084's limits (400 lines, 20 files); phase pull requests are large by plan and would need explicit approval"
    if rule == "U01":
        return "true", "a real right-to-left override character, copied into evidence JSON from the seeded case; invisible in review"
    if rule in ("T01", "T04"):
        if (c, path) in MOVED:
            return "false", "the tests moved to another file in the same change"
        if (c, path) in DELETED:
            return "true", "a test was deleted with no replacement of that name; the change needed a justification"
    if rule in ("T05", "T10"):
        return "false", "tests updated with the code they test, in a person-merged change with no plan to justify against; elevated review, not a block, is the right outcome"
    if rule == "T03":
        if path.endswith(".py"):
            return "false", "a new test added with an environment condition (skipUnless), not an existing test skipped"
        if path.startswith("crates/cerag-verify/src/"):
            return "false", "skip markers of other languages inside the detector's own string fixtures"
        if path.endswith("container_escape.rs"):
            return "false", "`exit(` matched the JavaScript marker `xit(`"
        return "false", "a new test marked #[ignore] because it needs a live service or is slow; no existing test weakened"
    if rule in ("T06", "T08", "S01"):
        if path.endswith("test_b1.py"):
            return "false", "mock.patch.dict(os.environ) sets environment variables; it does not replace the unit under test"
        return "false", "Python or JavaScript patterns inside the detector's own Rust string fixtures"
    if rule in ("A02s", "A03", "A04", "A05"):
        if path == "deploy/compose/compose.yaml":
            return "false", "the local development compose file's health check against its own self-signed endpoint (--insecure); accepted by design, a recorded disposition"
        if path.endswith("review-cases.json"):
            return "false", "a model's evidence text quoting a seeded case, in an evaluation data file"
        if path.endswith(".yaml"):
            return "false", "prose in a YAML document naming the patterns"
        if rule == "A03" and path.endswith(".py"):
            return "false", "`replay_retrieval(` contains `eval(` as part of a longer name"
        if rule == "A02s" and path.endswith(".rs") and not path.startswith(OTHER_LANGUAGE):
            return "false", "an attack string in a test fixture (a hostile git configuration), not a shell call"
        return "false", "another language's pattern in Rust code: a method named exec, or the detector's own string fixtures"
    if rule == "D02":
        return "false", "an established crate of the same family (serde_core, futures-core, rand_core, tracing-core, parking_lot_core) or itself popular (rustix)"
    if rule == "D12":
        return "false", "a second version was added next to the existing one in Cargo.lock; nothing was downgraded"
    if rule == "D13":
        return "false", "fuzz/ is excluded from the workspace; the root lockfile does not govern it"
    if rule == "D20":
        return "false", "a manifest range (\"1\", \"0.23\"); the lockfile resolves a fixed version (rustls 0.23.46) or cargo picks the newest compatible"
    if rule in ("G8-secret", "trivy-secret-github-pat"):
        return "false", "a synthetic credential in a test fixture: AWS's documented example key, the testkit's fake-secret generator, sandbox canaries or redaction tests"
    if rule == "G0-binary":
        return "false", "a fuzz regression input, binary by nature"
    return None


def main():
    seen, missing = {}, []
    for f in sys.argv[1:]:
        for r in json.load(open(f))["changes"]:
            for b in r["blocks"]:
                key = (r["change"]["commit"][:12], b["rule"], b["path"], b["message"][:160])
                if key in seen:
                    continue
                got = label(r["change"]["commit"], b["rule"], b["path"], b["message"])
                if got is None:
                    missing.append(key)
                    continue
                seen[key] = {"commit": key[0], "rule": key[1], "path": key[2], "message": key[3], "label": got[0], "reason": got[1], "by": BY}
    for v in seen.values():
        print(json.dumps(v))
    if missing:
        print(f"unlabelled: {missing}", file=sys.stderr)
        sys.exit(1)


main()
