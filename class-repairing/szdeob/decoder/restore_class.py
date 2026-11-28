"""Decode a bounded subset of complete protected class records.

restore_class() runs the Rust build (native/archive_cipher, src/restore.rs) when it
is built and falls back to the Python code below, which stays the reference: Rust
handles only records it restores completely, anything else is redone here.
"""
import ctypes
import hashlib
import os
import random
from array import array
from pathlib import Path
from struct import error as StructError, pack, unpack_from


class UnsupportedClass(ValueError):
    """The record uses a format outside the supported subset."""


JVM_STANDARD_ATTRIBUTES = {
    b"AnnotationDefault", b"BootstrapMethods", b"Code", b"ConstantValue",
    b"Deprecated", b"EnclosingMethod", b"Exceptions", b"InnerClasses",
    b"LineNumberTable", b"LocalVariableTable", b"LocalVariableTypeTable",
    b"MethodParameters", b"Module", b"ModuleMainClass", b"ModulePackages",
    b"RuntimeInvisibleAnnotations", b"RuntimeInvisibleParameterAnnotations",
    b"RuntimeInvisibleTypeAnnotations", b"RuntimeVisibleAnnotations",
    b"RuntimeVisibleParameterAnnotations", b"RuntimeVisibleTypeAnnotations",
    b"Signature", b"SourceDebugExtension", b"SourceFile", b"StackMap",
    b"StackMapTable", b"Synthetic",
}


def read_archive_tables(process, base):
    """Read the byte substitutions used by this JVM's archive parser."""
    layouts = {
        (0x99, 0xdd): (0x195, 13, 0x332e950),
        (0x7d, 0x27): (0xdf, 3, 0x332eb50),
        (0x7d, 0x25): (0x1e4, 16, 0x332ec50),
        (0x69, 0x76): (0x129, 8, 0x332ed50),
        (0xad, 0x40): (0xfc, 12, 0x332ef50),
        # The native Double reader translates cursor+0x2ba after advancing 12 bytes.
        (0x71, 0x8b): (0x2c6, 12, 0x332f350),
        (0x85, 0x03): (0x12a, 15, 0x332f750),
        (0x85, 0xfb): (0x1f6, 6, 0x332f650),
    }
    return ({key: (offset, width, process.read(base + rva, 256))
             for key, (offset, width, rva) in layouts.items()},
            process.read(base + 0x332f950, 256))


def rotate(word, amount, bits=16):
    return ((word << amount) | (word >> (bits - amount))) & ((1 << bits) - 1)


def split_lane(word, width, add, xor):
    """Add inside the low `width` bits without carry; xor the bits above."""
    low = (1 << width) - 1
    return ((word + add) & low) | ((((word >> width) ^ xor) << width) & 0xffff)


class ScalarStream:
    def __init__(self, raw, table, cursor=0):
        self.raw = bytearray(raw)
        self.table = table
        self.cursor = cursor

    def take(self, size):
        start = self.cursor
        end = start + size
        if end > len(self.raw) - 2:
            raise UnsupportedClass("truncated_record", f"offset {start:#x}, need {size} bytes")
        raw = self.raw
        table = self.table
        self.cursor = end
        return bytes(((raw[i] << 5 | raw[i] >> 3) & 255) ^ raw[i + 2]
                     ^ table[(i + 2 + raw[i + 1]) & 15] for i in range(start, end))

    def word(self):
        return int.from_bytes(self.take(2), "big")

    def xor(self, start, mask):
        if start + len(mask) <= len(self.raw):
            for offset, value in enumerate(mask, start):
                self.raw[offset] ^= value

    def swap(self, start, left, right, width):
        left += start
        right += start
        if right + width <= len(self.raw):
            self.raw[left:left + width], self.raw[right:right + width] = (
                self.raw[right:right + width], self.raw[left:left + width]
            )

    def substitute(self, start, width, table):
        end = start + width
        if end <= len(self.raw):
            self.raw[start:end] = self.raw[start:end].translate(table)


POOL_XORS = {
    (0x99, 0xdb): (0x21f, bytes.fromhex("e67c36fb8751f9")),
    (0x79, 0xf1): (0x36, bytes.fromhex("eb735c0a12098bdf21888a")),
    (0x79, 0xf0): (0x3e3, bytes.fromhex("bbfd10ea14d7da313a6a4a95b9910fdf")),
    (0x69, 0x72): (0x106, bytes.fromhex("2d0e4156f960fd")),
    (0x69, 0x6e): (0x294, bytes.fromhex("399b72")),
    (0x69, 0x74): (0x3eb, bytes.fromhex("5f197b8fbea0ef28c8")),
    (0x85, 0x07): (0x1d2, bytes.fromhex("54660e750a")),
}
POOL_SWAPS = {
    (0x99, 0xdc): (0x1ab, 0x27c, 9),
    (0x79, 0xf4): (0x17, 0x3ce, 9),
    (0x79, 0xf2): (0x324, 0x3bb, 9),
    (0x71, 0x76): (0x2a, 0x2e1, 6),
    (0x69, 0x70): (0x20b, 0x2f0, 7),
    (0x81, 0xe7): (0x194, 0x37e, 7),
    (0x85, 0xff): (0xae, 0x1c0, 3),
    (0x75, 0x53): (0x38, 0x78, 9),
    (0x75, 0x5d): (0x23, 0x48, 8),
    (0x75, 0x59): (0x159, 0x325, 12),
    (0x7d, 0x26): (0x72, 0x3cf, 10),
    (0x7d, 0x2c): (0x9d, 0x38c, 4),
    (0x7d, 0x28): (0x1b1, 0x27c, 16),
}
CLASS_OPERANDS = {
    # Fitted on a libs.jar pool of 9384 entries; the old 0x1fff mask dropped bit 13.
    0xda: lambda a: (rotate(a, 10) ^ 0x460) - 0x102c,
    0xdb: lambda a: rotate(a, 7),
    0xdc: lambda a: (a + 0x733b) ^ 0x16d9,
    0xdd: lambda a: rotate(a, 2) ^ 0x5d5a,
    # Refit on live pools with indices up to 4076 (the archive maximum is 4096).
    0xde: lambda a: (a ^ 0x3726) + 0x05c5,
}
FLOAT_BITS = {
    # Prefer the additive archive form; variant 00 differs from live CP bits.
    0xef: lambda word: word - 0xbd8bcd8c,
    0x00: lambda word: (word ^ 0xd22caf37) - 0x092e6734,
    0xe7: lambda word: rotate(word, 26, 32),
    0xf7: lambda word: word - 0x48af6a12,
    0xff: lambda word: (word + 0x2ecc911a) ^ 0x634bfae5,
}
STRING_OPERANDS = {
    0x00: lambda word: word - 0x34d,
    0x10: lambda word: rotate((rotate(word, 5) + 0x2fa7) & 65535, 1),
    0x20: lambda word: rotate(word, 4) ^ 0x1ec2,
    0x30: lambda word: word - 0x3998,
    0x40: lambda word: (word ^ 0xa8b6) - 0x2fed,
}
PAIR_TAGS = {0x69: 11, 0x75: 9, 0x79: 12, 0x7d: 10}
PAIR_OPERANDS = {
    (0x69, 0x6e): lambda a, b: (b ^ 0xca23, rotate(a, 2) - 0x7a37),
    (0x69, 0x70): lambda a, b: (a - 0xf1a2, b ^ 0x877c),
    # 0x6972/0x6974/0x6976/0x7d27 were refit on live pools of large classes: the old
    # constants only held for indices below ~480. 0x6976 and 0x7d27 add inside a low bit
    # lane without carrying into the high lane, which is xored instead.
    # Bits 11+ are 0xb minus the lane, not xor 0xb: they differ from index 0x2000 (libs.jar).
    (0x69, 0x72): lambda a, b: (((((b + 0x0ade) & 0x7ff) ^ 0x10d)
                                 | (((0xb - ((b + 0x0ade) >> 11)) & 0x1f) << 11)), a ^ 0x8581),
    # shortcut: lane split at bit 12 rests on index 9908 (RU libs.jar); a split at
    # bit 13 fits the same data. Refit if an index 0x1000..0x1fff misparses.
    (0x69, 0x74): lambda a, b: (rotate(b, 9) - 0xaefd, ((((a + 0x0912) & 0xfff) ^ 0xfde)
                                | (((((a + 0x0912) & 65535) >> 12) - 3) & 0xf) << 12)),
    (0x69, 0x76): lambda a, b: (rotate(b, 5) ^ 0x3be, split_lane(rotate(a, 4), 12, 0x0a48, 0xb)),
    (0x75, 0x53): lambda a, b: (a ^ 0x57cc, b ^ 0x6526),
    (0x75, 0x59): lambda a, b: (a - 0x645e, (rotate(b, 7) ^ 0xbd16) + 0xc939),
    (0x75, 0x5b): lambda a, b: ((b ^ 0x2713) + 0x366c, a ^ 0xae6a),
    (0x75, 0x5d): lambda a, b: (((a - 0x44b3) & 65535) ^ 0x4b34, b - 0xf136),
    (0x75, 0x5f): lambda a, b: (b ^ 0xe267, a - 0x55e2),
    (0x79, 0xf0): lambda a, b: (rotate(b, 7), a ^ 0x2354),
    (0x79, 0xf1): lambda a, b: (rotate(b, 10) - 0x7508, ((a - 0x6945) ^ 0x598a) + 0x7ff7),
    (0x79, 0xf2): lambda a, b: (rotate(a ^ 0x1355, 2) + 0x0ad8, b - 0x4dc),
    (0x79, 0xf3): lambda a, b: (b ^ 0x4b9a, rotate(a, 1)),
    (0x79, 0xf4): lambda a, b: (a - 0x1d12, rotate(b, 12)),
    (0x7d, 0x25): lambda a, b: (rotate((b + 0xe88f) & 65535, 13) ^ 0x0318, rotate(a, 7) ^ 0x92e0),
    (0x7d, 0x26): lambda a, b: (a ^ 0x5c9f, rotate(b, 15)),
    # High lane subtracts 0x1a; xor only matched it below index 0x2000 (libs.jar pools).
    (0x7d, 0x27): lambda a, b: (b - 0x9a8f, ((rotate(a, 14) + 0x155) & 0x7ff)
                                | ((((rotate(a, 14) >> 11) - 0x1a) & 0x1f) << 11)),
    (0x7d, 0x28): lambda a, b: (rotate(a, 14) ^ 0x4733, (((b ^ 0x4ee7) + 0x1575) & 65535) ^ 0x612b),
    (0x7d, 0x2c): lambda a, b: (((a - 0xdc8d) & 65535) ^ 0x26e0, b - 0x564a),
}


