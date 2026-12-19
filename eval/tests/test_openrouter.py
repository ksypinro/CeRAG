"""The OpenRouter client of the in-house harness (BP-58): Messages API turns in, chat completions out,
and back, against a local stand-in server. No network, no key."""

import json
import os
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from unittest import mock

from cerag_eval.model import (AnthropicClient, OpenRouterClient, client_for, from_chat_choice,
                              to_chat_messages)


class TranslationTests(unittest.TestCase):
    def test_tool_turns_become_tool_calls_and_tool_messages_in_order(self):
        messages = [
            {"role": "user", "content": "Where is the proxy bypass decided?"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "Searching."},
                {"type": "tool_use", "id": "c1", "name": "search", "input": {"query": "no_proxy"}}]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "c1", "content": [{"type": "text", "text": "utils.py:701"}]},
                {"type": "text", "text": "Budget: 3 calls left."}]},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "c2", "name": "open", "input": {"citation": "x"}}]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "c2", "content": "not found", "is_error": True}]},
        ]
        out = to_chat_messages("You are an agent.", messages)
        self.assertEqual([m["role"] for m in out], ["system", "user", "assistant", "tool", "user", "assistant", "tool"])
        self.assertEqual(out[2]["content"], "Searching.")
        self.assertEqual(out[2]["tool_calls"][0]["function"], {"name": "search", "arguments": '{"query": "no_proxy"}'})
        self.assertEqual(out[3], {"role": "tool", "tool_call_id": "c1", "content": "utils.py:701"})
        self.assertEqual(out[4]["content"], "Budget: 3 calls left.")
        self.assertIsNone(out[5]["content"])
        self.assertEqual(out[6]["content"], "Error: not found")

    def test_replies_map_back_with_usage_and_stop_reasons(self):
        r = from_chat_choice({
            "choices": [{"finish_reason": "tool_calls", "message": {"content": "", "tool_calls": [
                {"id": "a", "type": "function", "function": {"name": "search", "arguments": '{"query": "x"}'}},
                {"id": "b", "type": "function", "function": {"name": "open", "arguments": "{not json"}}]}}],
            "usage": {"prompt_tokens": 1200, "completion_tokens": 30, "prompt_tokens_details": {"cached_tokens": 1000}}})
        self.assertEqual(r.stop_reason, "tool_use")
        self.assertEqual([u["input"] for u in r.tool_uses], [{"query": "x"}, {"_unparsed": "{not json"}])
        self.assertEqual((r.input_tokens, r.output_tokens, r.cache_read_tokens), (1200, 30, 1000))
        done = from_chat_choice({"choices": [{"finish_reason": "stop", "message": {"content": "src/a.py"}}]})
        self.assertEqual((done.stop_reason, done.text), ("end_turn", "src/a.py"))
        cut = from_chat_choice({"choices": [{"finish_reason": "length", "message": {"content": "src/"}}]})
        self.assertEqual(cut.stop_reason, "max_tokens")

    def test_provider_ids_choose_the_client(self):
        with mock.patch.dict(os.environ, {"CERAG_KEY_OPENROUTER": "k", "ANTHROPIC_API_KEY": "k"}):
            self.assertIsInstance(client_for("deepseek/deepseek-v4.1-flash"), OpenRouterClient)
            self.assertIsInstance(client_for("claude-haiku-5-5"), AnthropicClient)
        with mock.patch.dict(os.environ, {}, clear=True):
            with self.assertRaises(RuntimeError):
                OpenRouterClient("deepseek/deepseek-v4.1-flash")


class StandIn(BaseHTTPRequestHandler):
    seen: list = []

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        StandIn.seen.append((self.path, self.headers.get("authorization"), body))
        reply = {"choices": [{"finish_reason": "tool_calls", "message": {"content": None, "tool_calls": [
            {"id": "t1", "type": "function", "function": {"name": "search", "arguments": '{"query": "proxy"}'}}]}}],
            "usage": {"prompt_tokens": 50, "completion_tokens": 5, "cost": 0.0000125}}
        data = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *a):
        pass


