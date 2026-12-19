#!/usr/bin/env python3
"""Build docs/architecture/explorer.html from the architecture chapters.

The explorer is one self-contained HTML page. This script reads every chapter,
turns its Mermaid diagrams into layout data, gathers crate and file statistics
from the Git index, re-checks every relative link and line anchor in the
chapters against the working tree, and injects all of it into template.html.

    python3 docs/architecture/explorer/build.py
"""

import html
import json
import os
import re
import subprocess
import sys
import tomllib

HERE = os.path.dirname(os.path.abspath(__file__))
ARCH = os.path.dirname(HERE)
ROOT = os.path.dirname(os.path.dirname(ARCH))
OUT = os.path.join(ARCH, "explorer.html")
TEMPLATE = os.path.join(HERE, "template.html")

LINK = re.compile(r"\[([^\]]+)\]\(([^)\s]+)\)")
INLINE = re.compile(r"`([^`]+)`|\[([^\]]+)\]\(([^)\s]+)\)|\*\*(.+?)\*\*")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def chapter_files():
    names = sorted(n for n in os.listdir(ARCH) if re.match(r"\d\d-.*\.md$", n))
    return [os.path.join(ARCH, n) for n in names]


def gh_slug(title):
    s = title.strip().lower()
    s = re.sub(r"[^\w\- ]", "", s)
    return s.replace(" ", "-")


# ---------------------------------------------------------------- links


class Links:
    """Rewrites document links to in-page anchors or repository URLs."""

    def __init__(self, repo_url, sha):
        self.repo_url = repo_url
        self.sha = sha
        self.anchor = {}  # (file, github slug) -> section id
        self.chapter = {}  # file -> chapter id

    def href(self, target):
        if re.match(r"[a-z]+:", target):
            return target
        path, _, frag = target.partition("#")
        if not path:
            return "#" + frag
        if path == "README.md":
            return "#top"
        if path in self.chapter:
            return "#" + self.anchor.get((path, frag), self.chapter[path])
        full = os.path.normpath(os.path.join(ARCH, path))
        rel = os.path.relpath(full, ROOT).replace(os.sep, "/")
        if not self.repo_url:
            return os.path.relpath(full, ARCH).replace(os.sep, "/") + (("#" + frag) if frag else "")
        kind = "tree" if os.path.isdir(full) else "blob"
        return f"{self.repo_url}/{kind}/{self.sha}/{rel}" + (("#" + frag) if frag else "")


def inline(text, links):
    """Markdown inline spans to HTML. Plain text is escaped."""
    out, pos = [], 0
    for m in INLINE.finditer(text):
        out.append(html.escape(text[pos:m.start()], quote=False))
        if m.group(1) is not None:
            out.append("<code>" + html.escape(m.group(1), quote=False) + "</code>")
        elif m.group(2) is not None:
            href = links.href(m.group(3))
            ext = href.startswith("http")
            out.append(
                f'<a href="{html.escape(href)}"'
                + (' target="_blank" rel="noopener"' if ext else "")
                + ">"
                + inline(m.group(2), links)
                + "</a>"
            )
        else:
            out.append("<strong>" + inline(m.group(4), links) + "</strong>")
        pos = m.end()
    out.append(html.escape(text[pos:], quote=False))
    return "".join(out)


# ---------------------------------------------------------------- mermaid

NODE = r'([A-Za-z_][\w]*)(?:\["(.*?)"\]|\{"(.*?)"\}|\("(.*?)"\))?'
EDGE = re.compile(
    r"^\s*" + NODE + r'\s*(<-->|-->)\s*(?:\|"?(.*?)"?\|\s*)?' + NODE + r"\s*$"
)
DECL = re.compile(r"^\s*" + NODE + r"\s*$")


def parse_flow(src):
    lines = src.split("\n")
    head = lines[0].split()
    g = {"kind": "flow", "dir": head[1] if len(head) > 1 else "TD", "nodes": [], "edges": [], "groups": []}
    seen = {}
    stack = []

    def node(nid, rect, diamond, rnd):
        label = rect or diamond or rnd
        if nid not in seen:
            seen[nid] = {"id": nid, "label": nid, "shape": "r", "group": stack[-1] if stack else None}
            g["nodes"].append(seen[nid])
        n = seen[nid]
        if label is not None:
            n["label"] = label
            n["shape"] = "d" if diamond is not None else "r"
        if stack and n["group"] is None:
            n["group"] = stack[-1]
        return nid

    for raw in lines[1:]:
        line = raw.strip()
        if not line:
            continue
        m = re.match(r'subgraph\s+(\w+)(?:\["(.*?)"\])?', line)
        if m:
            g["groups"].append({"id": m.group(1), "label": m.group(2) or m.group(1)})
            stack.append(m.group(1))
            continue
        if line == "end":
            stack.pop()
            continue
        m = EDGE.match(line)
        if m:
            a = node(m.group(1), m.group(2), m.group(3), m.group(4))
            b = node(m.group(7), m.group(8), m.group(9), m.group(10))
            g["edges"].append({"a": a, "b": b, "label": m.group(6) or "", "bi": m.group(5) == "<-->"})
            continue
        m = DECL.match(line)
        if m:
            node(m.group(1), m.group(2), m.group(3), m.group(4))
            continue
        raise ValueError("unparsed flowchart line: " + line)
    return g