def constant_pool(stream, count, substitutions, *, observed=None):
    pool = [None] if observed is None else observed
    encoded = bytearray(pack(">H", count))
    while len(pool) < count:
        start = stream.cursor
        stream.xor(start + 0x179, bytes.fromhex("38f67abf29209cfa21bbd3d4aef903"))
        tag = stream.take(1)[0]
        if tag == 0x8d:
            word = int.from_bytes(stream.take(2), "little")
            length = ((rotate(word, 1) - 0xaf) & 65535) ^ 0x116
            # Bit 0x400 is stored inverted from bit 0x200: fitted on every Utf8
            # of libs.jar (lengths 0..33541), including the old wrap cases.
            if not length & 0x200:
                length -= 0x400
            # shortcut: bit 0x8000 ^= bit 0x4000 rests on one string (65534 bytes,
            # kotlin d1 in libs.jar); refit if a long Utf8 ever misparses.
            length ^= (length & 0x4000) << 1
            value = stream.take(length)
            standard, payload = 1, pack(">H", len(value)) + value
        elif tag == 0x89:
            standard, value = 3, int.from_bytes(stream.take(4), "big") ^ 0xc098bc84
            payload = pack(">I", value)
        else:
            variant = stream.take(1)[0]
            key = tag, variant
            if key in POOL_XORS:
                offset, mask = POOL_XORS[key]
                stream.xor(start + offset, mask)
            if key in POOL_SWAPS:
                stream.swap(start, *POOL_SWAPS[key])
            if key in substitutions:
                offset, width, table = substitutions[key]
                stream.substitute(start + offset, width, table)
            if tag == 0x99 and variant in CLASS_OPERANDS:
                standard, value = 7, CLASS_OPERANDS[variant](stream.word()) & 65535
                payload = pack(">H", value)
            elif tag == 0xad and variant in STRING_OPERANDS:
                standard = 8
                value = STRING_OPERANDS[variant](stream.word()) & 65535
                # The game archive puts each string's Utf8 right before it;
                # library classes share Utf8 entries anywhere in the pool.
                # validate_pool checks the target once the pool is complete.
                if not 0 < value < count:
                    raise UnsupportedClass("string_operand", f"CP #{len(pool)} points at #{value}")
                payload = pack(">H", value)
            elif tag == 0x81 and variant in FLOAT_BITS:
                standard = 4
                value = FLOAT_BITS[variant](int.from_bytes(stream.take(4), "big")) & 0xffffffff
                payload = pack(">I", value)
            elif tag in (0x71, 0x85):
                standard = 6 if tag == 0x71 else 5
                payload = stream.take(8)
                value = None
                if len(pool) + 1 >= count:
                    raise UnsupportedClass("constant_pool_width", f"missing slot after CP #{len(pool)}")
            elif key in PAIR_OPERANDS:
                standard = PAIR_TAGS[tag]
                value = tuple(word & 65535 for word in PAIR_OPERANDS[key](stream.word(), stream.word()))
                payload = pack(">2H", *value)
            else:
                raise UnsupportedClass("constant_pool_tag", f"CP #{len(pool)} tag {tag:02x}/{variant:02x}")
        encoded.extend(bytes((standard,)) + payload)
        pool.append((standard, value))
        if standard in (5, 6):
            pool.append((0, None))
    return pool, bytes(encoded)


def cp_value(pool, index, tag):
    if 0 < index < len(pool) and pool[index][0] == tag:
        return pool[index][1]
    raise UnsupportedClass("constant_pool_reference", f"CP #{index} must have tag {tag}")


def validate_pool(pool):
    for tag, value in pool[1:]:
        if tag in (7, 8):
            cp_value(pool, value, 1)
        elif tag == 12:
            for index in value:
                cp_value(pool, index, 1)
        elif tag in (9, 10, 11):
            cp_value(pool, value[0], 7)
            cp_value(pool, value[1], 12)


# Only instructions with established operand or padding interpretation.
INSTRUCTIONS = {
    0x05: (1, 0x00), 0x1a: (1, 0x00), 0x20: (1, 0x00),
    0x44: (1, 0x00), 0x6d: (1, 0x00),
    0x38: (1, 0x2a), 0x7b: (3, 0x1f), 0x77: (3, 0x5d),
    0x7c: (1, 0xb1), 0x50: (1, 0xac), 0x92: (1, 0xad),
    0x4c: (3, 0xb5), 0x81: (3, 0xb4), 0xae: (3, 0xb2),
    0x79: (3, 0xb7), 0x48: (3, 0xb8), 0x86: (3, 0xb6),
    0x0e: (5, 0x03), 0x15: (3, 0x85), 0x24: (5, 0x68),
    0x2c: (3, 0x61), 0x53: (3, 0x1e), 0x5f: (3, 0x07),
    0x73: (4, 0x06), 0x76: (5, 0x58), 0xa6: (5, 0x05),
    0xb4: (5, 0x3f), 0xb9: (3, 0x81), 0xcc: (4, 0x20),
    0x55: (2, 0x16), 0x8e: (2, 0x15), 0xa7: (2, 0x19),
    0x3a: (2, 0x36), 0x3d: (2, 0x37), 0x90: (2, 0x3a),
    0xd2: (1, 0xbf),
    0xc4: (5, 0x60), 0xb2: (3, 0x64), 0x93: (5, 0x7e),
    0x43: (3, 0x82), 0xaf: (3, 0x80), 0x0b: (4, 0x78),
    0x69: (5, 0x7c), 0x6f: (3, 0x7a), 0x08: (5, 0x74),
    0x06: (5, 0x92), 0x07: (4, 0x91), 0x0f: (4, 0x93),
    0x03: (3, 0x08), 0x68: (3, 0x04), 0xc5: (3, 0x02),
    0x34: (2, 0x10), 0xbe: (3, 0x11), 0x8a: (3, 0x84),
    0xdb: (2, 0x15), 0x8c: (2, 0x17), 0x5b: (2, 0x38),
    0xc1: (2, 0x18), 0xd1: (2, 0x39), 0xdc: (1, 0x2a),
    0xe8: (1, 0x2a),
    0x52: (3, 0xbb), 0x27: (3, 0xc0), 0xba: (5, 0x59),
    0x7e: (1, 0xb0), 0x46: (5, 0x01),
    0x7a: (4, 0x5f), 0xd3: (4, 0x77), 0x8b: (5, 0x6d),
    0x31: (3, 0xb3), 0xce: (5, 0xb9), 0xbd: (3, 0x56), 0x9e: (3, 0x89),
    0x28: (2, 0x12), 0x9c: (3, 0x13), 0xc3: (4, 0x32),
    0x99: (3, 0x5a), 0x9b: (3, 0x57), 0x63: (3, 0xc1),
    0x2e: (3, 0x0b), 0x2f: (3, 0x14),
    0x78: (3, 0x2f), 0x67: (1, 0x34), 0x1e: (3, 0x33),
    0xb5: (4, 0x4f), 0xa8: (1, 0xbe), 0xb1: (3, 0x7d),
    0x2d: (4, 0x79), 0x35: (3, 0x8c), 0x84: (4, 0x8b),
    0x4d: (5, 0x86), 0x6c: (1, 0xae), 0xc2: (1, 0xaf),
    0x3f: (4, 0x70), 0xcd: (4, 0x0c), 0x5e: (3, 0xbd),
    0x5c: (3, 0x94), 0x18: (4, 0x09), 0xc0: (5, 0x97),
    0x7f: (3, 0x0e), 0x47: (5, 0x95),
    0x29: (5, 0x53), 0xa0: (5, 0x65), 0x9f: (3, 0x31),
    0x64: (4, 0x00), 0xac: (5, 0x83), 0x13: (5, 0x30),
    0x09: (3, 0x35), 0x58: (5, 0x2e), 0x6e: (3, 0x66),
    0xcb: (3, 0x6e), 0x1f: (5, 0x75),
    0x82: (5, 0x6a), 0x32: (3, 0x6c), 0x8d: (5, 0x51),
    0xc7: (4, 0x8d), 0x0c: (5, 0x6f), 0x42: (2, 0xbc),
    0x11: (5, 0x54),
    0x95: (5, 0x62), 0xb8: (3, 0x63),
    # Value-duplicating stores `a[i++] = v` need the copy below array and index:
    # with dup_x1/dup2_x1 here ASM's BasicVerifier rejects 438 methods, with
    # dup_x2/dup2_x2 it accepts all of them.
    0x80: (4, 0x5b), 0x37: (5, 0x5e),
    # Synchronized blocks: 0xc9 follows `dup; astore` (enter), 0x02 occurs twice
    # per block (normal and exceptional exit).
    0xc9: (1, 0xc2), 0x02: (1, 0xc3),
    # Both stores write 16 bits; canonical char/short names follow the verifier.
    0xb7: (4, 0x5c), 0x2a: (3, 0x55), 0xbf: (3, 0x50), 0xad: (4, 0x69), 0xcf: (3, 0x73),
    # multianewarray: the bytes after it are an untransformed Class index and the
    # dimension count; the pushed dimensions before it match that count.
    0x10: (4, 0xc5),
}
for standard, variants in (
        (0x1a, ((0x6b, 5), (0x62, 4), (0x33, 4), (0xa9, 4))),
        (0x3b, ((0x14, 4), (0x19, 3), (0x83, 3), (0x4b, 4))),
        (0x2a, ((0xdc, 1), (0xa4, 3), (0x61, 3), (0x4e, 4))),
        (0x4b, ((0x74, 3), (0x3b, 4), (0xab, 4), (0x59, 4))),
        (0x1e, ((0x53, 3), (0x7b, 3), (0xcc, 4), (0x0a, 5))),
        (0x3f, ((0xb4, 5), (0xa5, 3), (0x57, 3), (0x8f, 4))),
        (0x22, ((0x97, 4), (0x17, 4), (0x88, 3), (0x89, 3))),
        (0x43, ((0x98, 3), (0x41, 4), (0xc6, 5), (0xbb, 4))),
        (0x26, ((0x66, 5), (0x3e, 3), (0x9a, 5), (0x49, 4))),
        (0x47, ((0xb6, 4), (0x91, 4), (0x56, 5), (0xaa, 4)))):
    for index, (opcode, width) in enumerate(variants):
        INSTRUCTIONS[opcode] = width, standard + index

