"""Fetches a SWE-bench Lite subset for the BP-32 issue-localisation trial: the issues of a few small
Python repositories, with the files each gold patch changes, and partial clones of those repositories
(blobs fetched on demand at each issue's base commit).

    python3 -I ml/fetch_swebench.py [OUT_DIR] [--repos owner/name,...]

Default repositories: pytest-dev/pytest, pylint-dev/pylint, psf/requests. OUT_DIR (default
eval/data/swebench, git-ignored) gets issues.jsonl ({"_id", "repo", "base_commit", "text", "gold"})
and repos/<name>/. Public data, used for evaluation only, never committed.
"""

import argparse
import json
import re
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

DATASET = "princeton-nlp/SWE-bench_Lite"
API = "https://datasets-server.huggingface.co"


def get(path: str, **params) -> dict:
    url = f"{API}/{path}?" + urllib.parse.urlencode({"dataset": DATASET, **params})
    for attempt in range(8):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "cerag-eval"})
            with urllib.request.urlopen(req, timeout=60) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            if attempt == 7 or e.code not in (429, 500, 502, 503, 504):
                raise
            time.sleep(min(int(e.headers.get("Retry-After") or 0) or 5 * 2**attempt, 120))
    raise AssertionError("unreachable")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("out", nargs="?", default="eval/data/swebench")
    ap.add_argument("--repos", default="pytest-dev/pytest,pylint-dev/pylint,psf/requests")
    a = ap.parse_args()
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    wanted = set(a.repos.split(","))
    rows, offset, total = [], 0, None
    while total is None or offset < total:
        page = get("rows", config="default", split="test", offset=offset, length=100)
        total = page["num_rows_total"]
        rows += [r["row"] for r in page["rows"]]
        offset += 100
        time.sleep(1.0)
    issues = []
    for r in rows:
        if r["repo"] not in wanted:
            continue
        gold = sorted(set(re.findall(r"^diff --git a/(\S+) b/", r["patch"], re.M)))
        issues.append({"_id": r["instance_id"], "repo": r["repo"], "base_commit": r["base_commit"],
                       "text": r["problem_statement"], "gold": gold, "created_at": r.get("created_at")})
    with open(out / "issues.jsonl", "w") as f:
        for i in issues:
            f.write(json.dumps(i) + "\n")
    for repo in sorted(wanted):
        dest = out / "repos" / repo.split("/")[1]
        if not dest.exists():
            dest.parent.mkdir(parents=True, exist_ok=True)
            subprocess.run(["git", "clone", "-q", "--filter=blob:none", "--no-checkout",
                            f"https://github.com/{repo}.git", str(dest)], check=True)
    print(f"{out}: {len(issues)} issues from {len(wanted)} repositories")


if __name__ == "__main__":
    main()
