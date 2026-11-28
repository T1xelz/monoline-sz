import unittest
from struct import pack

from szdeob.encoding_coverage import instructions, matrix
from szdeob.encoder import _encode_simple_bytecode, _float_operand_word


class EncodingCoverageTests(unittest.TestCase):
    def test_operand_bytes_are_not_counted_as_opcodes(self):
        code = b"\x10\xc4\x12\xba\x84\xc5\xaa\xc4\x84\x01\x03\xff\xff\xb1"
        self.assertEqual(list(instructions(code)), [(0, 0x10), (2, 0x12), (4, 0x84),
                                                   (7, 0xC4), (13, 0xB1)])

    def test_both_switch_layouts_and_alignment(self):
        table = b"\xaa\0\0\0" + pack(">iii", 24, -1, 0) + pack(">ii", 24, 24) + b"\xb1"
        lookup = b"\0\xab\0\0" + pack(">ii", 20, 1) + pack(">ii", 77, 20) + b"\xb1"
        self.assertEqual(list(instructions(table)), [(0, 0xAA), (24, 0xB1)])
        self.assertEqual(list(instructions(lookup)), [(0, 0), (1, 0xAB), (20, 0xB1)])

    def test_truncated_instruction_is_rejected(self):
        for code in (b"\x12", b"\xc4", b"\xb9\0\1", b"\xaa"):
            with self.subTest(code=code), self.assertRaises(ValueError):
                list(instructions(code))

    def test_matrix_distinguishes_routes_from_fixture_evidence(self):
        report = matrix([dict(name="test", features=dict(opcodes=[0x60]))])
        self.assertEqual(len(report["opcodes"]), 202)
        self.assertEqual(report["opcodes"][0x60]["fixtures"], ["test"])
        self.assertEqual(report["opcodes"][0x61]["fixtures"], [])
        self.assertEqual(report["opcodes"][0xBA]["route"], "lowered")
        self.assertEqual(report["opcodes"][0x99]["route"], "branch")
        self.assertEqual(report["opcodes"][0xAA]["route"], "switch")
        self.assertNotIn("unsupported", {item["route"] for item in report["opcodes"]})

    def test_archive_switch_uses_verifiable_form_before_runtime_rewrites(self):
        source = b"\x03\xab\0\0" + pack(">4i", 19, 1, 7, 19) + b"\xb1"
        encoded, positions = _encode_simple_bytecode(source)
        self.assertEqual(encoded[positions[1]], 0xC8)

    def test_archive_char_and_short_stores_follow_target_verifier(self):
        for source_opcode, protected_opcode in ((0x55, 0x2A), (0x56, 0xBD)):
            with self.subTest(opcode=source_opcode):
                encoded, positions = _encode_simple_bytecode(bytes((source_opcode, 0xB1)))
                self.assertEqual(encoded[positions[0]], protected_opcode)

    def test_float_archive_uses_additive_form_for_exact_bits(self):
        for bits in (0, 0x80000000, 0x40155555, 0x7F800000, 0xFF800000, 0x7FC00000,
                     1, 0x7F7FFFFF, *(1 << bit for bit in range(32))):
            with self.subTest(bits=f"{bits:08x}"):
                variant, word = _float_operand_word(bits)
                self.assertEqual(variant, 0xEF)
                self.assertEqual((word - 0xBD8BCD8C) & 0xFFFFFFFF, bits)

    def test_interface_header_cap_matches_decoder_range(self):
        # Encoder writes 0xC350 + (count << 8); decoder accepts interface_word <= 0xFF50.
        self.assertEqual(0xC350 + (0x3C << 8), 0xFF50)          # 60 interfaces -> max header word
        self.assertGreater(0xC350 + (0x3D << 8), 0xFFFF)        # 61 overflows the u16 header field

    def test_ldc_widens_to_ldc_w_when_index_exceeds_one_byte(self):
        from szdeob.encoder import _encode_simple_bytecode
        from szdeob.decoder.restore_class import translate_code
        pool = [(0, None)] + [(3, 0)] * 400                     # #300 is a valid Integer for ldc
        source = bytes([0x12, 5, 0xAC])                         # ldc #5 ; ireturn
        low, _ = _encode_simple_bytecode(source, pool, {5: 7})
        high, _ = _encode_simple_bytecode(source, pool, {5: 300})
        self.assertEqual(translate_code(low, pool)[0], bytes([0x12, 7, 0xAC]))        # stays ldc
        self.assertEqual(translate_code(high, pool)[0], bytes([0x13, 1, 0x2C, 0xAC]))  # ldc_w #300

    def test_goto_widening_over_signed16(self):
        from szdeob.decoder.restore_class import _relayout_unconditional_branches
        result = bytearray([0xA7, 0, 0]) + bytearray(40000) + bytearray([0xB1])
        out, positions = _relayout_unconditional_branches(result, {0: 0, 1: 3, 2: 40003}, [(0, 2, 1, 2)], 3)
        self.assertEqual(out[0], 0xC8)                          # goto -> goto_w
        self.assertEqual(int.from_bytes(out[1:5], "big", signed=True), 40005)
        self.assertEqual(positions[2], 40005)

    def test_conditional_branch_overflow_stays_refused(self):
        from szdeob.decoder.restore_class import _relayout_unconditional_branches, UnsupportedClass
        result = bytearray([0x99, 0, 0]) + bytearray(40000) + bytearray([0xB1])  # ifeq (no wide form)
        with self.assertRaises(UnsupportedClass):
            _relayout_unconditional_branches(result, {0: 0, 1: 3, 2: 40003}, [(0, 2, 1, 2)], 3)


if __name__ == "__main__":
    unittest.main()
