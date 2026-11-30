import sys
import unittest
from pathlib import Path
from struct import pack, unpack_from
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from sza.java_runtime import JavaRuntime
from sza.live_patch import encode_body, println_body, reference_operand


POOL = [(0, None), (1, b"java/lang/System"), (7, 1), (1, b"out"),
        (1, b"Ljava/io/PrintStream;"), (12, (3, 4)), (9, (2, 5)),
        (1, b"java/io/PrintStream"), (7, 7), (1, b"println"),
        (1, b"(Ljava/lang/String;)V"), (12, (9, 10)), (10, (8, 11)),
        (1, b"live println marker"), (8, 13)]


class Memory:
    def __init__(self, linked=True):
        self.data = bytearray(0x4000)
        self.put(0x1040, "<Q", 0x2000 if linked else 0)
        self.put(0x1030, "<Q", 0x3000)
        self.put(0x2000, "<I", 2)
        self.put(0x2008, "<Q", 0x1000)
        self.put(0x2020, "<H", 12)
        self.put(0x2040, "<H", 6)
        self.put(0x3000, "<I", 0x124)
        self.put(0x3004 + 0x123 * 2, "<H", 14)

    def put(self, address, fmt, value):
        value = pack(fmt, value)
        self.data[address:address + len(value)] = value

    def read(self, address, size):
        return bytes(self.data[address:address + size])

    def unpack(self, address, fmt):
        return unpack_from(fmt, self.data, address)

    def ptr(self, address):
        return self.unpack(address, "<Q")[0]

    def u32(self, address):
        return self.unpack(address, "<I")[0]

    def u16(self, address):
        return self.unpack(address, "<H")[0]


def runtime(linked=True):
    rt = SimpleNamespace(process=Memory(linked), constant_pool=lambda klass: 0x1000)
    rt.code_reference_index = lambda klass: JavaRuntime.code_reference_index(rt, klass)
    return rt


class LivePatchTests(unittest.TestCase):
    def test_println_round_trip_uses_live_cache_and_wide_string_reference(self):
        rt = runtime()
        body = println_body(POOL, "live println marker")
        original = bytes(range(40))
        patch, decoded = encode_body(body, original, pool=POOL,
                                     operand=reference_operand(rt, None),
                                     reference_index=rt.code_reference_index(None))
        self.assertEqual(body, bytes.fromhex("b2000613000eb6000cb1"))
        self.assertEqual(decoded, body)
        self.assertEqual(patch[:10], bytes.fromhex("ae0100e723018600007c"))
        self.assertEqual(patch[10:], original[10:])

    def test_unlinked_pool_keeps_standard_indices(self):
        rt = runtime(False)
        self.assertIsNone(reference_operand(rt, None))
        body = println_body(POOL, "live println marker")
        _, decoded = encode_body(body, bytes(40), pool=POOL,
                                 reference_index=rt.code_reference_index(None))
        self.assertEqual(decoded, body)

    def test_narrow_string_load_and_modified_utf8_literal(self):
        rt = runtime()
        rt.process.put(0x3004 + 0x123 * 2, "<H", 0)
        rt.process.put(0x3004 + 2, "<H", 14)
        pool = list(POOL)
        pool[13] = (1, b"\xc0\x80\xed\xa0\xbd\xed\xb8\x80")
        wide = println_body(pool, "\0\U0001f600")
        narrow = wide[:3] + b"\x12\x0e" + wide[6:]
        patch, decoded = encode_body(narrow, bytes(40), pool=pool,
                                     operand=reference_operand(rt, None),
                                     reference_index=rt.code_reference_index(None))
        self.assertEqual(decoded, wide)
        self.assertEqual(patch[3:5], b"\xe6\x01")

    def test_missing_references_and_literals_fail(self):
        encode = reference_operand(runtime(), None)
        with self.assertRaisesRegex(ValueError, "no cache entry"):
            encode(0xb6, 99, 2)
        with self.assertRaisesRegex(ValueError, "no resolved-reference"):
            encode(0x13, 99, 2)
        with self.assertRaisesRegex(ValueError, "absent"):
            println_body(POOL, "not in this pool")
        with self.assertRaisesRegex(ValueError, "missing"):
            println_body(POOL[:12], "live println marker")

    def test_rejects_wrong_pool_and_bad_round_trip(self):
        rt = runtime()
        rt.process.put(0x2008, "<Q", 0x9999)
        with self.assertRaisesRegex(ValueError, "different pool"):
            reference_operand(rt, None)
        rt = runtime()
        with self.assertRaises(ValueError):
            encode_body(println_body(POOL, "live println marker"), bytes(40), pool=POOL,
                        operand=lambda opcode, index, width: bytes(width),
                        reference_index=rt.code_reference_index(None))

    def test_rejects_body_larger_than_original(self):
        with self.assertRaisesRegex(ValueError, "exceeds"):
            encode_body(println_body(POOL, "live println marker"), bytes(9), pool=POOL)


if __name__ == "__main__":
    unittest.main()