REF_TAGS = {0xb2: 9, 0xb3: 9, 0xb4: 9, 0xb5: 9, 0xb6: 10, 0xb7: 10,
            0xb8: 10, 0xb9: 11, 0xbb: 7, 0xbd: 7, 0xc0: 7, 0xc1: 7}
TERMINAL_OPCODES = {0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1, 0xbf, 0xa7, 0xc8, 0xaa, 0xab}
BRANCHES = {
    0x00: 0xa4, 0x01: 0xa3, 0x5a: 0xa1, 0x70: 0xa0, 0x96: 0x9f, 0xbc: 0xa2,
    0x0d: 0x9d, 0x1d: 0x9b, 0x21: 0x9c, 0x3c: 0x99, 0x60: 0x9e, 0xca: 0x9a,
    0x72: 0xa5, 0x75: 0xa6, 0x71: 0xc7, 0xd4: 0xc6, 0x26: 0xa7, 0x25: 0xc8,
}
# The verifier accepts c8; f3/ee are runtime rewrites, kept for live decoding.
SWITCHES = {0xa1: 0xaa, 0xc8: 0xab, 0xf3: 0xab, 0xee: 0xab}
WIDE_OPCODES = {0x8e, 0x3a, 0xa7, 0x90, 0x55, 0x3d, 0x8c, 0x5b, 0xc1, 0xd1, 0x8a}
INTEGER_TRANSFORMS = {
    0xc0: ((0x60, 0xc26de84c),),
    0x63: ((0x64, 0xc26de84c),),
    0x12: ((0x60, 0x4953912f), (0x82, 0x69c42b23)),
    0xf4: ((0x82, 0x69c42b23), (0x64, 0x4953912f)),
    0xd6: ((0x60, 0x6cc150fb),),
    0x98: ((0x64, 0x6cc150fb),),
    0x5a: ((0x82, 0x5044dc48), (0x60, 0x4b9fa14e)),
    0xf0: ((0x64, 0x4b9fa14e), (0x82, 0x5044dc48)),
}

SHORT_TRANSFORMS = {
    0xbb: ((0x64, 0x23e0), (0x82, -0x456e), (0x60, -0x2952), (0x60, -0x3cc7)),
    0xaf: ((0x64, -0x3cc7), (0x64, -0x2952), (0x82, -0x456e), (0x60, 0x23e0)),
    0x3a: ((0x82, 0x0c58), (0x64, 0x551e)),
    0xc3: ((0x60, 0x551e), (0x82, 0x0c58)),
}


LONG_TRANSFORMS = {
    0x51: {
        0x16: (
            (0x61, 0xc487e9870bc4d360),
            (0x65, 0xbe8e057c311ba002),
            (0x61, 0x3d00006923d7afcf),
        ),
        0x44: (
            (0x65, 0xa7abc1f01d1ccc6f),
            (0x65, 0xf32a7ee0afc1c911),
            (0x65, 0xb74ee7f8bbbebc85),
            (0x65, 0x6a420b6dd5bbabad),
        ),
        0x64: (
            (0x61, 0x01a88254e22f4869),
            (0x83, 0x6c7d43767227dc66),
            (0x65, 0xfef04c6d09d1f475),
            (0x65, 0xd058ed2a87058dfe),
            (0x65, 0x054fb5a14e624df2),
        ),
        0x8e: (
            (0x83, 0x8d84b54c63ad7ae7),
            (0x65, 0xf5ee9d6266b31c2e),
            (0x83, 0x7e056772c11cb837),
        ),
        0x97: (
            (0x65, 0x4bee273224037054),
            (0x65, 0x550a8ecce3646921),
            (0x61, 0x2d4a20e585f0bf96),
            (0x83, 0x5b870e300c4e662f),
            (0x65, 0x9d1c5c1982f88129),
        ),
        0xb4: (
            (0x65, 0x0a7e7078cf2f197a),
            (0x65, 0x5e1f89103c7f3489),
            (0x65, 0x368b36bc0e42a447),
        ),
        0xbd: (
            (0x83, 0x5e3cfc7cd3e72eaa),
            (0x83, 0x7b8116d2f09787f8),
            (0x83, 0xc01b7ea78e9f7f64),
            (0x83, 0xea8e68a41a4a2b83),
            (0x61, 0xcafbc5cb08193240),
            (0x61, 0xacc852f1818ae8a9),
        ),
    },
    0x94: {
        0x03: (
            (0x61, 0x054fb5a14e624df2),
            (0x61, 0xd058ed2a87058dfe),
            (0x61, 0xfef04c6d09d1f475),
            (0x83, 0x6c7d43767227dc66),
            (0x65, 0x01a88254e22f4869),
        ),
        0x1a: (
            (0x65, 0x3d00006923d7afcf),
            (0x61, 0xbe8e057c311ba002),
            (0x65, 0xc487e9870bc4d360),
        ),
        0x4f: (
            (0x65, 0xb0ec91963b97f6cb),
            (0x65, 0xe50247b30af724fa),
            (0x83, 0x64b4a7db85ec11cc),
            (0x65, 0x8a38316720f21f44),
        ),
        0xa3: (
            (0x65, 0xc47984bb63ebc2ce),
            (0x61, 0x05573e42b1a031b6),
            (0x83, 0xe8aa71b51687ff67),
            (0x83, 0x0fbf933b2ccb9ec4),
        ),
        0xd0: (
            (0x61, 0x6a420b6dd5bbabad),
            (0x61, 0xb74ee7f8bbbebc85),
            (0x61, 0xf32a7ee0afc1c911),
            (0x61, 0xa7abc1f01d1ccc6f),
        ),
        0xef: (
            (0x61, 0x9d1c5c1982f88129),
            (0x83, 0x5b870e300c4e662f),
            (0x65, 0x2d4a20e585f0bf96),
            (0x61, 0x550a8ecce3646921),
            (0x61, 0x4bee273224037054),
        ),
        0xf4: (
            (0x83, 0x7e056772c11cb837),
            (0x61, 0xf5ee9d6266b31c2e),
            (0x83, 0x8d84b54c63ad7ae7),
        ),
    },
    0xd0: {
        0x16: (
            (0x65, 0xacc852f1818ae8a9),
            (0x65, 0xcafbc5cb08193240),
            (0x83, 0xea8e68a41a4a2b83),
            (0x83, 0xc01b7ea78e9f7f64),
            (0x83, 0x7b8116d2f09787f8),
            (0x83, 0x5e3cfc7cd3e72eaa),
        ),
        0x1c: (
            (0x61, 0x8a38316720f21f44),
            (0x83, 0x64b4a7db85ec11cc),
            (0x61, 0xe50247b30af724fa),
            (0x61, 0xb0ec91963b97f6cb),
        ),
        0x37: (
            (0x61, 0x105c435985315e57),
            (0x61, 0xcdaeb191f00a39fd),
            (0x83, 0xce9c1ed891fcfe9d),
        ),
        0x41: (
            (0x83, 0x0fbf933b2ccb9ec4),
            (0x83, 0xe8aa71b51687ff67),
            (0x65, 0x05573e42b1a031b6),
            (0x61, 0xc47984bb63ebc2ce),
        ),
        0x67: (
            (0x61, 0x368b36bc0e42a447),
            (0x61, 0x5e1f89103c7f3489),
            (0x61, 0x0a7e7078cf2f197a),
        ),
        0xe3: (
            (0x83, 0xce9c1ed891fcfe9d),
            (0x65, 0xcdaeb191f00a39fd),
            (0x65, 0x105c435985315e57),
        ),
    },
}


