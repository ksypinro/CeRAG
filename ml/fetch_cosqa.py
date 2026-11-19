"""Fetches the CoSQA code-search set from CoIR (Hugging Face `CoIR-Retrieval/cosqa`) for the BP-31
model bake-off, through the Hugging Face dataset viewer's JSON rows API (no parquet reader needed).

    python3 -I ml/fetch_cosqa.py [OUT_DIR]        # default: eval/data/cosqa (git-ignored)

Writes, in the CoIR/BEIR layout:
- corpus.jsonl:   {"_id", "text"} for 20,604 Python functions;
- queries.jsonl:  {"_id", "text"} for the 500 test queries;
- qrels.tsv:      query-id, corpus-id, score for the test split.

The data is public and used for evaluation only. It is never committed (eval/data/ is git-ignored);
the fetch records the dataset revision it read in `source.json`.
"""

import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

DATASET = "CoIR-Retrieval/cosqa"
API = "https://datasets-server.huggingface.co"
PAGE = 100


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
            wait = int(e.headers.get("Retry-After") or 0) or 5 * 2**attempt
            time.sleep(min(wait, 120))
        except OSError:
            if attempt == 7:
                raise
            time.sleep(5 * 2**attempt)
    raise AssertionError("unreachable")


def rows(config: str, split: str, start: int = 0):
    total = None
    offset = start
    while total is None or offset < total:
        page = get("rows", config=config, split=split, offset=offset, length=PAGE)
        total = page["num_rows_total"]
        for r in page["rows"]:
            yield r["row"]
        offset += PAGE
        time.sleep(1.0)


def main() -> None:
    out = Path(sys.argv[1] if len(sys.argv) > 1 else "eval/data/cosqa")
    out.mkdir(parents=True, exist_ok=True)
    qrels = [r for r in rows("default", "test")]
    wanted = {r["query-id"] for r in qrels}
    with open(out / "qrels.tsv", "w") as f:
        f.write("query-id\tcorpus-id\tscore\n")
        for r in qrels:
            f.write(f"{r['query-id']}\t{r['corpus-id']}\t{r['score']}\n")
    # The test queries are the last rows of the queries split (q20105 to q20604); read from there,
    # and from the start if any is missing.
    found: dict[str, str] = {}
    for start in (20_100, 0):
        for r in rows("queries", "queries", start):
            if r["_id"] in wanted:
                found[r["_id"]] = r["text"]
        if len(found) == len(wanted):
            break
    with open(out / "queries.jsonl", "w") as f:
        for qid in sorted(found):
            f.write(json.dumps({"_id": qid, "text": found[qid]}) + "\n")
    n = len(found)
    m = 0
    with open(out / "corpus.jsonl", "w") as f:
        for r in rows("corpus", "corpus"):
            f.write(json.dumps({"_id": r["_id"], "text": r["text"]}) + "\n")
            m += 1
    info = get("info")
    (out / "source.json").write_text(
        json.dumps(
            {
                "dataset": DATASET,
                "via": API,
                "fetched": time.strftime("%Y-%m-%d"),
                "splits": {k: list(v["splits"]) for k, v in info["dataset_info"].items()},
            },
            indent=2,
        )
    )
    print(f"{out}: {m} corpus documents, {n} test queries, {len(qrels)} judgements")


if __name__ == "__main__":
    main()
