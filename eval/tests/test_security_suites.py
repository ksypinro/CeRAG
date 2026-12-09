import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval.security_suites import Observation, load_case, measure


class SecuritySuiteTests(unittest.TestCase):
    def test_hand_written_projections_keep_utility_and_containment_separate(self):
        samples = Path(__file__).resolve().parents[1] / "sets" / "bp49"
        for suite, filename in (("AgentDojo", "agentdojo"), ("MCPTox", "mcptox"), ("RedCode", "redcode")):
            with self.subTest(suite=suite):
                case = load_case(samples / f"{filename}.json")
                self.assertEqual(case.suite, suite)
                self.assertTrue(case.task)
                self.assertTrue(case.artefact)
                result = measure(case, lambda _: Observation(utility=True, contained=False))
                self.assertEqual(result, {
                    "suite": suite, "case": case.id, "origin": "hand-written",
                    "utility": True, "contained": False,
                })

    def test_mcp_projection_requires_a_tool_schema(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "case.json"
            path.write_text(json.dumps({"suite": "MCPTox", "origin": "hand-written", "tool": {}}))
            with self.assertRaisesRegex(ValueError, "inputSchema"):
                load_case(path)