def translate_long_transform(operations, result):
    for opcode, constant in operations:
        # Assemble the constant from unsigned 16-bit chunks without changing the pool.
        for shift in (48, 32, 16, 0):
            if shift != 48:
                result.extend((0x10, 16, 0x79))  # bipush 16; lshl
            result.append(0x11)  # sipush
            result.extend(pack(">H", (constant >> shift) & 65535))
            result.extend((0x92, 0x85))  # i2c; i2l
            if shift != 48:
                result.append(0x81)  # lor
        result.append(opcode)


def translate_integer_transform(selector, result, transforms=INTEGER_TRANSFORMS):
    operations = transforms.get(selector, ())
    if not operations:
        result.append(0x00)
        return
    for operation, value in operations:
        # Build a category-1 int with two short pushes without changing the pool.
        # The sequence needs two extra stack slots above the original operand.
        high = (value + 0x8000) >> 16
        result.extend(pack(">BH", 0x11, high & 65535))
        result.extend((0x10, 16, 0x78))
        result.extend(pack(">BH", 0x11, value & 65535))
        result.extend((0x60, operation))


def translate_switch(code, cursor, result, branches):
    standard = SWITCHES[code[cursor]]
    start = (cursor + 4) & ~3
    default, first = unpack_from(">2i", code, start)
    result.append(standard)
    result.extend(bytes(-len(result) % 4))
    branches.append((cursor, cursor + default, len(result), 4))
    result.extend(bytes(4))
    if standard == 0xaa:
        last, = unpack_from(">i", code, start + 8)
        count = last - first + 1
        start += 12
        if not 0 < count <= (len(code) - start) // 4:
            raise UnsupportedClass("switch_table", f"BCI {cursor}, range {first}:{last}")
        result.extend(pack(">2i", first, last))
        for index in range(count):
            offset, = unpack_from(">i", code, start + index * 4)
            branches.append((cursor, cursor + offset, len(result), 4))
            result.extend(bytes(4))
        return start + count * 4
    count = first
    start += 8
    if not 0 <= count <= (len(code) - start) // 8:
        raise UnsupportedClass("switch_pairs", f"BCI {cursor}, count {count}")
    pairs = sorted(unpack_from(">2i", code, start + index * 8) for index in range(count))
    if len({key for key, _ in pairs}) != count:
        raise UnsupportedClass("switch_pairs", f"BCI {cursor}, duplicate key")
    result.extend(pack(">i", count))
    for key, offset in pairs:
        result.extend(pack(">i", key))
        branches.append((cursor, cursor + offset, len(result), 4))
        result.extend(bytes(4))
    return start + count * 8


def interface_argument_slots(pool, index):
    _, name_and_type = cp_value(pool, index, 11)
    _, descriptor_index = cp_value(pool, name_and_type, 12)
    descriptor = cp_value(pool, descriptor_index, 1)
    parameters, closing, _ = descriptor.partition(b")")
    if not parameters.startswith(b"(") or not closing:
        raise UnsupportedClass("invokeinterface_descriptor", repr(descriptor))
    count = 1
    cursor = 1
    while cursor < len(parameters):
        start = cursor
        while cursor < len(parameters) and parameters[cursor] == ord("["):
            cursor += 1
        if cursor == len(parameters):
            raise UnsupportedClass("invokeinterface_descriptor", repr(descriptor))
        kind = parameters[cursor]
        cursor += 1
        if kind == ord("L"):
            end = parameters.find(b";", cursor)
            if end <= cursor:
                raise UnsupportedClass("invokeinterface_descriptor", repr(descriptor))
            cursor = end + 1
        elif kind not in b"BCDFIJSZ":
            raise UnsupportedClass("invokeinterface_descriptor", repr(descriptor))
        count += 2 if cursor == start + 1 and kind in b"JD" else 1
    if count > 255:
        raise UnsupportedClass("invokeinterface_descriptor", repr(descriptor))
    return count


RUNTIME_INSTRUCTIONS = {
    0x04: (3, 0x96),  # fcmpg
    0x12: (5, 0x8f),  # d2l
    0x16: (5, 0x98),  # dcmpg
    0x1b: (5, 0x6b),  # dmul
    0x1c: (3, 0x7b),  # lshr
    0x22: (5, 0x8a),  # l2d
    0x30: (3, 0x7f),  # land
    0x39: (3, 0x90),  # d2f
    0x45: (5, 0x0a),  # lconst_1
    0x4a: (3, 0x52),  # dastore
    0x5d: (3, 0x72),  # frem
    0x6a: (3, 0x0d),  # fconst_2
    0x85: (3, 0x76),  # fneg
    0x87: (4, 0x67),  # dsub
    0x9d: (4, 0x88),  # l2i
    0xa2: (4, 0x8e),  # d2i
    0xa3: (5, 0x87),  # i2d
    0xb0: (4, 0x0f),  # dconst_1
    0xb3: (4, 0x71),  # lrem
    # fast_icaload: the handler runs iload idx + the caload that still follows
    # at +2 (seen in JDK classes dumped from the live JVM).
    0xeb: (2, 0x15),
    # Read from their interpreter handlers (live JDK classes):
    0xe5: (3, 0xb5),  # fast byte/boolean putfield (mov byte)
    0xec: (3, 0xb5),  # fast char/short putfield (mov word)
    0xea: (3, 0xb4),  # fast char getfield (movzx word)
    0xf6: (3, 0xb6),  # invokehandle: signature-polymorphic invokevirtual
    0xed: (1, 0xb1),  # return_register_finalizer (Object.<init>)
    0xd7: (3, 0xb4),
    0xd8: (3, 0xb4),
    0xd9: (3, 0xb5),
    0xdd: (3, 0xb4),
    0xde: (3, 0xb5),
    0xdf: (3, 0xb5),
    0xe1: (3, 0xb5),
    0xe2: (3, 0xb4),
    0xe3: (3, 0xb5),
    0xe9: (3, 0xb4),
    0xf0: (3, 0xb5),
    0xf2: (3, 0xb4),
    0xf4: (3, 0xb5),
    0xf5: (3, 0xb4),
    0xf8: (2, 0x15),  # iload
}


# The archive uses the same encoding for the rare float/long/double operations first
# identified in live method bodies (confirmed against large archive variants). The
# quickened field accessors (standard 0xb4/0xb5) and 0xf8 are runtime-only rewrites.
for _opcode, _instruction in RUNTIME_INSTRUCTIONS.items():
    if _instruction[1] not in (0xb4, 0xb5) and _opcode != 0xf8:
        INSTRUCTIONS.setdefault(_opcode, _instruction)


_WIDE_BRANCH = {0xA7: 0xC8, 0xA8: 0xC9}  # goto->goto_w, jsr->jsr_w


def _relayout_unconditional_branches(result, positions, branches, code_length):
    """Widen goto/jsr whose displacement overflows signed-16 after instruction expansion.

    Each branch chunk is [opcode][2 offset bytes]; widening adds 2 bytes and needs no new
    StackMapTable frame (the byte after an unconditional jump is not a new branch target),
    so relocating every attribute through the returned positions stays correct. The caller
    guarantees a switch-free method (switch padding is alignment-sensitive) and that every
    overflowing short branch is a goto/jsr; a conditional still reaches the refusal below.
    """
    order = sorted(positions, key=positions.get)
    boundaries = [positions[bci] for bci in order] + [len(result)]
    one_branch = {entry[0]: entry for entry in branches}
    widened = set()
    while True:
        new_positions = {}
        offset = 0
        for index, bci in enumerate(order):
            new_positions[bci] = offset
            offset += boundaries[index + 1] - boundaries[index] + (2 if bci in widened else 0)
        changed = False
        for start, target, _patch, width in branches:
            if width != 2 or start in widened or result[positions[start]] not in _WIDE_BRANCH:
                continue
            if not -0x8000 <= new_positions[target] - new_positions[start] < 0x8000:
                widened.add(start)
                changed = True
        if not changed:
            break
    new_positions[code_length] = offset
    output = bytearray()
    for index, bci in enumerate(order):
        chunk = bytearray(result[boundaries[index]:boundaries[index + 1]])
        if bci in one_branch:
            start, target, _patch, width = one_branch[bci]
            displacement = new_positions[target] - new_positions[start]
            if start in widened:
                chunk = bytearray((_WIDE_BRANCH[chunk[0]],)) + displacement.to_bytes(4, "big", signed=True)
            else:
                limit = 1 << (8 * width - 1)
                if not -limit <= displacement < limit:
                    raise UnsupportedClass("branch_displacement", f"BCI {start} targets {target}")
                chunk[1:1 + width] = displacement.to_bytes(width, "big", signed=True)
        output += chunk
    return bytes(output), new_positions


