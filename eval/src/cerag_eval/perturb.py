"""Behaviour-preserving perturbations for contamination checks (EVAL-015, EVAL-025).

A large score drop on a perturbed copy of a task suggests the model memorised the original. BP-04
ships comment removal for Python, which can be done exactly with the tokenizer; identifier renames and
file moves need the code graph and arrive after BP-14.
"""

from __future__ import annotations

import io
import tokenize
from pathlib import Path


def strip_python_comments(source: str) -> str:
    """Removes `#` comments without changing line numbers or code."""
    out_lines = source.splitlines(keepends=True)
    try:
        tokens = list(tokenize.generate_tokens(io.StringIO(source).readline))
    except (tokenize.TokenError, SyntaxError, IndentationError):
        return source
    for tok in reversed(tokens):
        if tok.type == tokenize.COMMENT:
            row, col = tok.start
            line = out_lines[row - 1]
            newline = "\n" if line.endswith("\n") else ""
            out_lines[row - 1] = line[:col].rstrip() + newline
    return "".join(out_lines)


def strip_comments_in_tree(root: Path) -> int:
    """Strips comments from every Python file under `root`. Returns the number of files changed."""
    changed = 0
    for p in root.rglob("*.py"):
        if ".git" in p.parts:
            continue
        src = p.read_text(errors="replace")
        new = strip_python_comments(src)
        if new != src:
            p.write_text(new)
            changed += 1
    return changed
