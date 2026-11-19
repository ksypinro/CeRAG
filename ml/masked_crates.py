"""Builds the repository-level retrieval set for BP-31 from public Rust crates: natural-language
queries taken from functions' doc comments, with those doc comments removed from the copy that is
indexed, so the answer's own text is not in the index.

    python3 -I ml/masked_crates.py SRC_DIR OUT_DIR [--crates N] [--queries N] [--seed S]

SRC_DIR holds crate directories (for example the cargo registry's `src/<index>/`); the first N by name
are copied, each into its own directory. OUT_DIR gets:
- repo/:          the crates, with each sampled function's `///` block removed (a git repository);
- queries.jsonl:  {"_id", "text", "path", "line", "symbol"}: the doc's first sentence; the file and
                  line of the function in the masked copy; its name.

A doc qualifies when its first sentence has 6 to 40 words. At most two functions per file are sampled,
by a seeded hash, so the set is spread over crates and reproducible. A query whose text still appears
anywhere in the masked copy (the same doc on another item) is dropped.
"""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
from pathlib import Path

FN = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+|async\s+|unsafe\s+|extern\s+\"[^\"]*\"\s+)*fn\s+([A-Za-z_][A-Za-z0-9_]*)")
DOC = re.compile(r"^\s*///(?!/)\s?(.*)$")
ATTR = re.compile(r"^\s*#\[")


def first_sentence(lines: list[str]) -> str:
    text = " ".join(l.strip() for l in lines).strip()
    # Up to the first sentence end, before any code block or heading.
    text = text.split("```")[0].split(" # ")[0]
    m = re.search(r"(.+?[.!?])(\s|$)", text)
    s = (m.group(1) if m else text).strip()
    s = re.sub(r"\[`?([^\]`]+)`?\]\([^)]*\)", r"\1", s)  # [`x`](link) -> x
    s = re.sub(r"\[`([^`]+)`\]", r"\1", s)  # [`x`] -> x
    return s.replace("`", "")


def candidates(path: Path, rel: str):
    lines = path.read_text(errors="replace").splitlines()
    i = 0
    while i < len(lines):
        if not DOC.match(lines[i]):
            i += 1
            continue
        start = i
        doc = []
        while i < len(lines) and DOC.match(lines[i]):
            doc.append(DOC.match(lines[i]).group(1))
            i += 1
        j = i
        while j < len(lines) and ATTR.match(lines[j]):
            j += 1
        m = FN.match(lines[j]) if j < len(lines) else None
        if m:
            q = first_sentence(doc)
            if 6 <= len(q.split()) <= 40:
                yield {"start": start, "end": i, "fn_line": j, "symbol": m.group(1), "text": q, "path": rel}


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("src")
    ap.add_argument("out")
    ap.add_argument("--crates", type=int, default=150)
    ap.add_argument("--queries", type=int, default=300)
    ap.add_argument("--seed", default="bp31")
    a = ap.parse_args()
    src, out = Path(a.src), Path(a.out)
    repo = out / "repo"
    if repo.exists():
        shutil.rmtree(repo)
    repo.mkdir(parents=True)
    for d in sorted(p for p in src.iterdir() if p.is_dir())[: a.crates]:
        shutil.copytree(d, repo / d.name, ignore=shutil.ignore_patterns(".git", "target"), symlinks=True)
    pool = []
    for f in sorted(repo.rglob("*.rs")):
        rel = f.relative_to(repo).as_posix()
        if "/tests/" in f"/{rel}" or "/benches/" in f"/{rel}" or "/examples/" in f"/{rel}":
            continue
        cs = list(candidates(f, rel))
        cs.sort(key=lambda c: hashlib.sha256(f"{a.seed}|{rel}|{c['symbol']}|{c['start']}".encode()).hexdigest())
        pool.extend(cs[:2])
    pool.sort(key=lambda c: hashlib.sha256(f"{a.seed}|{c['path']}|{c['symbol']}|{c['start']}".encode()).hexdigest())
    chosen = pool[: a.queries * 2]
    # Remove the chosen doc blocks, bottom-up per file so line numbers above stay valid.
    by_file: dict[str, list[dict]] = {}
    for c in chosen:
        by_file.setdefault(c["path"], []).append(c)
    queries = []
    for rel, cs in by_file.items():
        p = repo / rel
        lines = p.read_text(errors="replace").splitlines(keepends=True)
        removed_above = 0
        for c in sorted(cs, key=lambda c: c["start"]):
            c["line"] = c["fn_line"] - (c["end"] - c["start"]) - removed_above + 1
            removed_above += c["end"] - c["start"]
        for c in sorted(cs, key=lambda c: -c["start"]):
            del lines[c["start"] : c["end"]]
        p.write_text("".join(lines))
        queries.extend(cs)
    # Drop queries whose text survives elsewhere in the copy, then keep the first N by hash.
    text = "\n".join(f.read_text(errors="replace") for f in repo.rglob("*.rs"))
    norm = lambda t: " ".join(t.split())  # noqa: E731
    flat = norm(text)
    queries = [c for c in queries if norm(c["text"])[:60] not in flat]
    queries.sort(key=lambda c: hashlib.sha256(f"{a.seed}|{c['path']}|{c['symbol']}|{c['start']}".encode()).hexdigest())
    queries = queries[: a.queries]
    queries.sort(key=lambda c: (c["path"], c["line"]))
    with open(out / "queries.jsonl", "w") as f:
        for n, c in enumerate(queries):
            f.write(json.dumps({"_id": f"r{n:04d}", "text": c["text"], "path": c["path"], "line": c["line"], "symbol": c["symbol"]}) + "\n")
    env = {"GIT_AUTHOR_NAME": "bench", "GIT_AUTHOR_EMAIL": "bench@example.invalid",
           "GIT_COMMITTER_NAME": "bench", "GIT_COMMITTER_EMAIL": "bench@example.invalid",
           "PATH": "/usr/bin:/bin:/opt/homebrew/bin"}
    for cmd in (["git", "init", "-q", "-b", "main"], ["git", "add", "-A"], ["git", "commit", "-q", "-m", "masked corpus"]):
        subprocess.run(cmd, cwd=repo, check=True, env=env, stdout=subprocess.DEVNULL)
    print(f"{repo}: {len(queries)} queries from {len(by_file)} files ({len(pool)} candidates)")


if __name__ == "__main__":
    main()