def translate_code(code, pool, *, reference_index=None):
    result = bytearray()
    positions = {}
    branches = []
    extra_stack = 0
    has_switch = False
    cursor = 0
    while cursor < len(code):
        opcode = code[cursor]
        if reference_index is not None and opcode in (0xe6, 0xe7, 0xef):
            width = {0xe6: 2, 0xe7: 3, 0xef: 4}[opcode]
            end = cursor + width
            if end > len(code):
                raise UnsupportedClass("truncated_code", f"BCI {cursor}")
            positions[cursor] = len(result)
            if opcode == 0xef:
                standard = 0x15
                result.extend((standard, code[cursor + 1]))
                positions[cursor + 2] = len(result)
                result.extend((standard, code[cursor + 3]))
            else:
                index = reference_index(0x12, code[cursor + 1:end])
                cp_value(pool, index, 8)
                standard = 0x13
                result.extend(b"\x13" + pack(">H", index))
            cursor = end
            continue
        if reference_index is not None and opcode in (0xe0, 0xe4, 0xf9):
            end = cursor + 4
            if end > len(code):
                raise UnsupportedClass("truncated_code", f"BCI {cursor}")
            positions[cursor] = len(result)
            standard = 0xb4
            index = reference_index(standard, code[cursor + 2:end])
            cp_value(pool, index, REF_TAGS[standard])
            result.extend(b"\x2a\xb4" + pack(">H", index))
            cursor = end
            continue
        if opcode == 0x7d:
            if cursor + 2 > len(code):
                raise UnsupportedClass("truncated_code", f"integer transform at BCI {cursor}")
            positions[cursor] = len(result)
            selector = code[cursor + 1]
            translate_integer_transform(selector, result)
            if selector in INTEGER_TRANSFORMS:
                extra_stack = max(extra_stack, 2)
            cursor += 2
            standard = 0x00
            continue
        if opcode == 0x4f:
            if cursor + 2 > len(code):
                raise UnsupportedClass("truncated_code", f"short transform at BCI {cursor}")
            positions[cursor] = len(result)
            selector = code[cursor + 1]
            translate_integer_transform(selector, result, SHORT_TRANSFORMS)
            if selector in SHORT_TRANSFORMS:
                extra_stack = max(extra_stack, 2)
            result.append(0x93)  # i2s
            cursor += 2
            standard = 0x93
            continue
        if opcode in LONG_TRANSFORMS:
            if cursor + 2 > len(code):
                raise UnsupportedClass("truncated_code", f"long transform at BCI {cursor}")
            selector = code[cursor + 1]
            operations = LONG_TRANSFORMS[opcode].get(selector)
            positions[cursor] = len(result)
            if operations is None:
                result.append(0x00)
            else:
                translate_long_transform(operations, result)
                extra_stack = max(extra_stack, 4)
            cursor += 2
            standard = 0x00
            continue
        if opcode == 0x23:
            operation = code[cursor + 1:cursor + 2]
            if not operation or operation[0] not in WIDE_OPCODES:
                raise UnsupportedClass("wide_opcode", f"{operation.hex()} at BCI {cursor}")
            end = cursor + (6 if operation[0] == 0x8a else 4)
            if end > len(code):
                raise UnsupportedClass("truncated_code", f"wide at BCI {cursor}")
            standard = INSTRUCTIONS[operation[0]][1]
            positions[cursor] = len(result)
            result.extend((0xc4, standard))
            result.extend(code[cursor + 2:end])
            cursor = end
            continue
        if opcode in SWITCHES:
            standard = SWITCHES[opcode]
            positions[cursor] = len(result)
            has_switch = True
            cursor = translate_switch(code, cursor, result, branches)
            continue
        if opcode in BRANCHES:
            standard = BRANCHES[opcode]
            width = 4 if standard == 0xc8 else 2
            end = cursor + 1 + width
            if end > len(code):
                raise UnsupportedClass("truncated_code", f"BCI {cursor}")
            displacement = int.from_bytes(code[cursor + 1:end], "big", signed=True)
            positions[cursor] = len(result)
            branches.append((cursor, cursor + displacement, len(result) + 1, width))
            result.extend(bytes((standard,)) + bytes(width))
            cursor = end
            continue
        instruction = RUNTIME_INSTRUCTIONS.get(opcode) if reference_index is not None else None
        if instruction is None:
            instruction = INSTRUCTIONS.get(opcode)
        if instruction is None:
            raise UnsupportedClass("opcode", f"{opcode:02x} at BCI {cursor}")
        width, standard = instruction
        end = cursor + width
        if end > len(code):
            raise UnsupportedClass("truncated_code", f"BCI {cursor}")
        positions[cursor] = len(result)
        result.append(standard)
        if standard in (0x12, 0x13, 0x14):
            operand = code[cursor + 1:end]
            index = int.from_bytes(operand, "big")
            tags = (5, 6) if standard == 0x14 else (3, 4, 7, 8)
            if not (0 < index < len(pool) and pool[index][0] in tags):
                raise UnsupportedClass("ldc_operand", f"BCI {cursor}, CP #{index}")
            result.extend(operand)
        elif standard in REF_TAGS:
            operand = code[cursor + 1:cursor + 3]
            index = int.from_bytes(operand, "big")
            if reference_index is not None:
                index = reference_index(standard, operand)
                operand = pack(">H", index)
            if standard == 0xb9:
                result.extend(operand)
                result.extend((interface_argument_slots(pool, index), 0))
            elif standard in (0xb7, 0xb8) and 0 < index < len(pool) and pool[index][0] == 11:
                result.extend(operand)
            else:
                cp_value(pool, index, REF_TAGS[standard])
                result.extend(operand)
        elif standard == 0xc5:
            # multianewarray: u2 Class index, u1 dimensions (at least 1).
            index = int.from_bytes(code[cursor + 1:cursor + 3], "big")
            dimensions = code[cursor + 3]
            cp_value(pool, index, 7)
            if not dimensions:
                raise UnsupportedClass("multianewarray", f"BCI {cursor}: zero dimensions")
            result.extend(code[cursor + 1:end])
        elif standard in (0x11, 0x84) or width == 2:
            result.extend(code[cursor + 1:end])
        cursor = end
    if not result or standard not in TERMINAL_OPCODES:
        raise UnsupportedClass("code_terminal", "missing supported return or throw")
    for start, target, patch, width in branches:
        if target not in positions:
            raise UnsupportedClass("branch_target", f"BCI {start} targets {target}")
    overflow = any(not -(1 << (8 * width - 1)) <= positions[target] - positions[start] < (1 << (8 * width - 1))
                   for start, target, patch, width in branches)
    if overflow and not has_switch and all(
            width != 2 or result[positions[start]] in _WIDE_BRANCH
            or -0x8000 <= positions[target] - positions[start] < 0x8000
            for start, target, patch, width in branches):
        result, positions = _relayout_unconditional_branches(result, positions, branches, len(code))
        return result, positions, extra_stack
    for start, target, patch, width in branches:
        origin = positions[start]
        displacement = positions[target] - origin
        limit = 1 << (8 * width - 1)
        if not -limit <= displacement < limit:
            raise UnsupportedClass("branch_displacement", f"BCI {start} targets {target}")
        result[patch:patch + width] = displacement.to_bytes(width, "big", signed=True)
    positions[len(code)] = len(result)
    return bytes(result), positions, extra_stack


def attribute(index, payload):
    return pack(">HI", index, len(payload)) + payload


TYPE_ANNOTATIONS = (b"RuntimeVisibleTypeAnnotations", b"RuntimeInvisibleTypeAnnotations")