class StandInTests(unittest.TestCase):
    def test_a_request_reaches_the_chat_endpoint_with_tools_and_the_key(self):
        srv = HTTPServer(("127.0.0.1", 0), StandIn)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            c = OpenRouterClient("deepseek/deepseek-v4.1-flash", api_key="stand-in",
                                 base=f"http://127.0.0.1:{srv.server_port}")
            tools = [{"name": "search", "description": "Search code.",
                      "input_schema": {"type": "object", "properties": {"query": {"type": "string"}}}}]
            r = c.complete("sys", [{"role": "user", "content": "q"}], tools=tools, max_tokens=256)
        finally:
            srv.shutdown()
        path, auth, body = StandIn.seen[-1]
        self.assertEqual(path, "/v1/chat/completions")
        self.assertEqual(auth, "Bearer stand-in")
        self.assertEqual(body["model"], "deepseek/deepseek-v4.1-flash")
        self.assertEqual(body["max_tokens"], 256)
        self.assertEqual(body["tools"][0]["function"]["parameters"]["properties"]["query"]["type"], "string")
        self.assertEqual(r.tool_uses[0]["input"], {"query": "proxy"})
        self.assertEqual((r.input_tokens, r.output_tokens), (50, 5))
        self.assertEqual(body["usage"], {"include": True})
        self.assertEqual((c.reported_calls, round(c.reported_usd, 7)), (1, 0.0000125))


if __name__ == "__main__":
    unittest.main()


class RehearsalTests(unittest.TestCase):
    def test_it_searches_opens_what_it_found_and_answers_in_the_task_format(self):
        from cerag_eval.harness import READ_TOOLS
        from cerag_eval.model import RehearsalClient
        c = RehearsalClient(searches=2, opens=1)
        prompt = 'Find `resolve_redirects` in Session.\nEnd with {"locations": [...]}'
        r1 = c.complete("sys", [{"role": "user", "content": prompt}], tools=READ_TOOLS)
        self.assertEqual(r1.tool_uses[0]["input"], {"pattern": "resolve_redirects"})
        self.assertGreater(r1.input_tokens, 100)
        msgs = [{"role": "user", "content": prompt}, {"role": "assistant", "content": r1.content},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "r1",
                                              "content": "requests/sessions.py:88:def resolve_redirects("}]}]
        r2 = c.complete("sys", msgs, tools=READ_TOOLS)
        self.assertEqual(r2.tool_uses[0]["name"], "search")
        r3 = c.complete("sys", msgs, tools=READ_TOOLS)
        self.assertEqual(r3.tool_uses[0]["input"]["path"], "requests/sessions.py")
        r4 = c.complete("sys", msgs, tools=READ_TOOLS)
        self.assertFalse(r4.tool_uses)
        self.assertIn('{"locations": ["requests/sessions.py:1-120"]}', r4.text)
        # A new conversation starts afresh.
        again = c.complete("sys", [{"role": "user", "content": prompt}], tools=READ_TOOLS)
        self.assertEqual(again.tool_uses[0]["input"], {"pattern": "resolve_redirects"})
        # CERAG's tools carry a prefix.
        cerag = [{"name": "cerag_search", "input_schema": {}}, {"name": "cerag_open", "input_schema": {}}]
        r = RehearsalClient().complete("sys", [{"role": "user", "content": prompt}], tools=cerag)
        self.assertEqual((r.tool_uses[0]["name"], r.tool_uses[0]["input"]), ("cerag_search", {"query": "resolve_redirects"}))

    def test_interleaved_conversations_keep_their_own_plans(self):
        from cerag_eval.harness import READ_TOOLS
        from cerag_eval.model import RehearsalClient
        c = RehearsalClient(searches=2, opens=0)
        cerag = [{"name": "cerag_search", "input_schema": {}}]
        a = [{"role": "user", "content": "Find `alpha_one` and `alpha_two`"}]
        b = [{"role": "user", "content": "Find `beta_one`"}]
        self.assertEqual(c.complete("s", a, tools=READ_TOOLS).tool_uses[0]["input"], {"pattern": "alpha_one"})
        self.assertEqual(c.complete("s", b, tools=cerag).tool_uses[0]["input"], {"query": "beta_one"})
        more = a + [{"role": "assistant", "content": []}, {"role": "user", "content": []}]
        self.assertEqual(c.complete("s", more, tools=READ_TOOLS).tool_uses[0]["input"], {"pattern": "alpha_two"})


class LocalCloneTests(unittest.TestCase):
    def test_a_local_clone_stands_in_for_the_repository_without_fetching(self):
        import subprocess
        import tempfile
        from pathlib import Path

        from cerag_eval import workspace
        with tempfile.TemporaryDirectory() as d:
            clone = Path(d) / "requests"
            clone.mkdir()
            subprocess.run(["git", "init", "-q", str(clone)], check=True)
            (clone / "a.py").write_text("x = 1\n")
            subprocess.run(["git", "-C", str(clone), "add", "."], check=True)
            subprocess.run(["git", "-C", str(clone), "-c", "user.name=t", "-c", "user.email=t@t.invalid",
                            "commit", "-qm", "c"], check=True)
            sha = subprocess.run(["git", "-C", str(clone), "rev-parse", "HEAD"], capture_output=True,
                                 text=True).stdout.strip()
            with mock.patch.dict(os.environ, {"CERAG_EVAL_LOCAL_REPOS": d}):
                self.assertEqual(workspace.mirror("github.com/psf/requests", Path(d) / "cache"), clone)
                ws = workspace.snapshot(clone, sha, Path(d) / "ws")
                self.assertEqual((ws / "a.py").read_text(), "x = 1\n")
                self.assertIsNone(workspace.local_clone("github.com/psf/other"))


