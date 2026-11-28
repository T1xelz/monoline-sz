import unittest
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from tools.verify_encoding import checked_output, main, target_result


class VerifyEncodingTests(unittest.TestCase):
    def test_incomplete_or_mismatched_probe_does_not_pass(self):
        detail = "invoked example.Test.value(), result=42\n"
        self.assertFalse(target_result("step protected_class: start\n", detail, "example.Test"))
        with self.assertRaises(RuntimeError):
            target_result("all steps finished", detail, "example.Test")
        with self.assertRaises(RuntimeError):
            target_result("step protected_class: done in 10 ms\nall steps finished", detail, "example.Other")

    def test_completed_probe_requires_matching_method_result(self):
        progress = "step protected_class: done in 10 ms\nall steps finished"
        self.assertTrue(target_result(progress, "invoked example.Test.value(), result=42\n", "example.Test"))
        with self.assertRaises(RuntimeError):
            target_result(progress, "invoked example.Test.value(), result=41\n", "example.Test")

    def test_error_is_reported_even_before_probe_finishes(self):
        with self.assertRaises(RuntimeError):
            target_result("step protected_class: error: invalid class", "", "example.Test")

    def test_fixture_output_is_checked_independently(self):
        checked_output("42")
        with self.assertRaises(ValueError):
            checked_output("41")

    def test_setup_failure_replaces_previous_success_report(self):
        with TemporaryDirectory() as temporary:
            output = Path(temporary)
            path = output / "report.json"
            path.write_text('{"status": "pass", "run_id": "old"}', encoding="utf-8")
            with patch("tools.verify_encoding.load", side_effect=RuntimeError("missing tables")):
                with redirect_stdout(StringIO()):
                    result = main(["--out", str(output)])
            report = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(result, 1)
            self.assertEqual(report["status"], "fail")
            self.assertNotEqual(report["run_id"], "old")
            self.assertEqual(report["error"], "missing tables")
            self.assertEqual(report["cases"], [])
            self.assertFalse(path.with_suffix(".json.tmp").exists())


if __name__ == "__main__":
    unittest.main()