def parse_sequence(src):
    seq = {"kind": "seq", "parts": [], "items": []}
    ids = {}
    for raw in src.split("\n")[1:]:
        line = raw.strip()
        if not line:
            continue
        m = re.match(r"participant\s+(\w+)(?:\s+as\s+(.*))?$", line)
        if m:
            ids[m.group(1)] = len(seq["parts"])
            seq["parts"].append({"id": m.group(1), "label": (m.group(2) or m.group(1)).strip()})
            continue
        m = re.match(r"(\w+)\s*(-->>|->>)\s*(\w+)\s*:\s*(.*)$", line)
        if m:
            for p in (m.group(1), m.group(3)):
                if p not in ids:
                    ids[p] = len(seq["parts"])
                    seq["parts"].append({"id": p, "label": p})
            seq["items"].append(
                {"t": "msg", "a": ids[m.group(1)], "b": ids[m.group(3)], "text": m.group(4), "reply": m.group(2) == "-->>"}
            )
            continue
        m = re.match(r"(alt|opt|loop|par|critical)\s*(.*)$", line)
        if m:
            seq["items"].append({"t": "open", "kind": m.group(1), "text": m.group(2)})
            continue
        m = re.match(r"else\s*(.*)$", line)
        if m:
            seq["items"].append({"t": "else", "text": m.group(1)})
            continue
        if line == "end":
            seq["items"].append({"t": "end"})
            continue
        raise ValueError("unparsed sequence line: " + line)
    return seq


CARD = {"||": "one", "|o": "zero or one", "o|": "zero or one", "}o": "many", "o{": "many", "}|": "one or more", "|{": "one or more"}


def parse_er(src):
    g = {"kind": "flow", "dir": "LR", "nodes": [], "edges": [], "groups": []}
    seen = set()
    for raw in src.split("\n")[1:]:
        m = re.match(r"\s*(\w+)\s+(\S\S)--(\S\S)\s+(\w+)\s*:\s*(\w+)", raw)
        if not m:
            continue
        a, la, rb, b, verb = m.groups()
        for n in (a, b):
            if n not in seen:
                seen.add(n)
                words = [w if w in ("CI",) else w.lower() for w in n.split("_")]
                label = " ".join(words)
                g["nodes"].append({"id": n, "label": label[0].upper() + label[1:], "shape": "e", "group": None})
        g["edges"].append({"a": a, "b": b, "label": f"{verb.replace('_', ' ')} · {CARD[la]} to {CARD[rb]}", "bi": False})
    return g


def parse_mermaid(src):
    first = src.split("\n", 1)[0].strip()
    if first.startswith("flowchart") or first.startswith("graph"):
        return parse_flow(src)
    if first.startswith("sequenceDiagram"):
        return parse_sequence(src)
    if first.startswith("erDiagram"):
        return parse_er(src)
    raise ValueError("unknown diagram: " + first)


# ---------------------------------------------------------------- markdown


def parse_table(rows, links):
    cells = [[c.strip() for c in r.strip().strip("|").split("|")] for r in rows]
    head, body = cells[0], cells[2:]
    align = ["r" if c.strip().endswith(":") and not c.strip().startswith(":") else "" for c in cells[1]]
    return {
        "t": "table",
        "head": [inline(c, links) for c in head],
        "rows": [[inline(c, links) for c in r] for r in body],
        "align": align,
    }


def parse_sources(line, links):
    return [{"label": label.strip("`"), "href": links.href(target)} for label, target in LINK.findall(line)]


def is_link_list(line):
    return bool(re.fullmatch(r"(\[[^\]]+\]\([^)\s]+\)(, )?)+\.?", line.strip()))