class CutOffTests(unittest.TestCase):
    def test_a_turn_cut_off_with_nothing_said_gets_one_request_for_the_answer(self):
        from cerag_eval.harness import run_loop
        from cerag_eval.model import ModelReply
        from cerag_eval.trace import Trace

        class Thinker:
            model = "thinker"

            def __init__(self, cuts):
                self.cuts, self.seen = cuts, []

            def complete(self, system, messages, tools=None, max_tokens=4096):
                self.seen.append(messages[-1]["content"])
                if self.cuts:
                    self.cuts -= 1
                    return ModelReply([{"type": "text", "text": ""}], "max_tokens", 100, max_tokens)
                return ModelReply([{"type": "text", "text": '{"locations": ["a.py:1-2"]}'}], "end_turn", 100, 10)

        m = Thinker(cuts=1)
        t = Trace(task_id="t", profile="B0", harness="shell", seed=0)
        self.assertIn("a.py:1-2", run_loop(m, "s", "q", None, t, max_tool_calls=3, wall_clock_s=30))
        self.assertIn("output limit", m.seen[-1])
        # Only once: a second cut ends the run with no answer.
        m2 = Thinker(cuts=2)
        t2 = Trace(task_id="t", profile="B0", harness="shell", seed=0)
        self.assertEqual(run_loop(m2, "s", "q", None, t2, max_tool_calls=3, wall_clock_s=30), "")
        self.assertEqual(len(m2.seen), 2)


class BudgetTests(unittest.TestCase):
    def test_a_spent_budget_ends_with_one_turn_that_asks_for_the_answer(self):
        from cerag_eval.harness import FINAL_ANSWER, run_loop
        from cerag_eval.model import ModelReply
        from cerag_eval.trace import Trace

        class Searcher:
            model = "searcher"

            def __init__(self):
                self.last = None

            def complete(self, system, messages, tools=None, max_tokens=4096):
                self.last = messages[-1]["content"]
                if isinstance(self.last, list) and any(b.get("text") == FINAL_ANSWER for b in self.last):
                    return ModelReply([{"type": "text", "text": '{"locations": ["a.py:1-2"]}'}], "end_turn", 10, 5)
                return ModelReply([{"type": "tool_use", "id": "x", "name": "list_files", "input": {}}],
                                  "tool_use", 10, 5)

        class Files:
            writable = False

            def list_files(self, path="."):
                return "a.py"

        t = Trace(task_id="t", profile="B0", harness="shell", seed=0)
        self.assertIn("a.py:1-2", run_loop(Searcher(), "s", "q", Files(), t, max_tool_calls=2, wall_clock_s=30))
        self.assertEqual(t.error, "budget exhausted; answered on the last turn")


class FormatTests(unittest.TestCase):
    def test_a_prose_answer_gets_one_reminder_for_its_json(self):
        from cerag_eval.harness import run_loop
        from cerag_eval.model import ModelReply
        from cerag_eval.trace import Trace

        class Prose:
            model = "prose"

            def __init__(self, fixes):
                self.fixes, self.calls = fixes, 0

            def complete(self, system, messages, tools=None, max_tokens=4096):
                self.calls += 1
                if self.calls > 1 and self.fixes:
                    return ModelReply([{"type": "text", "text": '{"locations": ["a.py:1-2"]}'}], "end_turn", 10, 5)
                return ModelReply([{"type": "text", "text": "The bug is in a.py:1-2."}], "end_turn", 10, 5)

        t = Trace(task_id="t", profile="B0", harness="shell", seed=0)
        self.assertIn('"locations"', run_loop(Prose(True), "s", "q", None, t, 3, 30, answer_key="locations"))
        stubborn = Prose(False)
        t2 = Trace(task_id="t", profile="B0", harness="shell", seed=0)
        self.assertEqual(run_loop(stubborn, "s", "q", None, t2, 3, 30, answer_key="locations"), "The bug is in a.py:1-2.")
        self.assertEqual(stubborn.calls, 2)
        # Without a key (T2 prose answers) nothing is asked.
        once = Prose(True)
        run_loop(once, "s", "q", None, Trace(task_id="t", profile="B0", harness="shell", seed=0), 3, 30)
        self.assertEqual(once.calls, 1)
