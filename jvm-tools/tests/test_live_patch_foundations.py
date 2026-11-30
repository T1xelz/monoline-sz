import ctypes as C
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from sza.java_runtime import JavaMethod, JavaRuntime
from sza.live_patch import (
    M_CODE, _class_methods, _write_at, deopt_plan, deopt_prefixes, encode_body, locate,
    main, write_memory,
)


class MethodAddressTests(unittest.TestCase):
    def test_identical_bodies_keep_the_requested_method_address(self):
        klass = SimpleNamespace(address=0x1000)
        methods = [JavaMethod(klass, name, "()V", 0x19, b"\x7c",
                              address=address, const_method=address + 0x100)
                   for name, address in (("first", 0x2000), ("second", 0x3000))]
        rt = SimpleNamespace(find_class=lambda name: klass, declared_methods=lambda klass: methods)
        found = locate(rt, "sample", "second", "()V")
        self.assertEqual(found["method"], 0x3000)
        self.assertEqual(found["bytecode"], 0x3148)
        self.assertEqual(_class_methods(rt, klass), [(0x2000, methods[0]), (0x3000, methods[1])])

    def test_missing_bytecode_or_address_fails(self):
        klass = SimpleNamespace(address=0x1000)
        for code in (None, b"\x7c"):
            method = JavaMethod(klass, "f", "()V", 0, code)
            rt = SimpleNamespace(find_class=lambda name: klass,
                                 declared_methods=lambda klass: [method])
            with self.assertRaisesRegex(ValueError, "metadata"):
                locate(rt, "sample", "f", "()V")
        with self.assertRaisesRegex(LookupError, "not found"):
            locate(rt, "sample", "absent", "()V")

    def test_declared_methods_retain_addresses_after_overpass_filtering(self):
        klass = SimpleNamespace(address=0x1000, name="sample")
        pointers = {0x1000: 0x3000, 0x30a8: 0x4000, 0x5028: 0x6000,
                    0x5128: 0x6100, 0x6040: 0x7000, 0x6140: 0x7000, 0x7028: 0x1000}
        words = {0x6010: 0x40, 0x6138: 1, 0x5110: 0x19}
        process = SimpleNamespace(
            i32=lambda address: 1,
            u32=lambda address: {0x1130: 2, 0x2000: 2, 0x7ffe0270: 0}[address],
            ptr=lambda address: pointers[address],
            u16=lambda address: words.get(address, 0),
            unpack=lambda address, fmt: (0x5000, 0x5100),
        )
        rt = SimpleNamespace(process=process, base=0,
                             _emulate=lambda address, entry, checkpoint=None:
                             0x2000 if address == klass.address else 7,
                             _pool_symbol=lambda pool, index: "()V" if index == 7 else f"m{index}")
        methods = JavaRuntime.declared_methods(rt, klass, include_code=False)
        self.assertEqual(len(methods), 1)
        self.assertEqual((methods[0].address, methods[0].const_method), (0x5100, 0x6100))
        self.assertEqual(methods[0].flags, 0x19)


class DeoptTests(unittest.TestCase):
    def runtime(self, code):
        klass = SimpleNamespace(name="sample.Klass")
        method = JavaMethod(klass, "f", "()V", 0x19, b"\x7c", address=0x1000)
        process = SimpleNamespace(ptr=Mock(return_value=code))
        return SimpleNamespace(process=process, classes=[klass],
                               declared_methods=lambda klass: [method])

    def test_compiled_apply_refused_without_flags_or_entry_writes(self):
        rt = self.runtime(0x9000)
        self.assertEqual(deopt_plan(rt, "sample/Klass", {"method": 0x1000}), [])
        with self.assertRaisesRegex(RuntimeError, "safepoint"):
            deopt_plan(rt, "sample/Klass", {"method": 0x1000}, apply=True)
        self.assertEqual(rt.process.ptr.call_args.args, (0x1000 + M_CODE,))

    def test_prefix_diagnostics_do_not_claim_deoptimization(self):
        rt = self.runtime(0x9000)
        report = deopt_prefixes(rt, ["sample/"])
        self.assertEqual((report["compiled"], report["deopted"], report["skipped"]), (1, 0, 1))
        self.assertFalse(report["supported"])
        with self.assertRaisesRegex(RuntimeError, "safepoint"):
            deopt_prefixes(rt, ["sample/"], apply=True, pid=123)
        self.assertEqual(deopt_plan(self.runtime(0), "sample/Klass", {"method": 0x1000}, apply=True), [])

    def test_apply_rejects_compiled_body_even_without_deopt_option(self):
        found = dict(method=0x1000, name="f()I", bytecode=0x2000, length=10,
                     protected=bytes(10))
        process = SimpleNamespace(ptr=lambda address: 0x9000,
                                  read=lambda address, size: bytes(size))
        argv = ["live_patch", "123", "--class", "sample", "--method", "f",
                "--descriptor", "()I", "--return-const", "0", "--apply"]
        with patch.object(sys, "argv", argv), patch("sza.live_patch.Process") as opened, \
                patch("sza.live_patch.JavaRuntime"), patch("sza.live_patch.locate", return_value=found), \
                patch("sza.live_patch.write_memory") as write, patch("builtins.print"):
            opened.return_value.__enter__.return_value = process
            with self.assertRaisesRegex(RuntimeError, "compiled method"):
                main()
        write.assert_not_called()