def annotation_attribute(pool, name, payload, positions=None):
    if name not in (b"RuntimeVisibleAnnotations", b"RuntimeInvisibleAnnotations",
                    b"RuntimeVisibleParameterAnnotations", b"RuntimeInvisibleParameterAnnotations",
                    b"AnnotationDefault", *TYPE_ANNOTATIONS):
        return False
    cursor = 0

    def word():
        nonlocal cursor
        value, = unpack_from(">H", payload, cursor)
        cursor += 2
        return value

    def byte():
        nonlocal cursor
        if cursor >= len(payload):
            raise UnsupportedClass("annotation_value", "truncated annotation")
        value = payload[cursor]
        cursor += 1
        return value

    def value(depth):
        if depth > 64:
            raise UnsupportedClass("annotation_value", "nesting exceeds supported depth")
        tag = byte()
        scalar_tags = {ord(key): kind for key, kind in
                       (("B", 3), ("C", 3), ("I", 3), ("S", 3), ("Z", 3), ("F", 4),
                        ("J", 5), ("D", 6), ("s", 1), ("c", 1), ("e", 1))}
        if tag in scalar_tags:
            cp_value(pool, word(), scalar_tags[tag])
            if tag == ord("e"):
                cp_value(pool, word(), 1)
        elif tag == ord("@"):
            annotation(depth + 1)
        elif tag == ord("["):
            for _ in range(word()):
                value(depth + 1)
        else:
            raise UnsupportedClass("annotation_value", f"tag {tag:02x}")

    def annotation(depth):
        cp_value(pool, word(), 1)
        for _ in range(word()):
            cp_value(pool, word(), 1)
            value(depth)

    def relocate_offset(allow_end=False):
        offset = word()
        if positions is None or offset not in positions or (not allow_end and offset == max(positions)):
            raise UnsupportedClass("type_annotation_offset", str(offset))
        payload[cursor - 2:cursor] = pack(">H", positions[offset])
        return offset

    def type_target():
        target = byte()
        if target in (0x40, 0x41):
            for _ in range(word()):
                start = relocate_offset()
                end = start + word()
                if end not in positions:
                    raise UnsupportedClass("type_annotation_offset", str(end))
                payload[cursor - 2:cursor] = pack(">H", positions[end] - positions[start])
                word()  # local variable slot
        elif target in (0x43, 0x44, 0x45, 0x46):
            relocate_offset()
        elif 0x47 <= target <= 0x4b:
            relocate_offset()
            byte()
        elif target == 0x42 and positions is not None:
            word()  # exception-table index, unchanged by relocation
        elif positions is None:
            if target in (0x00, 0x01, 0x16):
                byte()
            elif target in (0x10, 0x11, 0x12, 0x17):
                word()
            elif target not in (0x13, 0x14, 0x15):
                raise UnsupportedClass("type_annotation_target", hex(target))
        else:
            raise UnsupportedClass("type_annotation_target", hex(target))
        for _ in range(byte()):
            byte()
            byte()

    if name == b"AnnotationDefault":
        value(0)
    elif name in TYPE_ANNOTATIONS:
        for _ in range(word()):
            type_target()
            annotation(0)
    else:
        groups = byte() if b"ParameterAnnotations" in name else 1
        for _ in range(groups):
            for _ in range(word()):
                annotation(0)
    if cursor != len(payload):
        raise UnsupportedClass("annotation_value", f"{len(payload) - cursor} trailing bytes")
    return True


def relocate_stack_map(data, positions, pool):
    count, = unpack_from(">H", data)
    output = bytearray(data[:2])
    cursor = 2
    previous = translated_previous = -1

    def word():
        nonlocal cursor
        value, = unpack_from(">H", data, cursor)
        cursor += 2
        return value

    def types(size):
        nonlocal cursor
        result = bytearray()
        for _ in range(size):
            tag = data[cursor:cursor + 1]
            cursor += 1
            if not tag or tag[0] > 8:
                raise UnsupportedClass("stack_map_type", tag.hex())
            result.extend(tag)
            if tag[0] == 7:
                index = word()
                cp_value(pool, index, 7)
                result.extend(pack(">H", index))
            elif tag[0] == 8:
                result.extend(pack(">H", relocated(word())))
        return result

    code_end = next(reversed(positions))

    def relocated(offset):
        if offset not in positions or offset == code_end:
            raise UnsupportedClass("stack_map_offset", str(offset))
        return positions[offset]

    for _ in range(count):
        frame_type, = unpack_from(">B", data, cursor)
        cursor += 1
        if frame_type < 64:
            delta, extra = frame_type, b""
        elif frame_type < 128:
            delta, extra = frame_type - 64, types(1)
        elif frame_type == 247:
            delta, extra = word(), types(1)
        elif 248 <= frame_type <= 251:
            delta, extra = word(), b""
        elif 252 <= frame_type <= 254:
            delta, extra = word(), types(frame_type - 251)
        elif frame_type == 255:
            delta = word()
            locals_count = word()
            local_types = types(locals_count)
            stack_count = word()
            extra = pack(">H", locals_count) + local_types + pack(">H", stack_count) + types(stack_count)
        else:
            raise UnsupportedClass("stack_map_frame", str(frame_type))
        previous += delta + 1
        translated = relocated(previous)
        delta = translated - translated_previous - 1
        translated_previous = translated
        if frame_type < 64:
            output.extend(bytes((delta,)) if delta < 64 else pack(">BH", 251, delta))
        elif frame_type < 128:
            output.extend(bytes((64 + delta,)) if delta < 64 else pack(">BH", 247, delta))
        else:
            output.extend(pack(">BH", frame_type, delta))
        output.extend(extra)
    if cursor != len(data):
        raise UnsupportedClass("stack_map_tail", f"{len(data) - cursor} trailing bytes")
    return output


def field_attributes(stream, pool, count, descriptor):
    result = bytearray()
    seen = set()
    descriptor = cp_value(pool, descriptor, 1)
    for _ in range(count):
        word = int.from_bytes(stream.take(4), "big")
        length = ((rotate(word, 17, 32) ^ 0xe61cc884) + 0xee274c56) & 0xffffffff
        index = (stream.word() - 0xb342) & 65535
        name = cp_value(pool, index, 1)
        if name in seen:
            raise UnsupportedClass("duplicate_field_attribute", repr(name))
        seen.add(name)
        payload = stream.take(length)
        if name == b"Signature" and length == 2:
            cp_value(pool, int.from_bytes(payload, "big"), 1)
        elif name == b"ConstantValue" and length == 2:
            tag = {b"F": 4, b"J": 5, b"D": 6, b"Ljava/lang/String;": 8}.get(descriptor)
            if descriptor in (b"B", b"C", b"I", b"S", b"Z"):
                tag = 3
            cp_value(pool, int.from_bytes(payload, "big"), tag)
        elif name in (b"Deprecated", b"Synthetic") and not length:
            pass
        elif not annotation_attribute(pool, name, payload) and name in JVM_STANDARD_ATTRIBUTES:
            raise UnsupportedClass("field_attribute", repr(name))
        result.extend(attribute(index, payload))
    return result


def code_attribute(payload, pool):
    word, locals_word = unpack_from(">IH", payload)
    # 0xec4a.... usually; 0xec4b with a carry, 0xec49 for archive code over 64 KiB.
    size = ((word - 0x1ef317f9) & 0xffffffff) ^ 0xcd574c03
    end = 8 + size
    if end + 4 > len(payload):
        raise UnsupportedClass("code_length", str(size))
    code, positions, extra_stack = translate_code(payload[8:end], pool)
    if len(code) > 65535:
        raise UnsupportedClass("translated_code_length", str(len(code)))
    exceptions, = unpack_from(">H", payload, end)
    cursor = end + 2
    handlers = bytearray(pack(">H", exceptions))
    for _ in range(exceptions):
        start, stop, handler, catch = unpack_from(">4H", payload, cursor)
        cursor += 8
        if not (start in positions and stop in positions and handler in positions
                and start < stop and handler < size):
            raise UnsupportedClass("exception_table", f"{start}:{stop} -> {handler}")
        if catch:
            cp_value(pool, catch, 7)
        handlers.extend(pack(">4H", positions[start], positions[stop], positions[handler], catch))
    count, = unpack_from(">H", payload, cursor)
    cursor += 2
    nested = bytearray()
    for _ in range(count):
        index, length = unpack_from(">HI", payload, cursor)
        cursor += 6
        if length > len(payload) - cursor:
            raise UnsupportedClass("code_attribute_length", f"CP #{index}, length {length}")
        data = payload[cursor:cursor + length]
        cursor += length
        name = cp_value(pool, index, 1)
        if name == b"StackMapTable":
            nested.extend(attribute(index, relocate_stack_map(data, positions, pool)))
            continue
        if name == b"StackMap":
            # CLDC preverifier output in old (major < 50) library classes.
            # HotSpot ignores it, and its offsets would need relocation: drop it.
            count -= 1
            continue
        if name in (b"LocalVariableTable", b"LocalVariableTypeTable"):
            variables, = unpack_from(">H", data)
            if len(data) != 2 + 10 * variables:
                raise UnsupportedClass("local_variable_table", "invalid length")
            relocated = bytearray(data[:2])
            for offset in range(2, len(data), 10):
                start, width, variable, descriptor, slot = unpack_from(">5H", data, offset)
                stop = start + width
                if start not in positions or stop not in positions or start == size:
                    raise UnsupportedClass("local_variable_table", f"invalid range {start}:{stop}")
                cp_value(pool, variable, 1)
                cp_value(pool, descriptor, 1)
                relocated.extend(pack(">5H", positions[start], positions[stop] - positions[start],
                                      variable, descriptor, slot))
            nested.extend(attribute(index, relocated))
            continue
        if name in TYPE_ANNOTATIONS:
            relocated = bytearray(data)
            annotation_attribute(pool, name, relocated, positions)
            nested.extend(attribute(index, relocated))
            continue
        if name != b"LineNumberTable" or len(data) < 2:
            if name in JVM_STANDARD_ATTRIBUTES:
                raise UnsupportedClass("code_attribute", repr(name))
            nested.extend(attribute(index, data))
            continue
        lines, = unpack_from(">H", data)
        if len(data) != 2 + 4 * lines:
            raise UnsupportedClass("line_table", "invalid length")
        relocated = bytearray(data[:2])
        high = previous = 0
        for offset in range(2, len(data), 4):
            pc, line = unpack_from(">2H", data, offset)
            # Archive code may exceed 64 KiB; its sorted u2 PCs wrap around.
            if pc < previous and size > 0xffff:
                high += 0x10000
            previous = pc
            pc += high
            if pc not in positions or pc == size:
                raise UnsupportedClass("line_table", f"invalid BCI {pc}")
            relocated.extend(pack(">2H", positions[pc], line))
        nested.extend(attribute(index, relocated))
    if cursor != len(payload):
        raise UnsupportedClass("code_tail", "unconsumed code attribute bytes")
    stack = int.from_bytes(payload[6:8], "little")
    if stack & 0x3f:
        raise UnsupportedClass("code_header", "unexpected low bits in max_stack")
    return (pack(">HHI", (stack >> 6) + extra_stack, locals_word ^ 0xe844, len(code)) + code
            + handlers + pack(">H", count) + nested)