def parse_chapter(path, links):
    text = open(path, encoding="utf-8").read()
    lines = text.split("\n")
    num = int(os.path.basename(path)[:2])
    title = re.sub(r"^#\s*\d+\.\s*", "", lines[0])
    title = title.replace("Low-level design · ", "")
    ch = {"id": f"c{num}", "num": num, "title": title, "file": os.path.basename(path), "intro": [], "sections": []}
    cur = None
    heading = None
    i = 1
    while i < len(lines):
        line = lines[i]
        s = line.strip()
        target = cur["blocks"] if cur else ch["intro"]
        if s.startswith("[Architecture index]") or not s:
            i += 1
            continue
        m = re.match(r"##\s+(\d+)\.(\d+)\s+(.*)$", s)
        if m:
            cur = {
                "id": f"s{m.group(1)}-{m.group(2)}",
                "num": f"{m.group(1)}.{m.group(2)}",
                "title": m.group(3),
                "blocks": [],
            }
            ch["sections"].append(cur)
            heading = None
            i += 1
            continue
        m = re.match(r"(#{3,4})\s+(.*)$", s)
        if m:
            heading = m.group(2)
            target.append({"t": "h", "level": len(m.group(1)), "text": inline(heading, links), "plain": heading})
            i += 1
            continue
        if s.startswith("```"):
            lang = s[3:].strip()
            j = i + 1
            while not lines[j].strip().startswith("```"):
                j += 1
            body = "\n".join(lines[i + 1:j])
            if lang == "mermaid":
                d = parse_mermaid(body)
                d["title"] = heading or (cur["title"] if cur else title)
                target.append({"t": "diagram", "d": d})
            else:
                target.append({"t": "code", "lang": lang, "text": body})
            i = j + 1
            continue
        if s.startswith("|"):
            j = i
            while j < len(lines) and lines[j].strip().startswith("|"):
                j += 1
            target.append(parse_table(lines[i:j], links))
            i = j
            continue
        if s.startswith("Source:"):
            target.append({"t": "src", "items": parse_sources(s, links)})
            i += 1
            continue
        if is_link_list(s):
            target.append({"t": "src", "items": parse_sources(s, links)})
            i += 1
            continue
        target.append({"t": "p", "html": inline(s, links)})
        i += 1
    return ch


# ---------------------------------------------------------------- coverage


def coverage(path, links):
    """Crate dependency rows, implementation files and the 9.1 and 9.4 blocks."""
    text = open(path, encoding="utf-8").read()
    deps, files, extra = {}, [], []
    crate = None
    section = None
    lines = text.split("\n")
    i = 0
    while i < len(lines):
        s = lines[i].strip()
        m = re.match(r"##\s+(\d+\.\d+)\s+(.*)$", s)
        if m:
            section = m.group(1)
            if section in ("9.1", "9.4"):
                extra.append({"num": section, "title": m.group(2), "blocks": []})
            i += 1
            continue
        m = re.match(r"###\s+(cerag-[\w-]+)$", s)
        if m:
            crate = m.group(1)
            i += 1
            continue
        if section == "9.2":
            m = re.match(r"\| \[`(cerag-[\w-]+)`\]\([^)]+\) \| §(\d+\.\d+) [^|]+\| (.+) \|$", s)
            if m:
                deps[m.group(1)] = {"sec": "s" + m.group(2).replace(".", "-"), "deps": re.findall(r"`(cerag-[\w-]+)`", m.group(3))}
        elif section == "9.3":
            m = re.match(r"\| \[`([^`]+)`\]\(([^)]+)\) \| §(\d+\.\d+) [^|]+\| (.*) \|$", s)
            if m and crate:
                files.append({
                    "crate": crate,
                    "path": m.group(1),
                    "href": links.href(m.group(2)),
                    "sec": "s" + m.group(3).replace(".", "-"),
                    "html": inline(m.group(4), links),
                })
        elif section in ("9.1", "9.4") and s:
            blocks = extra[-1]["blocks"]
            if s.startswith("|"):
                j = i
                while j < len(lines) and lines[j].strip().startswith("|"):
                    j += 1
                blocks.append(parse_table(lines[i:j], links))
                i = j
                continue
            m = re.match(r"(#{3,4})\s+(.*)$", s)
            if m:
                blocks.append({"t": "h", "level": len(m.group(1)), "text": inline(m.group(2), links), "plain": m.group(2)})
            elif not s.startswith("[Architecture index]"):
                blocks.append({"t": "p", "html": inline(s, links)})
        i += 1
    return deps, files, extra


def crate_stats():
    tracked = git("ls-files", "crates").split("\n")
    stats = {}
    for f in tracked:
        m = re.match(r"crates/([^/]+)/(src/.*|build\.rs)$", f)
        if not m or not f.endswith((".rs", ".py")):
            continue
        st = stats.setdefault(m.group(1), {"files": 0, "lines": 0})
        st["files"] += 1
        with open(os.path.join(ROOT, f), encoding="utf-8", errors="replace") as fh:
            st["lines"] += sum(1 for _ in fh)
    return stats