class EncoderTests(unittest.TestCase):
    def test_planning_returns_unpadded_core(self):
        core, decoded = encode_body(b"\x03\xac")
        padded, _ = encode_body(b"\x03\xac", bytes(20))
        self.assertEqual(decoded, b"\x03\xac")
        self.assertLess(len(core), 20)
        self.assertEqual(padded[:len(core)], core)

    def test_branch_is_not_mistaken_for_an_operand_instruction(self):
        body = bytes.fromhex("a70003b1")
        _, decoded = encode_body(body, bytes(20),
                                 operand=lambda opcode, index, width: index.to_bytes(width, "big"),
                                 reference_index=lambda opcode, value: int.from_bytes(value, "big"))
        self.assertEqual(decoded, body)

    def test_numeric_ldc_uses_cp_remap_without_string_cache(self):
        pool = [(0, None), (3, bytes.fromhex("0000002a"))]
        operand = Mock(side_effect=AssertionError("numeric load must not use string cache"))
        _, decoded = encode_body(bytes.fromhex("1202ac"), bytes(20), pool=pool,
                                 cp_index_map={2: 1}, operand=operand,
                                 reference_index=lambda opcode, value: int.from_bytes(value, "big"))
        self.assertEqual(decoded, bytes.fromhex("1201ac"))
        operand.assert_not_called()


class WriterTests(unittest.TestCase):
    def api(self, *, protection=True, restored=True, written=3, write_ok=True):
        def protect(handle, address, size, mode, old):
            call = api.VirtualProtectEx.call_count
            old._obj.value = 0x20
            return protection if call == 1 else restored

        def write(handle, address, data, size, count):
            count._obj.value = written
            C.set_last_error(5)
            return write_ok

        api = SimpleNamespace(VirtualProtectEx=Mock(side_effect=protect),
                              WriteProcessMemory=Mock(side_effect=write))
        return api

    def test_no_write_after_protection_failure(self):
        api = self.api(protection=False)
        with patch("sza.live_patch.w.k32", api), self.assertRaises(OSError):
            _write_at(1, 0x1000, b"abc")
        api.WriteProcessMemory.assert_not_called()

    def test_restores_protection_after_failed_or_partial_write(self):
        for options in ({"write_ok": False}, {"written": 2}):
            api = self.api(**options)
            with patch("sza.live_patch.w.k32", api), self.assertRaises(OSError):
                _write_at(1, 0x1000, b"abc")
            self.assertEqual(api.VirtualProtectEx.call_count, 2)
            self.assertEqual(api.VirtualProtectEx.call_args.args[3], 0x20)

    def test_restore_failure_is_reported(self):
        api = self.api(restored=False)
        with patch("sza.live_patch.w.k32", api), self.assertRaises(OSError):
            _write_at(1, 0x1000, b"abc")

    def test_shared_writer_closes_handle_after_error(self):
        with patch("sza.live_patch._open_writer", return_value=9), \
                patch("sza.live_patch._write_at", side_effect=OSError("write failed")), \
                patch("sza.live_patch.w.k32.CloseHandle") as close:
            with self.assertRaises(OSError):
                write_memory(123, 0x1000, b"abc")
        close.assert_called_once_with(9)


if __name__ == "__main__":
    unittest.main()