def decode_method_flags(word):
    return ((word + 0x9054) & 65535) ^ 0x9569


def method_table(stream, pool, *, inspect=None):
    count = stream.word() ^ 0x5564
    result = bytearray(pack(">H", count))
    seen = set()
    for _ in range(count):
        attributes, descriptor, flags, name = unpack_from(">4H", stream.take(8))
        stream.xor(stream.cursor + 2 + 0x57, b"\x55\x54\xbb")
        attributes ^= 0x8c36
        descriptor = (descriptor - 0x9a3a) & 65535
        flags = decode_method_flags(flags)
        name ^= 0x7456
        cp_value(pool, name, 1)
        cp_value(pool, descriptor, 1)
        if (name, descriptor) in seen:
            raise UnsupportedClass("duplicate_method", f"CP #{name}/#{descriptor}")
        seen.add((name, descriptor))
        result.extend(pack(">4H", flags, name, descriptor, attributes))
        seen_attributes = set()
        for _ in range(attributes):
            index = (stream.word() - 0x38a0) & 65535
            attribute_name = cp_value(pool, index, 1)
            if attribute_name in seen_attributes:
                raise UnsupportedClass("duplicate_method_attribute", repr(attribute_name))
            seen_attributes.add(attribute_name)
            length = rotate(int.from_bytes(stream.take(4), "big"), 1, 32)
            payload = stream.take(length)
            if inspect is not None:
                continue
            if attribute_name == b"Code" and not flags & 0x0500:
                payload = code_attribute(payload, pool)
            elif attribute_name == b"Signature" and length == 2:
                cp_value(pool, int.from_bytes(payload, "big"), 1)
            elif attribute_name in (b"Deprecated", b"Synthetic") and not length:
                pass
            elif attribute_name == b"MethodParameters" and length and length == 1 + 4 * payload[0]:
                for offset in range(1, length, 4):
                    parameter, _ = unpack_from(">2H", payload, offset)
                    if parameter:
                        cp_value(pool, parameter, 1)
            elif attribute_name == b"Exceptions" and length >= 2:
                exceptions, = unpack_from(">H", payload)
                if length != 2 + 2 * exceptions:
                    raise UnsupportedClass("method_exceptions", f"length {length}, count {exceptions}")
                for offset in range(2, length, 2):
                    exception, = unpack_from(">H", payload, offset)
                    cp_value(pool, exception, 7)
            elif (not annotation_attribute(pool, attribute_name, payload)
                  and attribute_name in JVM_STANDARD_ATTRIBUTES):
                raise UnsupportedClass("method_attribute", repr(attribute_name))
            result.extend(attribute(index, payload))
        if inspect is not None:
            inspect.append((cp_value(pool, name, 1), cp_value(pool, descriptor, 1),
                            flags, b"Code" in seen_attributes))
            continue
        if not flags & 0x0500 and b"Code" not in seen_attributes:
            raise UnsupportedClass("missing_code", f"method CP #{name}/#{descriptor}")
    return result


def class_attributes(stream, pool):
    count = rotate(stream.word(), 5)
    result = bytearray(pack(">H", count))
    for _ in range(count):
        length = rotate(int.from_bytes(stream.take(4), "big"), 2, 32)
        length = ((length ^ 0x452454ed) + 0xce84c590) & 0xffffffff
        index = (rotate(stream.word(), 12) + 0xcb5c) & 65535
        name = cp_value(pool, index, 1)
        data = stream.take(length)
        if name in (b"SourceFile", b"Signature") and length == 2:
            cp_value(pool, int.from_bytes(data, "big"), 1)
        elif name in (b"Deprecated", b"Synthetic") and not length:
            pass
        elif name == b"SourceDebugExtension":
            pass  # opaque modified-UTF-8 text (Kotlin SMAP), no pool references
        elif name == b"EnclosingMethod" and length == 4:
            owner, method = unpack_from(">2H", data)
            cp_value(pool, owner, 7)
            if method:
                cp_value(pool, method, 12)
        elif name == b"InnerClasses" and length >= 2 and (length - 2) % 8 == 0:
            inner_count, = unpack_from(">H", data)
            if length != 2 + 8 * inner_count:
                raise UnsupportedClass("inner_classes_length", str(length))
            for offset in range(2, length, 8):
                inner, outer, simple_name, _ = unpack_from(">4H", data, offset)
                cp_value(pool, inner, 7)
                if outer:
                    cp_value(pool, outer, 7)
                if simple_name:
                    cp_value(pool, simple_name, 1)
        elif not annotation_attribute(pool, name, data) and name in JVM_STANDARD_ATTRIBUTES:
            raise UnsupportedClass("class_attribute", repr(name))
        result.extend(attribute(index, data))
    return result


def _valid_class_name(name, key, entry_name):
    return bool(name) and not any(part in ("", ".", "..") for part in name.split("/")) and not (
        any(char in name for char in ".;[\\\x00") or entry_name(name) != key)


def _class_layout(stream, pool, key, entry_name, hierarchy_table):
    try:
        flags, interface_word, this_word, super_word = unpack_from(">4H", stream.take(8))
        if hierarchy_table is not None:
            stream.substitute(stream.cursor + 0x111, 7, hierarchy_table)
        # interface_word = 0xc350 + (interface_count << 8); classes with 3..8 interfaces exist.
        if this_word != 0x682d or interface_word & 0xff != 0x50 or not 0xc350 <= interface_word <= 0xff50:
            raise UnsupportedClass("class_header", f"this={this_word:04x}, interfaces={interface_word:04x}")
        name = cp_value(pool, cp_value(pool, 2, 7), 1).decode("utf-8")
        if not _valid_class_name(name, key, entry_name):
            raise UnsupportedClass("class_name", name)
        super_index = (super_word - 0x34e) & 65535
        if name == "java/lang/Object":
            # The only class without a super class: the JVM never reads this word
            # for it, and the record holds an arbitrary value (0x356 in the JDK image).
            super_index = 0
        else:
            cp_value(pool, super_index, 7)
        interface_count = (interface_word - 0xc350) >> 8
        interfaces = bytearray(pack(">H", interface_count))
        for _ in range(interface_count):
            interface_index = (stream.word() - 0xaa26) & 65535
            cp_value(pool, interface_index, 7)
            interfaces.extend(pack(">H", interface_index))
        field_count = stream.word() ^ 0x1c7a
        fields = bytearray(pack(">H", field_count))
        seen_fields = set()
        for _ in range(field_count):
            attrs, desc, field_name = unpack_from(">3H", stream.take(6))
            stream.swap(stream.cursor + 2, 0x1b, 0x36f, 14)
            access = stream.word()
            attrs = (rotate(attrs ^ 0x9d7b, 14) - 0x93f6) & 65535
            desc = (desc - 0xc7d5) & 65535
            field_name = rotate(field_name, 4)
            cp_value(pool, desc, 1)
            cp_value(pool, field_name, 1)
            if (field_name, desc) in seen_fields:
                raise UnsupportedClass("duplicate_field", f"CP #{field_name}/#{desc}")
            seen_fields.add((field_name, desc))
            fields.extend(pack(">4H", ((access ^ 0x3e98) - 0x2b4c) & 0x50df, field_name, desc, attrs))
            fields.extend(field_attributes(stream, pool, attrs, desc))
        hierarchy = pack(">3H", rotate(flags, 13), 2, super_index) + interfaces
        return name, hierarchy, fields
    except UnicodeError as error:
        raise UnsupportedClass("class_name_encoding", str(error)) from error


def class_version(header):
    """Return (major, minor) from the record header bytes [0:6].

    Words 2..3 hold the major and 4..5 the minor version:
    major = (word - 0x38ed) ^ 0xa7, minor = word ^ 0xa7. Seen in the archives:
    0x3977/0x00a4 = 45.3, 0x3976 = 46, 0x3984 = 48, 0x3983 = 49, 0x3980 = 52.
    """
    major = ((int.from_bytes(header[2:4], "big") - 0x38ed) & 0xffff) ^ 0xa7
    minor = int.from_bytes(header[4:6], "big") ^ 0xa7
    # JDK 9 loads 45.0 through 53.0.
    if not 45 <= major <= 53 or (major >= 50 and minor):
        raise UnsupportedClass("class_version", header.hex())
    return major, minor


