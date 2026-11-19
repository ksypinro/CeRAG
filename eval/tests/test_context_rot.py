"""The context-rot harness (EVAL-078) with a scripted model: no model is called."""

import tempfile
import unittest
from pathlib import Path

from cerag_eval import context_rot
from cerag_eval.model import ModelReply


class Fading:
    """Answers correctly while the prompt is short, then wrongly: a model whose context rots."""

    model = "fading"

    def __init__(self, limit_chars: int):
        self.limit = limit_chars

    def complete(self, system, messages, tools=None, max_tokens=4096):
        prompt = messages[0]["content"]
        want = None
        for block in prompt.split("### Excerpt ")[1:]:
            if "fn retry_with_backoff" in block:
                want = block.split(" ", 1)[0]
        text = want if len(prompt) <= self.limit else "1"
        return ModelReply(content=[{"type": "text", "text": text}], stop_reason="end_turn",
                          input_tokens=len(prompt) // 3)


class ContextRot(unittest.TestCase):
    def setUp(self):
        self.repo = Path(tempfile.mkdtemp())
        (self.repo / "src").mkdir()
        body = "\n".join(f"fn helper_{i}(x: u32) -> u32 {{\n    x + {i}\n}}\n" for i in range(400))
        (self.repo / "src" / "lib.rs").write_text(body)
        (self.repo / "src" / "net.rs").write_text("fn retry_with_backoff(call: F) {\n    sleep(backoff);\n}\n")
        self.queries = [{"_id": f"q{i}", "text": "Retries the call with exponential backoff.", "path": "src/net.rs",
                         "line": 1} for i in range(12)]

    def test_success_falls_with_context_and_sets_the_ceiling(self):
        rows = context_rot.run(Fading(limit_chars=30_000), self.repo, self.queries, sizes=(2_000, 8_000, 32_000))
        self.assertEqual(len(rows), 36)
        c = context_rot.ceiling(rows)
        self.assertEqual([p["success"] for p in c["curve"]], [1.0, 1.0, 0.0])
        self.assertEqual(c["ceiling_tokens"], 8_000)
        out = Path(tempfile.mkdtemp())
        context_rot.write(rows, out)
        self.assertTrue((out / "context_rot.svg").read_text().startswith("<svg"))

    def test_prompts_fill_to_size_and_move_the_gold(self):
        pool = context_rot.excerpts(self.repo)
        gold = context_rot._excerpt_at(self.repo, "src/net.rs", 1)
        slots = set()
        for i, size in enumerate((2_000, 8_000, 32_000)):
            prompt, want = context_rot.build(self.queries[i], gold, pool, size)
            self.assertLessEqual(len(prompt), size * context_rot.CHARS_PER_TOKEN)
            self.assertGreater(len(prompt), size * context_rot.CHARS_PER_TOKEN * 0.5)
            self.assertIn(f"### Excerpt {want} (src/net.rs:1)", prompt)
            slots.add(want)
        self.assertGreater(len(slots), 1)
        p = context_rot.plan(self.queries[:10], sizes=(2_000, 8_000), usd_per_mtok_in=0.03)
        self.assertEqual(p["input_tokens"], 100_000)


if __name__ == "__main__":
    unittest.main()
