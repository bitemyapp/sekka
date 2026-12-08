"""Projection checks using synthetic allocation records; no GPU required."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from capacity_report import ceiling, envelope, host_envelope


class Projection(unittest.TestCase):
    def test_host_offset_does_not_become_kv_growth(self):
        a, b, extra = host_envelope(
            {"small": {8192: 1000, 32768: 1240}, "large": {32768: 2000}},
            {"large": {32768: 2200}, "unmatched": {32768: 9000}})
        self.assertAlmostEqual(b, 240 / 24576)
        self.assertEqual(extra, 200)
        self.assertGreaterEqual(a + b * 32768, 2000)
        with self.assertRaises(ValueError):
            host_envelope({"a": {8192: 1000}, "b": {32768: 2000}}, {})

    def test_envelope_covers_non_linear_observations(self):
        points = [(65536, 8100), (8192, 6876), (32768, 7396)]
        intercept, slope = envelope(points)
        self.assertGreaterEqual(slope, 0)
        for context, peak in points:
            self.assertGreaterEqual(intercept + slope * context, peak)

    def test_rounding_never_crosses_the_memory_budget(self):
        for budget in range(1000, 18000, 37):
            value = ceiling(2048, .125, budget, 65536)
            if value == "—":
                continue
            tokens = int(value.removeprefix(">=").removesuffix("K")) * 1024
            self.assertGreaterEqual(tokens, 8192)
            self.assertLessEqual(tokens, 65536)
            self.assertLessEqual(2048 + .125 * tokens, budget)

    def test_cli_keeps_placement_variants_separate_and_honors_vendor_cap(self):
        rows = []
        for model, argv in [("resident", []), ("offloaded", ["--n-cpu-moe", "20"]),
                            ("offloaded-inline", ["--n-cpu-moe=20"]),
                            ("external-draft-inline", ["--spec-draft-model=draft.gguf"]),
                            ("external-draft", ["--spec-draft-model", "draft.gguf"])]:
            for context, peak in [(8192, 1024), (32768, 2048)]:
                rows.append({"model": model, "argv": argv, "slots": 1, "ubatch": 512,
                             "batch": 2048, "kv": "q8_0", "total_context": context,
                             "peak_mib": peak, "context_limit": 65536,
                             "allocation_log": ["n_ctx_train = 131072",
                                                "CPU_Mapped model buffer size = 128 MiB"]})
        # Later records may predate the vendor annotation. They cannot undo it.
        rows.append({**rows[1], "context_limit": None})
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory) / "memory.jsonl"
            data.write_text("".join(json.dumps(row) + "\n" for row in rows))
            report = subprocess.check_output([sys.executable, "-I", str(Path(__file__).with_name(
                "capacity_report.py")), str(data)], text=True)
        self.assertNotIn("offloaded", report)
        self.assertNotIn("external-draft", report)
        self.assertIn(">=64K", report)
        self.assertNotIn(">=128K", report)


if __name__ == "__main__":
    unittest.main()