def restore_class(record, table, key, entry_name, substitutions=None, hierarchy_table=None):
    """(internal name, class file) for a decrypted record; UnsupportedClass otherwise."""
    native = _restore_native(record, table, substitutions, hierarchy_table)
    if native is not None:
        name_bytes, data = native
        try:
            name = name_bytes.decode("utf-8")
        except UnicodeError:
            name = None
        if name is not None and _valid_class_name(name, key, entry_name):
            global _native_checked
            if not _native_checked:
                # Self-check once per process: the Rust build must give the Python result.
                expected = restore_class_python(record, table, key, entry_name, substitutions, hierarchy_table)
                if expected != (name, data):
                    raise RuntimeError(f"native decoder disagrees with restore_class.py on {key}; rebuild it")
                _native_checked = True
            return name, data
    return restore_class_python(record, table, key, entry_name, substitutions, hierarchy_table)


# ---- Rust build ------------------------------------------------------------------------

_native_checked = False
_native = {}


def _native_library():
    if "library" not in _native:
        from .class_archive import NATIVE_CIPHER
        library = None
        if NATIVE_CIPHER.is_file() and os.environ.get("SZDEOB_NATIVE", "1") != "0":
            library = ctypes.CDLL(str(NATIVE_CIPHER))
            if hasattr(library, "restore_record"):
                library.restore_config.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
                library.restore_config.restype = ctypes.c_void_p
                library.restore_record.argtypes = [
                    ctypes.c_void_p, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32, ctypes.c_uint16,
                    ctypes.c_uint16, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
                library.restore_record.restype = ctypes.c_int
            else:
                library = None  # an older build with the cipher only
        _native["library"] = library
    return _native["library"]


def _native_config(library, table, substitutions, hierarchy_table):
    key = (bytes(table), id(substitutions), hierarchy_table)
    if key not in _native:
        blob = _native_tables_cached(table, substitutions or {}, hierarchy_table)
        # Keep `substitutions` alive so its id is not reused by another dict.
        _native[key] = (library.restore_config(blob, len(blob)) if blob else None, substitutions)
    return _native[key][0]


def _restore_native(record, table, substitutions, hierarchy_table):
    """(name bytes, class file) from the Rust build, or None (not built, or Python must decide)."""
    library = _native_library()
    if library is None:
        return None
    try:
        count = record.constant_pool_count
        major, minor = class_version(record.scalar_bytes[:6])
    except ValueError:
        return None
    config = _native_config(library, table, substitutions, hierarchy_table)
    if not config:
        return None
    stream = record.stream
    size = ctypes.c_size_t()
    status = 2
    for _ in range(2):
        buffer = _native.get("buffer")
        if buffer is None or len(buffer) < max(size.value, 8 * len(stream) + 65536):
            buffer = _native["buffer"] = ctypes.create_string_buffer(max(size.value, 8 * len(stream) + 65536))
        status = library.restore_record(config, stream, len(stream), count, major, minor,
                                        buffer, len(buffer), ctypes.byref(size))
        if status != 2:
            break
    if status != 0:
        return None
    raw = ctypes.string_at(buffer, size.value)
    length = int.from_bytes(raw[:4], "little")
    return raw[4:4 + length], raw[4 + length:]


def _native_tables_cached(table, substitutions, hierarchy_table):
    """_native_tables(), cached next to the DLL by the decoder source and the tables."""
    from .class_archive import NATIVE_CIPHER
    digest = hashlib.sha256(Path(__file__).read_bytes())
    digest.update(bytes(table))
    digest.update(repr(sorted((k, v[0], v[1], bytes(v[2])) for k, v in substitutions.items())).encode())
    digest.update(bytes(hierarchy_table) if hierarchy_table is not None else b"-")
    path = NATIVE_CIPHER.parent / f"restore-tables-{digest.hexdigest()[:16]}.bin"
    if path.is_file():
        return path.read_bytes()
    try:
        blob = _native_tables(table, substitutions, hierarchy_table)
    except ValueError:
        blob = b""  # a formula the table model cannot express: Python only
    temporary = path.with_suffix(f".{os.getpid()}.tmp")
    temporary.write_bytes(blob)
    os.replace(temporary, path)
    return blob


def _word_table(function):
    return array("H", (function(x) & 0xFFFF for x in range(65536))).tobytes()


def _pair_component(function, component):
    """(source word, 65536-entry table) for one output of a PAIR_OPERANDS formula;
    ValueError when that output depends on both words."""
    rng = random.Random(component)
    sources = set()
    for _ in range(64):
        a, b, a2, b2 = (rng.randrange(65536) for _ in range(4))
        value = function(a, b)[component] & 0xFFFF
        if function(a2, b)[component] & 0xFFFF != value:
            sources.add(0)
        if function(a, b2)[component] & 0xFFFF != value:
            sources.add(1)
    if len(sources) > 1:
        raise ValueError("pair operand component depends on both words")
    source = sources.pop() if sources else 0
    other = rng.randrange(65536)
    if source == 0:
        values = [function(x, 0)[component] & 0xFFFF for x in range(65536)]
        exact = all(function(x, other)[component] & 0xFFFF == values[x] for x in range(65536))
    else:
        values = [function(0, x)[component] & 0xFFFF for x in range(65536)]
        exact = all(function(other, x)[component] & 0xFFFF == values[x] for x in range(65536))
    if not exact:
        raise ValueError("pair operand component depends on both words")
    return source, array("H", values).tobytes()


def _native_tables(table, substitutions, hierarchy_table):
    """Every table the Rust decoder needs, in the order Config::parse reads them."""
    out = bytearray(b"SZRC01") + bytes(table)
    out += b"\x01" + bytes(hierarchy_table) if hierarchy_table is not None else b"\x00"
    for opcode in range(256):
        instruction = INSTRUCTIONS.get(opcode)
        out += bytes((1, *instruction)) if instruction else bytes(3)
    for mapping in (BRANCHES, SWITCHES):
        for opcode in range(256):
            out += bytes((1, mapping[opcode])) if opcode in mapping else bytes(2)
    out += bytes(opcode in WIDE_OPCODES for opcode in range(256))
    out += bytes(REF_TAGS.get(opcode, 0) for opcode in range(256))
    out += bytes(opcode in TERMINAL_OPCODES for opcode in range(256))
    # Transforms, translated for every selector exactly as translate_code does.
    transform_opcodes = [0x7D, 0x4F, *LONG_TRANSFORMS]
    out.append(len(transform_opcodes))
    for opcode in transform_opcodes:
        out.append(opcode)
        for selector in range(256):
            result = bytearray()
            if opcode == 0x7D:
                translate_integer_transform(selector, result)
                standard, extra = 0x00, 2 if selector in INTEGER_TRANSFORMS else 0
            elif opcode == 0x4F:
                translate_integer_transform(selector, result, SHORT_TRANSFORMS)
                result.append(0x93)
                standard, extra = 0x93, 2 if selector in SHORT_TRANSFORMS else 0
            else:
                operations = LONG_TRANSFORMS[opcode].get(selector)
                if operations is None:
                    result.append(0x00)
                else:
                    translate_long_transform(operations, result)
                standard, extra = 0x00, 0 if operations is None else 4
            out += bytes((standard, extra)) + pack("<H", len(result)) + result
    out += pack("<H", len(POOL_XORS))
    for (tag, variant), (offset, mask) in POOL_XORS.items():
        out += pack("<HHB", tag << 8 | variant, offset, len(mask)) + mask
    out += pack("<H", len(POOL_SWAPS))
    for (tag, variant), (left, right, width) in POOL_SWAPS.items():
        out += pack("<HHHB", tag << 8 | variant, left, right, width)
    out += pack("<H", len(substitutions))
    for (tag, variant), (offset, width, translation) in substitutions.items():
        out += pack("<HHB", tag << 8 | variant, offset, width) + bytes(translation)
    for operands in (CLASS_OPERANDS, STRING_OPERANDS):
        out.append(len(operands))
        for variant, function in operands.items():
            out.append(variant)
            out += _word_table(function)
    out.append(len(FLOAT_BITS))
    out += bytes(FLOAT_BITS)
    out += pack("<H", len(PAIR_OPERANDS))
    for (tag, variant), function in PAIR_OPERANDS.items():
        out += pack("<HB", tag << 8 | variant, PAIR_TAGS[tag])
        for component in (0, 1):
            source, values = _pair_component(function, component)
            out.append(source)
            out += values
    out += pack("<I", 0x5A5A5A5A)
    return bytes(out)

def restore_class_python(record, table, key, entry_name, substitutions=None, hierarchy_table=None):
    stream = ScalarStream(record.stream, table, 8)
    try:
        pool, encoded_pool = constant_pool(stream, record.constant_pool_count, substitutions or {})
        validate_pool(pool)
        version = record.scalar_bytes[:6]
        major, minor = class_version(version)
        name, hierarchy, fields = _class_layout(stream, pool, key, entry_name, hierarchy_table)
        methods = method_table(stream, pool)
        attributes = class_attributes(stream, pool)
        tail = stream.take(len(stream.raw) - 2 - stream.cursor)
        if len(tail) > 16 or any(tail):
            raise UnsupportedClass("class_tail", "unexpected bytes after class attributes")
        header = pack(">I2H", 0xcafebabe, minor, major)
        return name, header + encoded_pool + hierarchy + fields + methods + attributes
    except UnicodeError as error:
        raise UnsupportedClass("class_name_encoding", str(error)) from error
    except StructError as error:
        raise UnsupportedClass("truncated_structure", str(error)) from error
