import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sz  # noqa: E402 (adds class-repairing to the path)
from sza import class_preview  # noqa: E402
from szdeob.errors import BuildError  # noqa: E402


class PreviewValidationTests(unittest.TestCase):
    def test_invalid_selections_fail_before_java_starts(self):
        with patch.object(class_preview, "_run") as run:
            for name in ("../Escape", "/Absolute", "a\\B", "a//B", "[La/B;"):
                with self.subTest(name=name), self.assertRaises(ValueError):
                    class_preview.preview_bytes(b"", name, "bytecode")
            with self.assertRaises(ValueError):
                class_preview.preview_bytes(b"", "Example", "unknown")
            with self.assertRaises(ValueError):
                class_preview.preview_bytes(b"", "Example", "bytecode", "sum")
            with self.assertRaises(ValueError):
                class_preview.preview_bytes(b"", "Example", "decompile", "sum", "()I")
            run.assert_not_called()

    def test_timeout_has_readable_error(self):
        with patch.object(class_preview.subprocess, "run", side_effect=subprocess.TimeoutExpired("java", 30)):
            with self.assertRaisesRegex(RuntimeError, "timed out"):
                class_preview._run(["java"])

    def test_process_error_includes_diagnostics(self):
        with patch.object(class_preview.subprocess, "run", return_value=SimpleNamespace(
                returncode=1, stdout="", stderr="Method not found: sum()I")):
            with self.assertRaisesRegex(RuntimeError, "Method not found"):
                class_preview._run(["java"])

    def test_temporary_files_are_removed_after_helper_failure(self):
        directories = []

        def run(command):
            if "-d" in command:
                directories.append(Path(command[command.index("-d") + 1]))
                return ""
            raise RuntimeError("helper failed")

        with TemporaryDirectory() as temporary:
            dependency = Path(temporary) / "recaf.jar"
            dependency.touch()
            with patch.object(class_preview.config, "PROCYON", dependency), \
                    patch.object(class_preview, "_tool", side_effect=lambda name: name), \
                    patch.object(class_preview, "_run", side_effect=run):
                with self.assertRaisesRegex(RuntimeError, "helper failed"):
                    class_preview.preview_bytes(b"fake", "Example", "bytecode")
        self.assertEqual(len(directories), 1)
        self.assertFalse(directories[0].exists())


class RealPreviewTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            javac = class_preview._tool("javac")
            class_preview._tool("java")
        except BuildError as error:
            raise unittest.SkipTest(str(error))
        if not class_preview.config.PROCYON.is_file():
            raise unittest.SkipTest("Recaf/Procyon not installed")
        cls.temporary = TemporaryDirectory(prefix="sz-preview-test-")
        cls.addClassCleanup(cls.temporary.cleanup)
        directory = Path(cls.temporary.name)
        source = directory / "PreviewFixture.java"
        source.write_text("""public class PreviewFixture {
    public static int sum(int a, int b) { return a + b; }
    public static long sum(long a, long b) { return a + b; }
}
""", encoding="utf-8")
        class_preview._run([javac, "--release", "9", "-d", str(directory), str(source)])
        cls.data = (directory / "PreviewFixture.class").read_bytes()

    def test_bytecode_contains_readable_instructions_and_exact_overload(self):
        result = class_preview.preview_bytes(self.data, "PreviewFixture", "bytecode", "sum", "(II)I")
        self.assertIn("sum(II)I", result["text"])
        self.assertIn("IADD", result["text"])
        self.assertNotIn("sum(JJ)J", result["text"])
        self.assertEqual(result["source"], "static")

    def test_java_contains_decompiled_method_body(self):
        result = class_preview.preview_bytes(self.data, "PreviewFixture", "decompile")
        self.assertIn("class PreviewFixture", result["text"])
        self.assertIn("return", result["text"])
        self.assertIn("+", result["text"])

    def test_missing_method_is_reported(self):
        with self.assertRaisesRegex(RuntimeError, "Method not found"):
            class_preview.preview_bytes(self.data, "PreviewFixture", "bytecode", "missing", "()V")

    def test_live_preview_restores_class_and_labels_source(self):
        with patch.object(class_preview, "dump_live_class", return_value=self.data) as restore:
            result = class_preview.preview_class(object(), "PreviewFixture", "bytecode", "sum", "(JJ)J")
        restore.assert_called_once()
        self.assertIn("LADD", result["text"])
        self.assertEqual(result["source"], "live")


if __name__ == "__main__":
    unittest.main()
