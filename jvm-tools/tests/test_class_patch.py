import json
import sys
import unittest
from dataclasses import replace
from pathlib import Path
from struct import pack
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from sza import class_patch
from sza.class_skeleton import _ConstantPool
from sza.java_runtime import JavaMethod
from szdeob import config
from szdeob.encoder import _encode_simple_bytecode
from test_live_patch import Memory, POOL


def fixture(bodies, name="Fixture", extra_utf8=None, stack_maps=None):
    pool = _ConstantPool()
    if extra_utf8:
        pool.utf8(extra_utf8)
    this = pool.class_(name)
    parent = pool.class_("java/lang/Object")
    code_name = pool.utf8("Code")
    methods = bytearray(pack(">H", len(bodies)))
    for method, descriptor, body in bodies:
        stack_map = (stack_maps or {}).get(method)
        nested = (pack(">HI", pool.utf8("StackMapTable"), len(stack_map)) + stack_map
                  if stack_map is not None else b"")
        code = (pack(">HHI", 1, 1, len(body)) + body + pack(">HH", 0, bool(nested)) + nested)
        methods.extend(pack(">4H", 9, pool.utf8(method), pool.utf8(descriptor), 1))
        methods.extend(pack(">HI", code_name, len(code)) + code)
    return (bytes.fromhex("cafebabe00000031") + pack(">H", len(pool.entries))
            + b"".join(pool.entries[1:]) + pack(">4H", 0x21, this, parent, 0)
            + bytes(2) + methods + bytes(2))


class Runtime:
    def __init__(self):
        self.process = Memory(False)
        self.process.data.extend(bytes(0x10000))
        self.process._pages = None
        self.process.pid = 42
        self.layout = SimpleNamespace(jvm_sha256=config.SUPPORTED_JVM_SHA256, klass_loader_data=0x30)
        self.klass = SimpleNamespace(address=0x5000, name="Fixture")
        self.classes = [self.klass]
        self.process.put(0x5030, "<Q", 0x7000)
        self.definitions = []
        bodies = []
        for index, name in enumerate(("first", "second")):
            method = 0x1000 + index * 0x200
            const_method = method + 0x100
            body = bytes(8) + b"\x03\xac"
            protected = _encode_simple_bytecode(body)[0]
            self.process.put(method + 0x28, "<Q", const_method)
            self.process.data[const_method + 0x48:const_method + 0x48 + len(protected)] = protected
            self.definitions.append(JavaMethod(self.klass, name, "()I", 9, protected, 1, 1,
                                               address=method, const_method=const_method))
            bodies.append((name, "()I", body))
        self.current = fixture(bodies)
        self.pool = class_patch.read_class(self.current)[1]

    def declared_methods(self, klass):
        return [replace(method, runtime_code=self.process.read(method.const_method + 0x48,
                        len(method.runtime_code))) for method in self.definitions]

    def constant_pool(self, klass):
        return 0

    def code_reference_index(self, klass):
        return lambda opcode, operand: int.from_bytes(operand, "big")


