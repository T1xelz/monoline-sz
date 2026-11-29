import sys
import unittest
from pathlib import Path
from struct import pack
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from sza.getenv_probe import candidate_runs, emulate_get_env, invoke_candidates


class GetEnvProbeTests(unittest.TestCase):
    def test_every_table_is_probed_with_matching_entry_and_read_only_inputs(self):
        class Memory:
            def ptr(self, address):
                return {0x1000 + 48: 0x400000, 0x2000 + 48: 0x500000}[address]

        calls = []

        def emulate(memory, entry, table, teb, version, **options):
            calls.append((entry, table, teb, version))
            return {"returned": table == 0x1000, "rc": 0 if table == 0x1000 else -3}

        raw = pack("<3Q", 0x1000, 0x2000, 0x1000)
        with patch("sza.getenv_probe.emulate_get_env", side_effect=emulate):
            result = candidate_runs(Memory(), [0x1000, 0x2000], raw, 0x8000, 0x9000)
        self.assertEqual(result[0]["data_references"], [0x8000, 0x8010])
        self.assertEqual(result[1]["data_references"], [0x8008])
        self.assertEqual(calls, [(entry, table, 0x9000, version)
                                for entry, table in ((0x400000, 0x1000), (0x500000, 0x2000))
                                for version in (0x90000, 0x30010200, 0x30090000)])
        self.assertEqual(raw, pack("<3Q", 0x1000, 0x2000, 0x1000))
        self.assertFalse(result[1]["runs"][0]["returned"])

    def test_invoke_table_shape_excludes_bad_pointers(self):
        table = pack("<9Q", 0, 0, 0, 0x100, 0x110, 0x120, 0x130, 0x140, 0)
        self.assertEqual(list(invoke_candidates(table, 0x2000, lambda p: 0x100 <= p < 0x200)), [0x2000])
        bad = bytearray(table)
        bad[6 * 8:7 * 8] = pack("<Q", 1)
        self.assertEqual(list(invoke_candidates(bad, 0x2000, lambda p: 0x100 <= p < 0x200)), [])

    def test_emulated_getenv_records_versions_and_local_output(self):
        # cmp r8d,0x90000; jne rejected; mov qword[rdx],0x1234; xor eax,eax; ret;
        # rejected: mov eax,-3; ret
        program = bytes.fromhex("4181f800000900750a48c7023412000031c0c3b8fdffffffc3")

        class Memory:
            def try_read(self, address, size):
                return program.ljust(4096, b"\0") if address == 0x400000 else None

        memory = Memory()
        good = emulate_get_env(memory, 0x400000, 0x500000, 0, 0x90000, trace=True)
        bad = emulate_get_env(memory, 0x400000, 0x500000, 0, 0x30010000, trace=True)
        self.assertTrue(good["returned"])
        self.assertEqual((good["rc"], good["env"]), (0, 0x1234))
        self.assertTrue(bad["returned"])
        self.assertEqual((bad["rc"], bad["env"]), (-3, 0))
        self.assertNotEqual(good["trace"], bad["trace"])


if __name__ == "__main__":
    unittest.main()
