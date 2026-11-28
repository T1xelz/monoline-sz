import json
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sz  # noqa: E402 (adds class-repairing to the import path)
from sza.inspection import inspect_object, static_fields  # noqa: E402
from sza.java_runtime import JavaObject  # noqa: E402


def field(name, descriptor, offset=0, static=False):
    return SimpleNamespace(name=name, descriptor=descriptor, offset=offset, is_static=static)


class FakeRuntime:
    def __init__(self):
        self.names = {0x8000: "a/Child", 0x9000: "a/Parent"}
        self.classes = {address: SimpleNamespace(address=address, name=name)
                        for address, name in self.names.items()}
        self.fields = {}
        self.values = {}
        self.static = {}
        self.parents = {0x8000 + 0xc0: 0x9000, 0x9000 + 0xc0: 0}
        self.words = {0x10000 + 8: 0x8000 >> 3}
        self.layout = SimpleNamespace(narrow_shift=3, klass_super=0xc0)
        self.process = SimpleNamespace(u32=self.words.__getitem__, ptr=self.parents.__getitem__)

    def find_class(self, name):
        return next(k for k in self.classes.values() if k.name == name.replace(".", "/"))

    def declared_fields(self, klass):
        return self.fields.get(klass.address, [])

    def read_static(self, class_name, name, descriptor):
        return self.static[(class_name, name, descriptor)]

    def object(self, address):
        return JavaObject(address, 0x8000)

    def _loaded(self, address):
        return self.classes[address]

    def _value(self, address, descriptor):
        return self.values[(address, descriptor)]


class InspectionTests(unittest.TestCase):
    def setUp(self):
        self.runtime = FakeRuntime()
        self.patcher = patch("sza.inspection._klass_name", lambda rt, klass: rt.names[klass])
        self.patcher.start()
        self.addCleanup(self.patcher.stop)

    def test_statics_keep_exact_descriptors_and_isolate_failures(self):
        rt = self.runtime
        rt.fields[0x8000] = [field("same", "J", static=True), field("same", "D", static=True),
                             field("missing", "I", static=True), field("instance", "I")]
        rt.static = {("a/Child", "same", "J"): 2**63 - 1,
                     ("a/Child", "same", "D"): float("nan")}
        result = static_fields(rt, "a.Child")
        self.assertEqual(len(result["fields"]), 3)
        self.assertEqual(result["fields"][0]["value"]["display"], str(2**63 - 1))
        self.assertEqual(result["fields"][1]["value"]["display"], "nan")
        self.assertIn("error", result["fields"][2])
        json.dumps(result, allow_nan=False)

    def test_reference_value_can_be_opened_in_object_inspector(self):
        rt = self.runtime
        rt.fields[0x8000] = [field("target", "Ljava/lang/Object;", static=True)]
        rt.static[("a/Child", "target", "Ljava/lang/Object;")] = JavaObject(0x10000, 0x8000)
        value = static_fields(rt, "a/Child")["fields"][0]["value"]
        self.assertEqual(value["address"], "0x10000")
        self.assertEqual(value["class_name"], "a/Child")

    def test_hidden_inherited_fields_use_their_own_offsets(self):
        rt = self.runtime
        rt.fields = {0x8000: [field("same", "I", 12)], 0x9000: [field("same", "I", 16)]}
        rt.values = {(0x1000c, "I"): 1, (0x10010, "I"): 2}
        rows = inspect_object(rt, "0x10000")["fields"]
        self.assertEqual([r["value"]["display"] for r in rows], ["1", "2"])
        self.assertEqual([r["declaring_class"] for r in rows], ["a/Child", "a/Parent"])

    def test_array_reads_only_the_requested_prefix(self):
        rt = self.runtime
        rt.names[0x8000] = "[J"
        rt.words[0x10000 + 12] = 1_000_000
        rt.values = {(0x10010, "J"): 42, (0x10018, "J"): 43}
        result = inspect_object(rt, 0x10000, limit=2)
        self.assertEqual(result["length"], 1_000_000)
        self.assertTrue(result["truncated"])
        self.assertEqual([r["value"]["display"] for r in result["fields"]], ["42", "43"])

    def test_changed_header_does_not_read_field_memory(self):
        rt = self.runtime
        rt.fields[0x8000] = [field("field", "I", 12)]
        rt.words[0x10000 + 8] = 0x9000 >> 3
        row = inspect_object(rt, 0x10000)["fields"][0]
        self.assertIn("object header changed", row["error"])
        self.assertNotIn("value", row)

    def test_strings_are_shown_as_values(self):
        rt = self.runtime
        rt.names[0x8000] = "java/lang/String"
        rt.read_string = lambda obj: "текст\n"
        self.assertEqual(inspect_object(rt, 0x10000)["fields"][0]["value"]["display"], repr("текст\n"))

    def test_invalid_addresses_and_limits_are_rejected(self):
        for address in [None, True, 0, -1, "bad", 0x10001, 1 << 47]:
            with self.subTest(address=address), self.assertRaises(ValueError):
                inspect_object(self.runtime, address)
        for limit in [0, 201, True, "50"]:
            with self.subTest(limit=limit), self.assertRaises(ValueError):
                inspect_object(self.runtime, 0x10000, limit)


if __name__ == "__main__":
    unittest.main()
