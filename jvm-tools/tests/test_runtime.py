import sys
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sz  # noqa: E402  (also puts class-repairing on the path)
from sza.jvm_layout import _Emulator  # noqa: E402

CODE = 0x400000
# mov rax, rcx; inc rax; ret
PROGRAM = bytes.fromhex("4889c8" "48ffc0" "c3")


class FakeMemory:
    def try_read(self, address, size):
        page = bytearray(0x1000)
        page[:len(PROGRAM)] = PROGRAM
        return bytes(page) if address == CODE else None


class EmulatorCheckpointTests(unittest.TestCase):
    def test_learned_checkpoint_gives_the_same_value(self):
        checkpoints = {}
        emulator = _Emulator(FakeMemory(), checkpoints)

        def stop(registers):
            return registers[0] if registers[0] == 0x1235 else None  # RAX

        self.assertEqual(emulator._run(CODE, 0x1234, 0, stop), 0x1235)
        self.assertEqual(checkpoints, {CODE: CODE + 6})  # at the ret
        self.assertEqual(emulator._run(CODE, 0x1234, 0, stop), 0x1235)

    def test_checkpoint_that_no_longer_matches_falls_back(self):
        emulator = _Emulator(FakeMemory(), {CODE: CODE + 6})

        def stop(registers):
            return registers[0] if registers[0] == 0x10 else None

        self.assertIsNone(emulator._run(CODE, 0x1234, 0, stop))
        self.assertEqual(emulator._run(CODE, 0x0f, 0, stop), 0x10)

    def test_without_checkpoints_nothing_is_recorded(self):
        emulator = _Emulator(FakeMemory())
        self.assertEqual(emulator._run(CODE, 1, 0, lambda r: r[0] if r[0] == 2 else None), 2)
        self.assertIsNone(emulator.checkpoints)


class ClassNamesTests(unittest.TestCase):
    def runtime(self):
        names = ["org.lwjgl.Version", "org.lwjgl.system.MemoryUtil", "a.B", "[La.B;"]
        return SimpleNamespace(classes=[SimpleNamespace(name=n) for n in names])

    def test_globs_and_exact_names(self):
        rt = self.runtime()
        self.assertEqual(sz.class_names(rt, ["org/lwjgl/*", "a.B"]),
                         ["org/lwjgl/Version", "org/lwjgl/system/MemoryUtil", "a/B"])

    def test_all_skips_arrays(self):
        self.assertEqual(sz.class_names(self.runtime(), [], everything=True),
                         ["org/lwjgl/Version", "org/lwjgl/system/MemoryUtil", "a/B"])

    def test_pattern_without_match_is_an_error(self):
        with self.assertRaises(LookupError):
            sz.class_names(self.runtime(), ["com/*"])


class FieldOffsetHighTests(unittest.TestCase):
    # The live record layout: 9 words, low packed offset at 5, the high half at 2,
    # word 6 is protector filler.
    layout = SimpleNamespace(field_stride=9, field_flags=0, field_name=4, field_signature=1,
                             field_offset=5, field_initval=3)

    def run_high(self, rows, instance_size):
        from sza.java_runtime import JavaRuntime
        runtime = SimpleNamespace(layout=self.layout, _field_high=None,
                                  process=SimpleNamespace(i32=lambda address: instance_size))
        return JavaRuntime._field_offset_high(runtime, SimpleNamespace(address=0, name="T"), rows), runtime

    @staticmethod
    def row(offset, filler=0xffff):
        packed = offset << 2 | 1
        words = [0x11, 10, packed >> 16, 0, 20, packed & 0xffff, filler, 0, 0]
        return tuple(words)

    def test_small_class_needs_no_high_word(self):
        high, _ = self.run_high([self.row(12), self.row(16)], 0x100)
        self.assertIsNone(high)

    def test_offsets_past_16_kb_use_the_one_consistent_spare_word(self):
        rows = [self.row(12), self.row(0x3ffc), self.row(0x4000, filler=0), self.row(0x4004, filler=0)]
        high, runtime = self.run_high(rows, 0x4008)
        self.assertEqual(high, 2)
        self.assertEqual(runtime._field_high, 2)

    def test_no_consistent_word_is_an_error(self):
        rows = [self.row(12), self.row(0x4000)]
        rows[1] = rows[1][:2] + (0,) + rows[1][3:]  # high half lost
        with self.assertRaises(ValueError):
            self.run_high(rows, 0x4008)


if __name__ == "__main__":
    unittest.main()