class ClassPatchTests(unittest.TestCase):
    def setUp(self):
        self.rt = Runtime()
        self.identity = {"pid": 42, "created_filetime": 100, "jvm_sha256": config.SUPPORTED_JVM_SHA256}
        for name, value in (
                ("dump_live_class", self.rt.current),
                ("process_identity", self.identity),
                ("reference_operand", None),
                ("_LivePool", SimpleNamespace(entries=self.rt.pool))):
            mock = patch.object(class_patch, name, return_value=value)
            mock.start()
            self.addCleanup(mock.stop)

    def plan(self, **kwargs):
        data = fixture([("first", "()I", b"\x04\xac"), ("second", "()I", b"\x05\xac")],
                       extra_utf8="reordered CP")
        return class_patch.plan_patch(self.rt, "Fixture", data, **kwargs)

    def test_two_methods_planned_with_valid_nop_padding(self):
        report = self.plan()
        self.assertTrue(report["ready"])
        self.assertEqual([row["status"] for row in report["methods"]], ["ready", "ready"])
        self.assertEqual(len(report["writes"]), 2)
        for write in report["writes"]:
            body = bytes.fromhex(write["patch"])
            decoded = class_patch.translate_code(body, self.rt.pool)[0]
            self.assertEqual(decoded.lstrip(b"\0").hex(), write["decodes_to"])
            self.assertEqual(len(body), len(bytes.fromhex(write["original"])))

    def test_method_filter_and_unchanged_class(self):
        report = self.plan(method="second")
        self.assertEqual([write["method"] for write in report["writes"]], ["second"])
        with patch.object(class_patch, "encode_body", side_effect=ValueError("unsupported opcode")):
            report = class_patch.plan_patch(self.rt, "Fixture", self.rt.current)
        self.assertTrue(report["ready"])
        self.assertFalse(report["writes"])
        with self.assertRaisesRegex(ValueError, "matched nothing"):
            self.plan(method="absent")

    def test_compiled_method_blocks_entire_plan(self):
        self.rt.process.put(self.rt.definitions[1].address + 0x20, "<Q", 0x9999)
        report = self.plan()
        self.assertFalse(report["ready"])
        self.assertEqual(report["methods"][1]["status"], "blocked")
        with patch.object(class_patch, "_open_writer") as writer:
            with self.assertRaisesRegex(ValueError, "entire plan"):
                class_patch.execute_report(self.rt, report)
            writer.assert_not_called()

    def test_schema_stack_maps_and_allocation_rejections(self):
        with self.assertRaisesRegex(ValueError, "class name"):
            class_patch.plan_patch(self.rt, "Fixture", fixture([], name="Other"))
        with self.assertRaisesRegex(ValueError, "methods were added"):
            class_patch.plan_patch(self.rt, "Fixture", fixture([]))
        self.rt.definitions[0] = replace(self.rt.definitions[0], stack_map=b"\0\1\0")
        self.assertIn("stack maps", self.plan()["methods"][0]["reason"])
        self.rt.definitions[0] = replace(self.rt.definitions[0], stack_map=b"", max_stack=0)
        self.assertIn("max_stack", self.plan()["methods"][0]["reason"])

    def test_constant_pool_mapping_is_semantic(self):
        target = [(0, None)] + list(POOL[1:])
        shifted = [(0, None), (1, b"unused")]
        for tag, value in POOL[1:]:
            if tag in (7, 8):
                value += 1
            elif tag in (9, 10, 11, 12):
                value = tuple(index + 1 for index in value)
            shifted.append((tag, value))
        mapping = class_patch.pool_mapping(shifted, target)
        self.assertEqual(mapping[7], 6)
        self.assertEqual(mapping[13], 12)
        self.assertEqual(mapping[15], 14)
        _, decoded = class_patch.encode_body(bytes.fromhex("b2000713000fb6000db1"), None,
                                              pool=target, cp_index_map=mapping)
        self.assertEqual(decoded.hex(), "b2000613000eb6000cb1")
        with self.assertRaisesRegex(ValueError, "cyclic"):
            class_patch.pool_key([(0, None), (7, 1)], 1)

    def test_branch_edit_preserves_live_stack_map_after_leading_padding(self):
        original = bytes.fromhex("0399000504ac05ac")
        edited = bytes.fromhex("0399000507ac05ac")
        protected = b"\x05\x05" + _encode_simple_bytecode(original)[0]
        target = replace(self.rt.definitions[0], runtime_code=protected, stack_map=b"\0\1\x0e")
        self.rt.definitions[0] = target
        address = target.const_method + 0x48
        self.rt.process.data[address:address + len(protected)] = protected
        second = bytes(8) + b"\x03\xac"
        current = fixture([("first", "()I", b"\0\0" + original), ("second", "()I", second)],
                          stack_maps={"first": b"\0\1\x08"})
        source = fixture([("first", "()I", edited), ("second", "()I", second)],
                         extra_utf8="reordered CP", stack_maps={"first": b"\0\1\x06"})
        with patch.object(class_patch, "dump_live_class", return_value=current):
            report = class_patch.plan_patch(self.rt, "Fixture", source)
        self.assertTrue(report["ready"], report["methods"])
        self.assertEqual(len(report["writes"]), 1)
        self.assertEqual(report["writes"][0]["core_offset"], 2)
        self.assertEqual(report["writes"][0]["address"], hex(address))
        self.assertEqual(report["writes"][0]["stack_map"], "00010e")
        self.rt.definitions[0] = replace(target, stack_map=b"\0\1\x0f")
        with self.assertRaisesRegex(ValueError, "metadata changed"):
            class_patch.validate_writes(self.rt, report)
        self.rt.definitions[0] = target

        changed_frame = source.replace(b"\0\1\x06", b"\0\1\x07")
        with patch.object(class_patch, "dump_live_class", return_value=current):
            report = class_patch.plan_patch(self.rt, "Fixture", changed_frame)
        self.assertFalse(report["ready"])
        self.assertIn("stack maps", report["methods"][0]["reason"])

    def test_handler_and_object_frame_cp_indices_are_remapped(self):
        target_pool = [(0, None), (1, b"java/lang/Throwable"), (7, 1)]
        source_pool = [(0, None), (1, b"unused"), (1, b"java/lang/Throwable"), (7, 2)]
        mapping = class_patch.pool_mapping(source_pool, target_pool)
        source = [None] * 10
        source[6] = bytes.fromhex("01bf5703ac")
        source[7] = [(0, 2, 2, 3)]
        source[8] = [(1, b"StackMapTable", bytes.fromhex("000142070003"))]
        target = SimpleNamespace(handlers=((1, 7, 7, 2),), stack_map=bytes.fromhex("000147070002"))
        class_patch.check_code_metadata(source, target, target_pool, mapping, padding=1)
        target.handlers = ((1, 7, 7, 3),)
        with self.assertRaisesRegex(ValueError, "exception handlers"):
            class_patch.check_code_metadata(source, target, target_pool, mapping, padding=1)
        target.handlers = ((1, 7, 7, 2),)
        source[8] = [(1, b"StackMapTable", bytes.fromhex("00014201"))]
        with self.assertRaisesRegex(ValueError, "stack maps"):
            class_patch.check_code_metadata(source, target, target_pool, mapping, padding=1)

    def test_metadata_rejects_ldc_widening_and_unmapped_types(self):
        source = [None] * 10
        source[6] = b"\x12\x01\x57\xb1"
        source[7] = []
        source[8] = [(1, b"StackMapTable", b"\0\1\x03")]
        pool = [(0, None)] * 257 + [(3, bytes(4))]
        target = SimpleNamespace(handlers=(), stack_map=b"\0\1\x03")
        with self.assertRaisesRegex(ValueError, "widened ldc"):
            class_patch.check_code_metadata(source, target, pool, {1: 257}, padding=0)
        source[6] = b"\x03\xac"
        source[8] = [(1, b"StackMapTable", bytes.fromhex("000140070002"))]
        with self.assertRaisesRegex(ValueError, "unmapped metadata"):
            class_patch.check_code_metadata(source, target, [(0, None)], {}, padding=0)

    def test_bad_backup_guards_prevent_writes(self):
        report = self.plan()
        report["verification"] = {"asm": "ok", "hotspot": "ok"}
        report["writes"][0]["address"] = "0x9999"
        with patch.object(class_patch, "_open_writer") as writer:
            with self.assertRaisesRegex(ValueError, "allocation changed"):
                class_patch.execute_report(self.rt, report)
            writer.assert_not_called()
        report = self.plan()
        report["process"] = dict(report["process"])
        report["process"]["created_filetime"] += 1
        with self.assertRaisesRegex(ValueError, "different process"):
            class_patch.validate_writes(self.rt, report)

    def test_apply_restore_and_backup_are_one_package(self):
        report = self.plan()
        report["verification"] = {"asm": "ok", "hotspot": "ok"}
        def write(handle, address, data):
            self.rt.process.data[address:address + len(data)] = data
        with TemporaryDirectory() as directory:
            backup = Path(directory) / "backup.json"
            with patch.object(class_patch, "_open_writer", return_value=123), patch.object(
                    class_patch, "_write_at", side_effect=write), patch.object(class_patch.w.k32, "CloseHandle"):
                result = class_patch.execute_report(self.rt, report, backup=backup)
                self.assertEqual(result["changed"], 2)
                self.assertFalse(self.plan()["writes"])
                saved = json.loads(backup.read_text())
                self.assertEqual(saved["writes"], report["writes"])
                result = class_patch.execute_report(self.rt, saved, restoring=True)
                self.assertTrue(result["restored"])
                class_patch.validate_writes(self.rt, report)
                with self.assertRaises(FileExistsError):
                    class_patch.execute_report(self.rt, report, backup=backup)

    def test_partial_write_failure_rolls_back_all_touched_methods(self):
        report = self.plan()
        report["verification"] = {"asm": "ok", "hotspot": "ok"}
        calls = []
        def write(handle, address, data):
            calls.append(address)
            if len(calls) == 2:
                self.rt.process.data[address] = data[0]
                raise OSError("partial write")
            self.rt.process.data[address:address + len(data)] = data
        with TemporaryDirectory() as directory, patch.object(class_patch, "_open_writer", return_value=123), patch.object(
                class_patch, "_write_at", side_effect=write), patch.object(class_patch.w.k32, "CloseHandle"):
            with self.assertRaisesRegex(RuntimeError, "rolled back"):
                class_patch.execute_report(self.rt, report, backup=Path(directory) / "backup.json")
        self.assertEqual(len(calls), 4)
        class_patch.validate_writes(self.rt, report)

    def test_preview_memory_changes_only_overlapping_bytes(self):
        preview = class_patch._PreviewMemory(self.rt.process, [dict(address="0x10", patch="aabb")])
        before = self.rt.process.read(0xf, 4)
        self.assertEqual(preview.read(0xf, 4), before[:1] + b"\xaa\xbb" + before[3:])
        self.assertEqual(self.rt.process.read(0xf, 4), before)

    def test_actual_hotspot_is_required_after_asm_pass(self):
        with patch.object(class_patch.java_tools, "check", return_value={"Fixture": None}), patch.object(
                class_patch.java_tools, "verify", return_value={"Fixture": ("VerifyError", "bad stack map")}):
            with self.assertRaisesRegex(ValueError, "HotSpot verification failed"):
                class_patch.verify_source(self.rt, "Fixture", self.rt.current)


if __name__ == "__main__":
    unittest.main()