def check(chapters_paths, deps):
    """Re-run the link, anchor and manifest checks of the code review."""
    links = anchors = anchors_ok = 0
    broken = []
    for p in chapters_paths + [os.path.join(ARCH, "README.md")]:
        text = open(p, encoding="utf-8").read()
        for label, target in LINK.findall(text):
            if re.match(r"[a-z]+:", target) or target.startswith("#"):
                continue
            path, _, frag = target.partition("#")
            full = os.path.normpath(os.path.join(ARCH, path))
            if not os.path.exists(full):
                broken.append(target)
                continue
            links += 1
            m = re.match(r"L(\d+)$", frag)
            if m and os.path.isfile(full):
                anchors += 1
                src = open(full, encoding="utf-8", errors="replace").read().split("\n")
                sym = label.strip("`").split(" · ", 1)[-1].strip()
                n = int(m.group(1))
                if n <= len(src) and sym in src[n - 1]:
                    anchors_ok += 1
                else:
                    broken.append(target)
    dep_ok = 0
    for crate, row in deps.items():
        cargo = tomllib.load(open(os.path.join(ROOT, "crates", crate, "Cargo.toml"), "rb"))
        real = {k for k in cargo.get("dependencies", {}) if k.startswith("cerag-")}
        if real == set(row["deps"]):
            dep_ok += 1
    return {"links": links, "anchors": anchors, "anchorsOk": anchors_ok, "broken": broken, "depRows": len(deps), "depOk": dep_ok}


def boundaries(ch1):
    """Crate groups from the boundary table of section 1.2."""
    for s in ch1["sections"]:
        if s["num"] != "1.2":
            continue
        for b in s["blocks"]:
            if b["t"] == "table" and "Boundary" in b["head"][0]:
                return [
                    {"label": re.sub("<[^>]+>", "", r[0]), "crates": re.findall(r"<code>(cerag-[\w-]+)</code>", r[1])}
                    for r in b["rows"]
                ]
    return []


def main():
    readme = open(os.path.join(ARCH, "README.md"), encoding="utf-8").read()
    sha = re.search(r"Source baseline \| `([0-9a-f]{40})`", readme).group(1)
    try:
        origin = git("remote", "get-url", "origin")
    except subprocess.CalledProcessError:
        origin = ""
    m = re.match(r"(?:https://github\.com/|git@github\.com:)([^/]+/[^/.]+?)(?:\.git)?$", origin)
    repo_url = f"https://github.com/{m.group(1)}" if m else ""
    links = Links(repo_url, sha)

    paths = chapter_files()
    for p in paths:
        name = os.path.basename(p)
        num = int(name[:2])
        links.chapter[name] = f"c{num}"
        for line in open(p, encoding="utf-8"):
            hm = re.match(r"##\s+(\d+)\.(\d+)\s+(.*)$", line.strip())
            if hm:
                sid = f"s{hm.group(1)}-{hm.group(2)}"
                # 9.2 and 9.3 are drawn as the interactive crate explorer.
                if sid in ("s9-2", "s9-3"):
                    sid = "c9"
                links.anchor[(name, gh_slug(line.strip()[3:]))] = sid

    chapters = [parse_chapter(p, links) for p in paths if not os.path.basename(p).startswith("09")]
    cov_path = [p for p in paths if os.path.basename(p).startswith("09")][0]
    deps, files, extra = coverage(cov_path, links)
    stats = crate_stats()
    checks = check(paths, deps)
    diagrams = sum(1 for c in chapters for s in [{"blocks": c["intro"]}] + c["sections"] for b in s["blocks"] if b["t"] == "diagram")

    meta = {}
    for row in re.findall(r"^\| ([^|]+) \| ([^|]+) \|$", readme, re.M):
        meta[row[0].strip()] = row[1].strip()

    data = {
        "sha": sha,
        "repoUrl": repo_url,
        "meta": {k: inline(v, links) for k, v in meta.items() if k not in ("Document property",) and not set(k) <= {"-"}},
        "chapters": chapters,
        "crates": {c: {**stats.get(c, {"files": 0, "lines": 0}), **deps.get(c, {"sec": "", "deps": []})} for c in sorted(set(stats) | set(deps))},
        "groups": boundaries(chapters[0]),
        "files": files,
        "coverage": extra,
        "checks": checks,
        "diagrams": diagrams,
    }
    payload = json.dumps(data, ensure_ascii=False, separators=(",", ":")).replace("</", "<\\/")
    page = open(TEMPLATE, encoding="utf-8").read().replace("/*__DATA__*/null", payload)
    with open(OUT, "w", encoding="utf-8") as fh:
        fh.write(page)
    print(f"wrote {os.path.relpath(OUT, ROOT)}: {len(chapters)} chapters, {diagrams} diagrams, "
          f"{len(files)} files, {len(data['crates'])} crates")
    print(f"checks: {checks['links']} links resolve, {checks['anchorsOk']}/{checks['anchors']} line anchors, "
          f"{checks['depOk']}/{checks['depRows']} dependency rows match Cargo.toml")
    if checks["broken"]:
        print("broken:", *checks["broken"], sep="\n  ")
        sys.exit(1)


if __name__ == "__main__":
    main()
