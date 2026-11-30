"""One explicitly selected unittest or pytest case, inside CERAG's sandbox."""

import json
import os
import sys
import threading
import unittest

output, framework, path, qualified = sys.argv[1:]
root = os.getcwd()
hits = set()
calls = set()
paths = {}
overflow = False


def locate(frame):
    name = frame.f_code.co_filename
    if name not in paths:
        if len(paths) >= 20000:
            raise RuntimeError("too many source paths")
        full = os.path.abspath(name)
        paths[name] = os.path.relpath(full, root) if (
            not name.startswith("<") and full.startswith(root + os.sep)
            and not set(full[len(root) + 1:].split(os.sep)).intersection(
                (".venv", "venv", "node_modules", ".git")
            )
        ) else None
    return paths[name]


def reserve(values, entry):
    global overflow
    if len(hits) + len(calls) >= 8000 and entry not in values:
        overflow = True
    elif not overflow:
        values.add(entry)


def trace(frame, event, _arg):
    path = locate(frame)
    if path is None or overflow:
        return None
    if event == "line":
        reserve(hits, (path, frame.f_lineno))
    return trace


def profile(frame, event, _arg):
    if event != "call" or overflow or frame.f_back is None:
        return
    previous = frame.f_back
    a, b = locate(previous), locate(frame)
    if a is not None and b is not None:
        reserve(calls, (a, previous.f_lineno, previous.f_code.co_name,
                        b, frame.f_code.co_firstlineno, frame.f_code.co_name))


sys.path.insert(0, root)
if framework == "pytest":
    import pytest

sys.settrace(trace)
sys.setprofile(profile)
threading.settrace(trace)
threading.setprofile(profile)
try:
    if framework == "pytest":
        code = pytest.main([path + "::" + qualified.replace(".", "::"), "-q"])
    else:
        module = path[:-3].replace("/", ".")
        suite = unittest.defaultTestLoader.loadTestsFromName(module + "." + qualified)
        result = unittest.TextTestRunner().run(suite)
        code = 0 if result.testsRun == 1 and result.wasSuccessful() else 1
finally:
    sys.settrace(None)
    sys.setprofile(None)
    threading.settrace(None)
    threading.setprofile(None)
if code or overflow:
    raise SystemExit(code or 2)
with open(output, "x", encoding="utf-8") as handle:
    json.dump({
        "covered": [{"path": p, "line": l} for p, l in sorted(hits)],
        "calls": [{"from": {"path": p, "line": l}, "caller": a,
                   "to": {"path": q, "line": m}, "callee": b}
                  for p, l, a, q, m, b in sorted(calls)],
    }, handle)
