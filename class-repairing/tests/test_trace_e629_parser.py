import json
from pathlib import Path
import struct
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from tools.trace_e629_parser import ARENA, main, trace


class MemoryProcess:
    def __init__(self, operation, arguments):
        self.base = 0x10000000
        self.jvm = SimpleNamespace(base=self.base, end=self.base + 0x8000000)
        self.target = self.base + 0x4000000
        # Wrapper receives its input in R9; use it as the modeled CRT destination.
        self.code = arguments + b"\x48\xb8" + struct.pack("<Q", self.target) + b"\xff\xd0\xc3"
        self.operation = operation

    def module(self, name):
        if name == "jvm":
            return self.jvm
        if name == "VCRUNTIME140":
            return object()
        return None

    def pe(self, name):
        return SimpleNamespace(exports=lambda: [SimpleNamespace(addr=self.target, name=self.operation)])

    def tebs(self):
        yield 0x50000000

    def ptr(self, address):
        return {0x50001480: 0x50010000, 0x50010000: self.base,
                0x50010378: 1}.get(address, 0)

    def read(self, address, size):
        page = self.base + (0x1de3890 & ~4095)
        data = bytearray(size)
        if address == page:
            offset = 0x1de3890 & 4095
            data[offset:offset + len(self.code)] = self.code
        elif address == self.target:
            data[0] = 0xc3
        else:
            raise AssertionError(f"unexpected read {address:#x}")
        return bytes(data)


class TraceParserTests(unittest.TestCase):
    def test_nonpositive_limit_rejected_before_process_access(self):
        for limit in (0, -1):
            with self.subTest(limit=limit), self.assertRaisesRegex(ValueError, "limit must be positive"):
                trace(None, "Test", b"abcdef", b"abcdef", limit)

    def test_failed_setup_replaces_old_report(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "report.json"
            output.write_text('{"status":"completed","instructions":123}', encoding="utf-8")

            def fail_setup():
                self.assertEqual(json.loads(output.read_text(encoding="utf-8"))["status"], "starting")
                raise ValueError("invalid tables")

            with patch("sys.argv", ["trace_e629_parser", "--pid", "1", "--out", str(output)]), \
                    patch("tools.trace_e629_parser.load", side_effect=fail_setup), \
                    self.assertRaisesRegex(ValueError, "invalid tables"):
                main()
            report = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(report["status"], "failed")
            self.assertEqual(report["error"], "ValueError: invalid tables")
            self.assertNotIn("instructions", report)
            self.assertFalse(output.with_name("report.json.tmp").exists())

    def test_memmove_preserves_overlapping_source(self):
        # RCX=buffer+1, RDX=buffer, R8=5.
        arguments = b"\x4c\x89\xc9\x4c\x89\xca\x48\xff\xc1\x41\xb8\x05\x00\x00\x00"
        report = trace(MemoryProcess("memmove", arguments), "Test", b"abcdef", b"abcdef", 100)
        self.assertIsNone(report["error"])
        self.assertEqual(bytes.fromhex(report["input_buffer_prefix"]), b"aabcde")
        self.assertEqual(int(report["registers"]["RIP"], 16), ARENA)

    def test_strnlen_uses_local_memory_and_bound(self):
        # RCX=buffer, RDX=3. The synthetic buffer has no NUL before the bound.
        arguments = b"\x4c\x89\xc9\xba\x03\x00\x00\x00"
        report = trace(MemoryProcess("strnlen", arguments), "Test", b"abcdef", b"abcdef", 100)
        self.assertIsNone(report["error"])
        self.assertEqual(int(report["registers"]["RAX"], 16), 3)

    def test_wrapper_stack_arguments(self):
        for offset, expected in ((0x28, 6), (0x40, 0x50010000)):
            with self.subTest(offset=offset):
                process = MemoryProcess("unused", b"")
                process.code = b"\x48\x8b\x44\x24" + bytes([offset]) + b"\xc3"
                report = trace(process, "Test", b"abcdef", b"abcdef", 100)
                self.assertIsNone(report["error"])
                self.assertEqual(int(report["registers"]["RAX"], 16), expected)


if __name__ == "__main__":
    unittest.main()
