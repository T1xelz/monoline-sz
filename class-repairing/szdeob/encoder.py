"""Encode a supported subset of standard class files as STALZONE records."""
from functools import lru_cache
from struct import pack

from .decoder.class_archive import ClassArchiveDecoder
from .decoder.restore_class import (
    CLASS_OPERANDS,
    FLOAT_BITS,
    PAIR_OPERANDS,
    PAIR_TAGS,
    POOL_SWAPS,
    POOL_XORS,
    BRANCHES,
    SWITCHES,
    WIDE_OPCODES,
    STRING_OPERANDS,
    INSTRUCTIONS,
    JVM_STANDARD_ATTRIBUTES,
    translate_code,
)


class _Reader:
    def __init__(self, data):
        self.data = memoryview(data)
        self.offset = 0

    def take(self, size):
        end = self.offset + size
        if end > len(self.data):
            raise ValueError("truncated class file")
        value = self.data[self.offset:end]
        self.offset = end
        return value

    def u1(self):
        return self.take(1)[0]

    def u2(self):
        return int.from_bytes(self.take(2), "big")

    def u4(self):
        return int.from_bytes(self.take(4), "big")


def _parse_class(data, bytecode_patches=None):
    reader = _Reader(data)
    if reader.u4() != 0xCAFEBABE:
        raise ValueError("input is not a Java class file")
    minor, major = reader.u2(), reader.u2()
    count = reader.u2()
    pool = [None] * count
    index = 1
    while index < count:
        tag = reader.u1()
        if tag == 1:
            pool[index] = (tag, bytes(reader.take(reader.u2())))
        elif tag in (3, 4):
            pool[index] = (tag, bytes(reader.take(4)))
        elif tag in (5, 6):
            pool[index] = (tag, bytes(reader.take(8)))
            index += 1
        elif tag == 7:
            pool[index] = (tag, reader.u2())
        elif tag == 8:
            pool[index] = (tag, reader.u2())
        elif tag in (9, 10, 11, 12, 17, 18):
            pool[index] = (tag, reader.u2(), reader.u2())
        elif tag == 15:
            pool[index] = (tag, reader.u1(), reader.u2())
        elif tag in (16, 19, 20):
            pool[index] = (tag, reader.u2())
        else:
            raise ValueError(f"unsupported constant-pool tag {tag}")
        index += 1

    def utf8(cp_index):
        if not 0 < cp_index < count or pool[cp_index] is None or pool[cp_index][0] != 1:
            raise ValueError(f"constant-pool entry {cp_index} is not Utf8")
        return pool[cp_index][1]

    def class_name(cp_index):
        if not 0 < cp_index < count or pool[cp_index] is None or pool[cp_index][0] != 7:
            raise ValueError(f"constant-pool entry {cp_index} is not Class")
        return utf8(pool[cp_index][1]).decode("utf-8")

    access = reader.u2()
    this_class, super_class = reader.u2(), reader.u2()
    name = class_name(this_class)
    super_name = class_name(super_class) if super_class else None
    interface_count = reader.u2()
    interfaces = [class_name(reader.u2()) for _ in range(interface_count)]
    fields = []
    for _ in range(reader.u2()):
        flags, name_index, descriptor_index = reader.u2(), reader.u2(), reader.u2()
        attributes = []
        for _ in range(reader.u2()):
            attribute_index = reader.u2()
            attribute_name = utf8(attribute_index)
            length = reader.u4()
            attributes.append((attribute_index, attribute_name, bytes(reader.take(length))))
        fields.append((flags, name_index, descriptor_index, utf8(name_index),
                       utf8(descriptor_index), attributes))

    patches = {}
    for key, patch in (bytecode_patches or {}).items():
        method_name, descriptor = key
        if isinstance(method_name, str):
            method_name = method_name.encode("utf-8")
        if isinstance(descriptor, str):
            descriptor = descriptor.encode("ascii")
        offset, replacement = patch
        patches[(bytes(method_name), bytes(descriptor))] = (int(offset), bytes(replacement))
    applied_patches = set()
    methods = []
    for _ in range(reader.u2()):
        flags, name_index, descriptor_index = reader.u2(), reader.u2(), reader.u2()
        method_name, descriptor = utf8(name_index), utf8(descriptor_index)
        attributes = []
        for _ in range(reader.u2()):
            attribute_index = reader.u2()
            attribute_name = utf8(attribute_index)
            length = reader.u4()
            payload = bytes(reader.take(length))
            edit_key = (method_name, descriptor)
            if attribute_name == b"Code" and edit_key in patches:
                code_reader = _Reader(payload)
                code_reader.take(4)
                code_length = code_reader.u4()
                original_code = bytes(code_reader.take(code_length))
                offset, replacement = patches[edit_key]
                if offset < 0 or offset + len(replacement) > len(original_code):
                    raise ValueError(f"bytecode patch for {method_name!r}{descriptor!r} is out of bounds")
                edited_code = bytearray(original_code)
                edited_code[offset:offset + len(replacement)] = replacement
                payload = payload[:8] + edited_code + payload[8 + code_length:]
                applied_patches.add(edit_key)
            attributes.append((attribute_index, attribute_name, payload))
        methods.append((flags, name_index, descriptor_index, method_name, descriptor, attributes))
    missing_patches = set(patches) - applied_patches
    if missing_patches:
        raise ValueError(f"bytecode patch target not found: {sorted(missing_patches)!r}")

    class_attributes = []
    for _ in range(reader.u2()):
        attribute_index = reader.u2()
        attribute_name = utf8(attribute_index)
        length = reader.u4()
        class_attributes.append((attribute_index, attribute_name, bytes(reader.take(length))))
    if reader.offset != len(reader.data):
        raise ValueError("trailing bytes after class file")
    if not 45 <= major <= 53 or (major >= 50 and minor):
        raise ValueError(f"unsupported STALZONE class version {major}.{minor}")
    parsed_methods = []
    for flags, name_index, descriptor_index, method_name, descriptor, attributes in methods:
        code_entry = next((attribute for attribute in attributes if attribute[1] == b"Code"), None)
        code = code_entry[2] if code_entry else None
        if code is None:
            if flags & (0x0100 | 0x0400):
                method_attributes = [attribute for attribute in attributes if attribute[1] != b"Code"]
                parsed_methods.append((method_name, descriptor, flags, 0, 0, "no_code", None,
                                       [], [], method_attributes))
                continue
            raise ValueError(f"concrete method {method_name!r} has no Code attribute")
        code_reader = _Reader(code)
        max_stack, max_locals, code_length = code_reader.u2(), code_reader.u2(), code_reader.u4()
        bytecode = bytes(code_reader.take(code_length))
        exception_count = code_reader.u2()
        exceptions = []
        for _ in range(exception_count):
            exceptions.append(tuple(code_reader.u2() for _ in range(4)))
        nested_count = code_reader.u2()
        nested_attributes = []
        for _ in range(nested_count):
            nested_index = code_reader.u2()
            nested_name = utf8(nested_index)
            nested_length = code_reader.u4()
            nested_attributes.append((nested_index, nested_name,
                                      bytes(code_reader.take(nested_length))))
        if code_reader.offset != len(code_reader.data):
            raise ValueError(f"trailing bytes in {method_name!r} Code attribute")
        method_attributes = [attribute for attribute in attributes if attribute[1] != b"Code"]
        parsed_methods.append((method_name, descriptor, flags, max_stack, max_locals,
                               "source_bytecode", bytecode, exceptions,
                               nested_attributes, method_attributes))
    return (name, super_name, interfaces, major, minor, access, fields, parsed_methods,
            pool, this_class, super_class, class_attributes)


def _apply_source_bytecode_patches(data, bytecode_patches):
    """Apply length-preserving edits at source-class BCI before ASM lowering."""
    if not bytecode_patches:
        return data

    patched = bytearray(data)
    reader = _Reader(data)
    if reader.u4() != 0xCAFEBABE:
        raise ValueError("input is not a Java class file")
    reader.take(4)
    pool_count = reader.u2()
    utf8_entries = [None] * pool_count
    index = 1
    while index < pool_count:
        tag = reader.u1()
        if tag == 1:
            utf8_entries[index] = bytes(reader.take(reader.u2()))
        elif tag in (3, 4):
            reader.take(4)
        elif tag in (5, 6):
            reader.take(8)
            index += 1
        elif tag in (7, 8, 16, 19, 20):
            reader.take(2)
        elif tag in (9, 10, 11, 12, 17, 18):
            reader.take(4)
        elif tag == 15:
            reader.take(3)
        else:
            raise ValueError(f"unsupported constant-pool tag {tag}")
        index += 1

    normalized = {}
    for (method_name, descriptor), (offset, replacement) in bytecode_patches.items():
        if isinstance(method_name, str):
            method_name = method_name.encode("utf-8")
        if isinstance(descriptor, str):
            descriptor = descriptor.encode("ascii")
        normalized[(bytes(method_name), bytes(descriptor))] = (int(offset), bytes(replacement))

    reader.take(6)
    reader.take(reader.u2() * 2)

    def skip_members(count):
        for _ in range(count):
            reader.take(6)
            for _ in range(reader.u2()):
                reader.take(2)
                reader.take(reader.u4())

    skip_members(reader.u2())
    applied = set()
    for _ in range(reader.u2()):
        reader.take(2)
        name_index, descriptor_index = reader.u2(), reader.u2()
        method_key = (utf8_entries[name_index], utf8_entries[descriptor_index])
        for _ in range(reader.u2()):
            attribute_index = reader.u2()
            length = reader.u4()
            payload_start = reader.offset
            payload = reader.take(length)
            if utf8_entries[attribute_index] != b"Code" or method_key not in normalized:
                continue
            code_length = int.from_bytes(payload[4:8], "big")
            code_start = payload_start + 8
            offset, replacement = normalized[method_key]
            if offset < 0 or offset + len(replacement) > code_length:
                raise ValueError(f"bytecode patch for {method_key!r} is out of bounds")
            patched[code_start + offset:code_start + offset + len(replacement)] = replacement
            applied.add(method_key)

    missing = set(normalized) - applied
    if missing:
        raise ValueError(f"bytecode patch target not found: {sorted(missing)!r}")
    return bytes(patched)


@lru_cache(maxsize=None)
def _utf8_length_word(length):
    for word in range(0x10000):
        value = (((((word << 1) | (word >> 15)) & 0xFFFF) - 0xAF) & 0xFFFF) ^ 0x116
        if not value & 0x200:
            value = (value - 0x400) & 0xFFFF
        value ^= (value & 0x4000) << 1
        if value == length:
            return word
    raise ValueError(f"cannot encode Utf8 length {length}")


@lru_cache(maxsize=16)
def _class_operand_tables():
    result = {}
    for variant, transform in CLASS_OPERANDS.items():
        table = {}
        for word in range(0x10000):
            table.setdefault(transform(word) & 0xFFFF, word)
        result[variant] = table
    return result


def _class_operand_word(index):
    for variant, table in _class_operand_tables().items():
        if index in table:
            return variant, table[index]
    raise ValueError(f"cannot encode Class constant #{index}")


def _rotate(value, amount):
    return ((value << amount) | (value >> (16 - amount))) & 0xFFFF


def _rotate32(value, amount):
    return ((value << amount) | (value >> (32 - amount))) & 0xFFFFFFFF


def _string_operand_word(index):
    transforms = {
        0x00: lambda word: (word - 0x34D) & 0xFFFF,
        0x10: lambda word: _rotate((_rotate(word, 5) + 0x2FA7) & 0xFFFF, 1),
        0x20: lambda word: _rotate(word, 4) ^ 0x1EC2,
        0x30: lambda word: (word - 0x3998) & 0xFFFF,
        0x40: lambda word: ((word ^ 0xA8B6) - 0x2FED) & 0xFFFF,
    }
    for variant in STRING_OPERANDS:
        for word in range(0x10000):
            if transforms[variant](word) & 0xFFFF == index:
                return variant, word
    raise ValueError(f"cannot encode String constant #{index}")


def _float_operand_word(bits):
    inverses = {
        0x00: lambda value: ((value + 0x092E6734) & 0xFFFFFFFF) ^ 0xD22CAF37,
        0xE7: lambda value: _rotate32(value, 6),
        0xEF: lambda value: (value + 0xBD8BCD8C) & 0xFFFFFFFF,
        0xF7: lambda value: (value + 0x48AF6A12) & 0xFFFFFFFF,
        0xFF: lambda value: ((value ^ 0x634BFAE5) - 0x2ECC911A) & 0xFFFFFFFF,
    }
    for variant in FLOAT_BITS:
        word = inverses[variant](bits)
        if FLOAT_BITS[variant](word) & 0xFFFFFFFF == bits:
            return variant, word
    raise ValueError(f"cannot encode Float constant {bits:#010x}")


def _field_access_word(flags):
    for word in range(0x10000):
        decoded = (((word ^ 0x3E98) - 0x2B4C) & 0x50DF)
        if decoded == flags:
            return word
    raise ValueError(f"cannot encode field flags {flags:#06x}")


def _pair_operand_words(tag, first, second):
    custom_tag = next((custom for custom, standard in PAIR_TAGS.items() if standard == tag), None)
    if custom_tag is None:
        raise ValueError(f"no protected constant-pool encoding for tag {tag}")
    for (candidate_tag, variant), transform in PAIR_OPERANDS.items():
        if candidate_tag != custom_tag:
            continue
        # The fitted pair transforms used here are separable. Build inverse
        # maps for their outputs, then verify the reconstructed operands.
        left_values = {}
        right_values = {}
        for word in range(0x10000):
            out = transform(word, 0)
            left_values.setdefault(out[0] & 0xFFFF, word)
            out = transform(0, word)
            right_values.setdefault(out[1] & 0xFFFF, word)
        if first in left_values and second in right_values:
            left, right = left_values[first], right_values[second]
            if tuple(value & 0xFFFF for value in transform(left, right)) == (first, second):
                return variant, left, right
    raise ValueError(f"cannot encode constant-pool pair {tag:#x} ({first}, {second})")


def _wide_constant_variant(tag, substitutions):
    variants = {variant for candidate_tag, variant in POOL_XORS if candidate_tag == tag}
    variants.update(variant for candidate_tag, variant in POOL_SWAPS if candidate_tag == tag)
    variants.update(variant for candidate_tag, variant in substitutions if candidate_tag == tag)
    preference = {0x85: (0x03, 0xFB, 0x07, 0xFF), 0x71: (0x8B, 0x76)}
    for variant in preference.get(tag, ()):
        if variant in variants:
            return variant
    raise ValueError(f"no protected wide-constant variant for tag {tag:#04x}")


def _xor_at(data, offset, mask):
    if offset + len(mask) <= len(data):
        for index, value in enumerate(mask, offset):
            data[index] ^= value


def _translate_at(data, offset, table):
    if offset + 7 <= len(data):
        for index in range(offset, offset + 7):
            data[index] = table[data[index]]


def _remap_annotation_payload(name, payload, remap_index):
    if name not in (
            b"RuntimeVisibleAnnotations", b"RuntimeInvisibleAnnotations",
            b"RuntimeVisibleParameterAnnotations", b"RuntimeInvisibleParameterAnnotations",
            b"AnnotationDefault", b"RuntimeVisibleTypeAnnotations",
            b"RuntimeInvisibleTypeAnnotations"):
        return None
    data = bytearray(payload)
    cursor = 0

    def u1():
        nonlocal cursor
        value = data[cursor]
        cursor += 1
        return value

    def u2(remap=False):
        nonlocal cursor
        value = int.from_bytes(data[cursor:cursor + 2], "big")
        if remap:
            data[cursor:cursor + 2] = pack(">H", remap_index(value))
        cursor += 2
        return value

    def annotation(depth=0):
        if depth > 64:
            raise ValueError("annotation nesting exceeds 64 levels")
        u2(True)
        for _ in range(u2()):
            u2(True)
            element_value(depth + 1)

    def element_value(depth):
        if depth > 64:
            raise ValueError("annotation nesting exceeds 64 levels")
        tag = u1()
        if tag in b"BCISZFDsc":
            u2(True)
        elif tag == ord("e"):
            u2(True)
            u2(True)
        elif tag == ord("@"):
            annotation(depth + 1)
        elif tag == ord("["):
            for _ in range(u2()):
                element_value(depth + 1)
        else:
            raise ValueError(f"invalid annotation element tag {tag:#x}")

    def type_annotation_target():
        target = u1()
        if target in (0x00, 0x01, 0x16):
            u1()
        elif target in (0x10, 0x11, 0x12, 0x17, 0x42, 0x43, 0x44, 0x45, 0x46):
            u2()
        elif target in (0x13, 0x14, 0x15):
            pass
        elif target in (0x40, 0x41):
            for _ in range(u2()):
                u2()
                u2()
                u2()
        elif 0x47 <= target <= 0x4b:
            u2()
            u1()
        else:
            raise ValueError(f"invalid type annotation target {target:#x}")
        for _ in range(u1()):
            u1()
            u1()

    if name == b"AnnotationDefault":
        element_value(0)
    elif name in (b"RuntimeVisibleTypeAnnotations", b"RuntimeInvisibleTypeAnnotations"):
        for _ in range(u2()):
            type_annotation_target()
            annotation()
    else:
        groups = u1() if b"ParameterAnnotations" in name else 1
        for _ in range(groups):
            for _ in range(u2()):
                annotation()
    if cursor != len(data):
        raise ValueError(f"trailing bytes in {name!r} attribute")
    return bytes(data)


def _remap_stack_map_payload(payload, remap_index):
    data = bytearray(payload)
    cursor = 0

    def u1():
        nonlocal cursor
        if cursor >= len(data):
            raise ValueError("truncated StackMapTable attribute")
        value = data[cursor]
        cursor += 1
        return value

    def u2(remap=False):
        nonlocal cursor
        if cursor + 2 > len(data):
            raise ValueError("truncated StackMapTable attribute")
        value = int.from_bytes(data[cursor:cursor + 2], "big")
        if remap:
            data[cursor:cursor + 2] = pack(">H", remap_index(value))
        cursor += 2
        return value

    def verification_types(count):
        for _ in range(count):
            tag = u1()
            if tag == 7:
                u2(True)
            elif tag == 8:
                u2()
            elif tag > 8:
                raise ValueError(f"invalid StackMapTable verification tag {tag}")

    for _ in range(u2()):
        frame_type = u1()
        if frame_type < 64:
            continue
        if frame_type < 128:
            verification_types(1)
        elif frame_type == 247:
            u2()
            verification_types(1)
        elif 248 <= frame_type <= 251:
            u2()
        elif 252 <= frame_type <= 254:
            u2()
            verification_types(frame_type - 251)
        elif frame_type == 255:
            u2()
            verification_types(u2())
            verification_types(u2())
        else:
            raise ValueError(f"invalid StackMapTable frame type {frame_type}")
    if cursor != len(data):
        raise ValueError("trailing bytes in StackMapTable")
    return bytes(data)


_NO_OPERAND_OPCODES = (
    set(range(0x00, 0x10)) | set(range(0x1A, 0x36)) | set(range(0x3B, 0x84))
    | set(range(0x85, 0x99)) | set(range(0xAC, 0xB2)) | {0xBE, 0xBF, 0xC2, 0xC3}
)


def _bytecode_cp_references(bytecode, legacy_subroutines=None):
    references = []
    cursor = 0
    branch_opcodes = set(BRANCHES.values())
    switch_opcodes = set(SWITCHES.values())
    cp_widths = {0x12: 1, 0x13: 2, 0x14: 2,
                 **{opcode: 2 for opcode in range(0xB2, 0xBA)}, 0xB9: 4,
                 0xBA: 4, 0xBB: 2, 0xBD: 2, 0xC0: 2, 0xC1: 2, 0xC5: 3}
    while cursor < len(bytecode):
        opcode = bytecode[cursor]
        if opcode in cp_widths:
            width = cp_widths[opcode]
            end = cursor + 1 + width
            if end > len(bytecode):
                raise ValueError(f"truncated constant-pool instruction at bytecode offset {cursor}")
            index_width = 1 if opcode == 0x12 else 2
            references.append(int.from_bytes(bytecode[cursor + 1:cursor + 1 + index_width], "big"))
            cursor = end
        elif opcode in _NO_OPERAND_OPCODES:
            cursor += 1
        elif opcode in (0x10, 0x15, 0x16, 0x17, 0x18, 0x19,
                        0x36, 0x37, 0x38, 0x39, 0x3A, 0xA9, 0xBC):
            if opcode == 0xA9 and legacy_subroutines is not None:
                legacy_subroutines[0] = True
            cursor += 2
        elif opcode == 0x11:
            cursor += 3
        elif opcode == 0x84:
            cursor += 3
        elif opcode == 0xC4:
            if cursor + 2 > len(bytecode):
                raise ValueError(f"truncated wide instruction at bytecode offset {cursor}")
            nested = bytecode[cursor + 1]
            if nested not in (*range(0x15, 0x1A), *range(0x36, 0x3B), 0x84, 0xA9):
                raise ValueError(f"invalid wide opcode {nested:#04x} at bytecode offset {cursor}")
            if nested == 0xA9 and legacy_subroutines is not None:
                legacy_subroutines[0] = True
            cursor += 6 if nested == 0x84 else 4
        elif opcode in branch_opcodes or opcode in (0xA8, 0xC9):
            if opcode in (0xA8, 0xC9) and legacy_subroutines is not None:
                legacy_subroutines[0] = True
            cursor += 5 if opcode in (0xC8, 0xC9) else 3
        elif opcode in switch_opcodes:
            start = (cursor + 4) & ~3
            if opcode == 0xAA:
                if start + 12 > len(bytecode):
                    raise ValueError(f"truncated tableswitch at bytecode offset {cursor}")
                low = int.from_bytes(bytecode[start + 4:start + 8], "big", signed=True)
                high = int.from_bytes(bytecode[start + 8:start + 12], "big", signed=True)
                count = high - low + 1
                if count <= 0:
                    raise ValueError(f"invalid tableswitch range {low}:{high} at {cursor}")
                cursor = start + 12 + count * 4
            else:
                if start + 8 > len(bytecode):
                    raise ValueError(f"truncated lookupswitch at bytecode offset {cursor}")
                count = int.from_bytes(bytecode[start + 4:start + 8], "big", signed=True)
                if count < 0:
                    raise ValueError(f"invalid lookupswitch count {count} at {cursor}")
                cursor = start + 8 + count * 8
        else:
            raise ValueError(f"unsupported JVM opcode {opcode:#04x} at bytecode offset {cursor}")
        if cursor > len(bytecode):
            raise ValueError(f"truncated JVM instruction at bytecode offset {cursor}")
    return references


def _encode_simple_bytecode(bytecode, pool=None, cp_index_map=None):
    candidates = {}
    for protected_opcode, (width, standard_opcode) in INSTRUCTIONS.items():
        if protected_opcode in (0x7D, 0x4F, 0x23) or width < 1:
            continue
        candidates.setdefault(standard_opcode, []).append((protected_opcode, width))
    wide_candidates = {}
    for protected_opcode in WIDE_OPCODES:
        if protected_opcode in INSTRUCTIONS:
            _, standard_opcode = INSTRUCTIONS[protected_opcode]
            wide_candidates.setdefault(standard_opcode, []).append(protected_opcode)

    encoded = bytearray()
    cursor = 0
    terminal = {0xAC, 0xAD, 0xAE, 0xAF, 0xB0, 0xB1, 0xBF}
    pool = [(0, None)] if pool is None else pool
    cp_index_map = {} if cp_index_map is None else cp_index_map
    branch_candidates = {}
    for protected_opcode, standard_opcode in BRANCHES.items():
        branch_candidates.setdefault(standard_opcode, []).append(protected_opcode)
    switch_candidates = {}
    for protected_opcode, standard_opcode in SWITCHES.items():
        switch_candidates.setdefault(standard_opcode, []).append(protected_opcode)
    branches = []
    source_positions = {}
    normalized_code = bytearray()
    while cursor < len(bytecode):
        source_positions[cursor] = len(encoded)
        standard_opcode = bytecode[cursor]
        cp_instruction = standard_opcode in (
            0x12, 0x13, 0x14, *range(0xB2, 0xBA), 0xBB, 0xBD, 0xC0, 0xC1, 0xC5
        )
        if cp_instruction:
            operand_width = {0x12: 1, 0xC5: 3}.get(standard_opcode, 2)
            instruction_width = 5 if standard_opcode == 0xB9 else 1 + operand_width
            next_cursor = cursor + instruction_width
            if next_cursor > len(bytecode):
                raise ValueError(f"truncated constant-pool instruction at bytecode offset {cursor}")
            source_index_width = 1 if standard_opcode == 0x12 else 2
            source_index = int.from_bytes(
                bytecode[cursor + 1:cursor + 1 + source_index_width], "big"
            )
            if source_index not in cp_index_map:
                raise ValueError(f"unmapped constant-pool entry #{source_index} at bytecode offset {cursor}")
            mapped_index = cp_index_map[source_index]
            if standard_opcode == 0x12:
                if mapped_index > 0xFF:
                    # Widen ldc -> ldc_w: the remapped constant no longer fits a one-byte index.
                    standard_opcode = 0x13
                    operands = pack(">H", mapped_index)
                    normalized_instruction = bytes((standard_opcode,)) + operands
                else:
                    operands = bytes((mapped_index,))
                    normalized_instruction = bytes((standard_opcode, mapped_index))
            else:
                operands = pack(">H", mapped_index)
                normalized_instruction = (bytes((standard_opcode,)) + operands
                                          + bytecode[cursor + 3:next_cursor])
                if standard_opcode == 0xC5:
                    operands += bytecode[cursor + 3:next_cursor]
            if standard_opcode == 0xB9:
                operands += bytecode[cursor + 3:next_cursor]
                normalized_instruction = bytes((standard_opcode,)) + operands
        elif standard_opcode in _NO_OPERAND_OPCODES:
            normalized_instruction = bytecode[cursor:cursor + 1]
            operands = b""
            next_cursor = cursor + 1
        elif standard_opcode in branch_candidates:
            width = 4 if standard_opcode == 0xC8 else 2
            next_cursor = cursor + 1 + width
            if next_cursor > len(bytecode):
                raise ValueError(f"truncated branch at bytecode offset {cursor}")
            operands = bytecode[cursor + 1:next_cursor]
            normalized_instruction = bytecode[cursor:next_cursor]
        elif standard_opcode in switch_candidates:
            standard_start = (cursor + 4) & ~3
            if standard_start + 8 > len(bytecode):
                raise ValueError(f"truncated switch at bytecode offset {cursor}")
            default = int.from_bytes(bytecode[standard_start:standard_start + 4], "big", signed=True)
            first = int.from_bytes(bytecode[standard_start + 4:standard_start + 8], "big", signed=True)
            protected_start = len(encoded)
            protected_opcode = switch_candidates[standard_opcode][0]
            encoded.append(protected_opcode)
            encoded.extend(bytes(((protected_start + 4) & ~3) - len(encoded)))
            default_patch = len(encoded)
            encoded.extend(bytes(4))
            branches.append((cursor, default, protected_start, default_patch, 4))
            if standard_opcode == 0xAA:
                if standard_start + 12 > len(bytecode):
                    raise ValueError(f"truncated tableswitch at bytecode offset {cursor}")
                last = int.from_bytes(bytecode[standard_start + 8:standard_start + 12], "big", signed=True)
                count = last - first + 1
                if count <= 0 or count > (len(bytecode) - (standard_start + 12)) // 4:
                    raise ValueError(f"invalid tableswitch range {first}:{last} at {cursor}")
                encoded.extend(pack(">2i", first, last))
                branch_cursor = standard_start + 12
                for _ in range(count):
                    displacement = int.from_bytes(bytecode[branch_cursor:branch_cursor + 4],
                                                  "big", signed=True)
                    branches.append((cursor, displacement, protected_start, len(encoded), 4))
                    encoded.extend(bytes(4))
                    branch_cursor += 4
                next_cursor = branch_cursor
            else:
                count = first
                if count < 0 or count > (len(bytecode) - (standard_start + 8)) // 8:
                    raise ValueError(f"invalid lookupswitch pair count {count} at {cursor}")
                pairs_start = standard_start + 8
                pairs = []
                for index in range(count):
                    pair_offset = pairs_start + index * 8
                    key = int.from_bytes(bytecode[pair_offset:pair_offset + 4], "big", signed=True)
                    displacement = int.from_bytes(bytecode[pair_offset + 4:pair_offset + 8],
                                                  "big", signed=True)
                    pairs.append((key, displacement))
                if pairs != sorted(pairs) or len({key for key, _ in pairs}) != count:
                    raise ValueError(f"lookupswitch keys are not unique and sorted at {cursor}")
                encoded.extend(pack(">i", count))
                for key, displacement in pairs:
                    encoded.extend(pack(">i", key))
                    branches.append((cursor, displacement, protected_start, len(encoded), 4))
                    encoded.extend(bytes(4))
                next_cursor = pairs_start + count * 8
            operands = b""
        elif standard_opcode == 0x10:
            if cursor + 2 > len(bytecode):
                raise ValueError(f"truncated bipush at bytecode offset {cursor}")
            operands = bytecode[cursor + 1:cursor + 2]
            next_cursor = cursor + 2
            normalized_instruction = bytecode[cursor:next_cursor]
        elif standard_opcode == 0x11:
            if cursor + 3 > len(bytecode):
                raise ValueError(f"truncated sipush at bytecode offset {cursor}")
            operands = bytecode[cursor + 1:cursor + 3]
            next_cursor = cursor + 3
            normalized_instruction = bytecode[cursor:next_cursor]
        elif standard_opcode == 0x84:
            if cursor + 3 > len(bytecode):
                raise ValueError(f"truncated iinc at bytecode offset {cursor}")
            operands = bytecode[cursor + 1:cursor + 3]
            next_cursor = cursor + 3
            normalized_instruction = bytecode[cursor:next_cursor]
        elif standard_opcode in (*range(0x15, 0x1A), *range(0x36, 0x3B)):
            if cursor + 2 > len(bytecode):
                raise ValueError(f"truncated local-variable instruction at bytecode offset {cursor}")
            operands = bytecode[cursor + 1:cursor + 2]
            next_cursor = cursor + 2
            normalized_instruction = bytecode[cursor:next_cursor]
        elif standard_opcode == 0xBC:
            if cursor + 2 > len(bytecode) or not 4 <= bytecode[cursor + 1] <= 11:
                raise ValueError(f"invalid newarray at bytecode offset {cursor}")
            operands = bytecode[cursor + 1:cursor + 2]
            next_cursor = cursor + 2
            normalized_instruction = bytecode[cursor:next_cursor]
        elif standard_opcode == 0xC4:
            if cursor + 2 > len(bytecode):
                raise ValueError(f"truncated wide instruction at bytecode offset {cursor}")
            wide_opcode = bytecode[cursor + 1]
            protected_opcodes = wide_candidates.get(wide_opcode)
            operand_size = 5 if wide_opcode == 0x84 else 3
            next_cursor = cursor + 1 + operand_size
            if not protected_opcodes or next_cursor > len(bytecode):
                raise ValueError(f"unsupported wide opcode {wide_opcode:#04x} at bytecode offset {cursor}")
            protected_opcode = protected_opcodes[0]
            encoded.extend((0x23, protected_opcode))
            encoded.extend(bytecode[cursor + 2:next_cursor])
            normalized_instruction = bytecode[cursor:next_cursor]
            normalized_code.extend(normalized_instruction)
            cursor = next_cursor
            continue
        else:
            raise ValueError(f"minimal E629 bytecode encoder does not support opcode {standard_opcode:#04x}")

        if standard_opcode in switch_candidates:
            normalized_code.extend(bytecode[cursor:next_cursor])
            cursor = next_cursor
            continue

        if standard_opcode in branch_candidates:
            protected_opcode = branch_candidates[standard_opcode][0]
            encoded_offset = len(encoded)
            encoded.extend(bytes((protected_opcode,)) + bytes(len(operands)))
            branches.append((cursor, int.from_bytes(operands, "big", signed=True),
                             encoded_offset, encoded_offset + 1, len(operands)))
            normalized_code.extend(normalized_instruction)
            cursor = next_cursor
            continue

        selected = None
        for protected_opcode, width in candidates.get(standard_opcode, ()):
            if width < len(operands) + 1:
                continue
            padding = bytes(width - len(operands) - 1)
            candidate = bytes((protected_opcode,)) + operands + padding
            probe = candidate if standard_opcode in terminal else candidate + b"\x7c"
            try:
                translated, _, _ = translate_code(probe, pool)
            except (ValueError, IndexError):
                continue
            expected = normalized_instruction
            if standard_opcode not in terminal:
                expected += b"\xb1"
            if translated == expected:
                selected = candidate
                break
        if selected is None:
            raise ValueError(f"no protected opcode encoding for JVM opcode {standard_opcode:#04x}")
        encoded.extend(selected)
        normalized_code.extend(normalized_instruction)
        cursor = next_cursor
    source_positions[len(bytecode)] = len(encoded)
    for source_start, displacement, encoded_start, encoded_patch, width in branches:
        source_target = source_start + displacement
        if source_target not in source_positions:
            raise ValueError(f"branch at bytecode offset {source_start} targets a non-instruction boundary")
        protected_displacement = source_positions[source_target] - encoded_start
        limit = 1 << (width * 8 - 1)
        if not -limit <= protected_displacement < limit:
            raise ValueError(f"branch at bytecode offset {source_start} exceeds protected branch range")
        encoded[encoded_patch:encoded_patch + width] = protected_displacement.to_bytes(
            width, "big", signed=True
        )
    translated, positions, _ = translate_code(encoded, pool)
    if translated != normalized_code:
        raise ValueError("protected bytecode mapping did not preserve the input instructions")
    standard_to_protected = {standard: protected for protected, standard in positions.items()}
    if len(standard_to_protected) != len(positions):
        raise ValueError("protected bytecode mapping has duplicate instruction boundaries")
    return bytes(encoded), standard_to_protected


def _relocate_simple_code_metadata(exceptions, attributes, positions, code_length):
    def mapped(offset, *, allow_end=False):
        if offset == code_length and allow_end:
            return positions[offset]
        if offset not in positions:
            raise ValueError(f"code metadata offset {offset} is not an instruction boundary")
        return positions[offset]

    relocated_exceptions = []
    for start, end, handler, catch_type in exceptions:
        relocated_exceptions.append((mapped(start), mapped(end, allow_end=True),
                                     mapped(handler), catch_type))

    relocated_attributes = []
    for attribute_index, name, payload in attributes:
        data = bytearray(payload)
        if name == b"LineNumberTable":
            count = int.from_bytes(data[:2], "big")
            if len(data) != 2 + count * 4:
                raise ValueError("malformed LineNumberTable attribute")
            for offset in range(2, len(data), 4):
                old_pc = int.from_bytes(data[offset:offset + 2], "big")
                data[offset:offset + 2] = pack(">H", mapped(old_pc))
        elif name in (b"LocalVariableTable", b"LocalVariableTypeTable"):
            count = int.from_bytes(data[:2], "big")
            if len(data) != 2 + count * 10:
                raise ValueError(f"malformed {name!r} attribute")
            for offset in range(2, len(data), 10):
                start = int.from_bytes(data[offset:offset + 2], "big")
                length = int.from_bytes(data[offset + 2:offset + 4], "big")
                stop = mapped(start + length, allow_end=True)
                new_start = mapped(start)
                data[offset:offset + 2] = pack(">H", new_start)
                data[offset + 2:offset + 4] = pack(">H", stop - new_start)
        elif name in (b"RuntimeVisibleTypeAnnotations", b"RuntimeInvisibleTypeAnnotations"):
            cursor = 2

            def read_u1():
                nonlocal cursor
                if cursor >= len(data):
                    raise ValueError("truncated type annotation attribute")
                value = data[cursor]
                cursor += 1
                return value

            def read_u2():
                nonlocal cursor
                if cursor + 2 > len(data):
                    raise ValueError("truncated type annotation attribute")
                value = int.from_bytes(data[cursor:cursor + 2], "big")
                cursor += 2
                return value

            def write_u2(offset, value):
                data[offset:offset + 2] = pack(">H", value)

            def element_value(depth=0):
                if depth > 64:
                    raise ValueError("type annotation element nesting exceeds 64 levels")
                tag = read_u1()
                if tag in b"BCISZFDsc":
                    read_u2()
                elif tag == ord("e"):
                    read_u2()
                    read_u2()
                elif tag == ord("@"):
                    annotation(depth + 1)
                elif tag == ord("["):
                    for _ in range(read_u2()):
                        element_value(depth + 1)
                else:
                    raise ValueError(f"invalid annotation element tag {tag:#x}")

            def annotation(depth=0):
                if depth > 64:
                    raise ValueError("type annotation nesting exceeds 64 levels")
                read_u2()
                for _ in range(read_u2()):
                    read_u2()
                    element_value(depth + 1)

            for _ in range(int.from_bytes(data[:2], "big")):
                target_type = read_u1()
                if target_type in (0x00, 0x01, 0x16):
                    read_u1()
                elif target_type in (0x10, 0x11, 0x12, 0x17, 0x42):
                    read_u2()
                elif target_type in (0x13, 0x14, 0x15):
                    pass
                elif target_type in (0x40, 0x41):
                    for _ in range(read_u2()):
                        start_offset = cursor
                        start = read_u2()
                        length_offset = cursor
                        length = read_u2()
                        read_u2()
                        new_start = mapped(start)
                        new_end = mapped(start + length, allow_end=True)
                        write_u2(start_offset, new_start)
                        write_u2(length_offset, new_end - new_start)
                elif 0x43 <= target_type <= 0x46:
                    bci_offset = cursor
                    write_u2(bci_offset, mapped(read_u2()))
                elif 0x47 <= target_type <= 0x4B:
                    bci_offset = cursor
                    write_u2(bci_offset, mapped(read_u2()))
                    read_u1()
                else:
                    raise ValueError(f"invalid type annotation target {target_type:#x}")
                for _ in range(read_u1()):
                    read_u1()
                    read_u1()
                annotation()
            if cursor != len(data):
                raise ValueError("trailing bytes in type annotation attribute")
        elif name == b"StackMapTable":
            count = int.from_bytes(data[:2], "big")
            cursor = 2
            frames = []
            previous_offset = -1

            def read_u2():
                nonlocal cursor
                if cursor + 2 > len(data):
                    raise ValueError("truncated StackMapTable")
                value = int.from_bytes(data[cursor:cursor + 2], "big")
                cursor += 2
                return value

            def read_verification_types(count):
                nonlocal cursor
                values = []
                for _ in range(count):
                    if cursor >= len(data):
                        raise ValueError("truncated StackMapTable verification type")
                    tag = data[cursor]
                    cursor += 1
                    if tag == 7:
                        values.append(bytes((tag,)) + pack(">H", read_u2()))
                    elif tag == 8:
                        old_pc = read_u2()
                        values.append(bytes((tag,)) + pack(">H", mapped(old_pc)))
                    elif tag <= 6:
                        values.append(bytes((tag,)))
                    else:
                        raise ValueError(f"invalid StackMapTable verification tag {tag}")
                return values

            for _ in range(count):
                if cursor >= len(data):
                    raise ValueError("truncated StackMapTable frame")
                frame_type = data[cursor]
                cursor += 1
                if frame_type < 64:
                    kind, delta = "same", frame_type
                    locals_values, stack_values = [], []
                elif frame_type < 128:
                    kind, delta = "same_locals", frame_type - 64
                    locals_values, stack_values = [], read_verification_types(1)
                elif frame_type == 247:
                    kind, delta = "same_locals", read_u2()
                    locals_values, stack_values = [], read_verification_types(1)
                elif 248 <= frame_type <= 250:
                    kind, delta = "chop", read_u2()
                    locals_values, stack_values = [frame_type], []
                elif frame_type == 251:
                    kind, delta = "same_extended", read_u2()
                    locals_values, stack_values = [], []
                elif 252 <= frame_type <= 254:
                    kind, delta = "append", read_u2()
                    locals_values, stack_values = read_verification_types(frame_type - 251), []
                elif frame_type == 255:
                    kind, delta = "full", read_u2()
                    locals_values = read_verification_types(read_u2())
                    stack_values = read_verification_types(read_u2())
                else:
                    raise ValueError(f"invalid StackMapTable frame type {frame_type}")
                old_offset = previous_offset + delta + 1
                new_offset = mapped(old_offset)
                frames.append((kind, new_offset, locals_values, stack_values))
                previous_offset = old_offset
            if cursor != len(data):
                raise ValueError("trailing bytes in StackMapTable")

            rewritten = bytearray(pack(">H", count))
            previous_new_offset = -1
            for kind, new_offset, locals_values, stack_values in frames:
                delta = new_offset - previous_new_offset - 1
                if not 0 <= delta <= 0xFFFF:
                    raise ValueError("relocated StackMapTable offset is out of range")
                if kind == "same":
                    if delta <= 63:
                        rewritten.append(delta)
                    else:
                        rewritten.append(251)
                        rewritten.extend(pack(">H", delta))
                elif kind == "same_locals":
                    if delta <= 63:
                        rewritten.append(64 + delta)
                    else:
                        rewritten.append(247)
                        rewritten.extend(pack(">H", delta))
                    rewritten.extend(stack_values[0])
                elif kind == "same_extended":
                    rewritten.append(251)
                    rewritten.extend(pack(">H", delta))
                elif kind == "chop":
                    rewritten.append(locals_values[0])
                    rewritten.extend(pack(">H", delta))
                elif kind == "append":
                    rewritten.append(251 + len(locals_values))
                    rewritten.extend(pack(">H", delta))
                    for value in locals_values:
                        rewritten.extend(value)
                elif kind == "full":
                    rewritten.append(255)
                    rewritten.extend(pack(">H", delta))
                    rewritten.extend(pack(">H", len(locals_values)))
                    for value in locals_values:
                        rewritten.extend(value)
                    rewritten.extend(pack(">H", len(stack_values)))
                    for value in stack_values:
                        rewritten.extend(value)
                previous_new_offset = new_offset
            data = rewritten
        relocated_attributes.append((attribute_index, name, bytes(data)))
    return relocated_exceptions, relocated_attributes


def _lower_dynamic_call_sites(data, bytecode_edits=None):
    import tempfile
    from pathlib import Path

    from .java_tools import java

    with tempfile.TemporaryDirectory(prefix="szdeob-dynamic-call-sites-") as temporary:
        input_path = Path(temporary) / "input.class"
        output_directory = Path(temporary) / "classes"
        input_path.write_bytes(data)
        arguments = [input_path, output_directory]
        for edit in bytecode_edits or ():
            if isinstance(edit, dict):
                arguments.extend(("--edit-instruction", edit["method"], edit["descriptor"],
                                  str(edit["instruction_index"]), edit["operation"],
                                  edit["opcode"], *map(str, edit.get("operands", ()))))
                continue
            if len(edit) == 4:
                method_name, descriptor, instruction_index, value = edit
                kind = "int"
            elif len(edit) == 5:
                method_name, descriptor, instruction_index, kind, value = edit
            else:
                raise ValueError("bytecode edits need four or five fields")
            arguments.extend(("--set-constant", method_name, descriptor,
                              str(instruction_index), str(kind), str(value)))
        java("szdeob.DynamicCallSiteLowerer", *arguments, memory="2g")
        return [path.read_bytes() for path in sorted(output_directory.rglob("*.class"))]


def _encode_class_record(data, tables, *, bytecode_patches=None):
    """Encode one ordinary class-file as an encrypted E629 record."""

    (name, super_name, interfaces, major, minor, class_flags, fields, methods,
     source_pool, this_class, super_class, class_attributes) = _parse_class(data, bytecode_patches)
    if not name or (not super_name and name != "java/lang/Object") or any(
            not part for part in name.split("/")):
        raise ValueError("invalid class name or superclass")
    if any(max_stack > 0x3FF or max_locals > 0xFFFF
           for _, _, _, max_stack, max_locals, *_ in methods):
        raise ValueError("method limits are outside the E629 encoder range")

    decoder = tables.decoder() if hasattr(tables, "decoder") else ClassArchiveDecoder.from_tables(tables)
    substitutions = getattr(tables, "substitutions", {})
    pool_super_name = super_name or name
    cp_values = [("utf8", name.encode("utf-8")), ("class", 1),
                 ("utf8", pool_super_name.encode("utf-8")), ("class", 3)]
    cp_indexes = {}
    class_indexes = {name: 2, pool_super_name: 4}
    source_indexes = {}

    def intern_utf8(value):
        key = ("utf8", value)
        if key not in cp_indexes:
            cp_indexes[key] = len(cp_values) + 1
            cp_values.append(key)
        return cp_indexes[key]

    def intern_class(class_name):
        if class_name not in class_indexes:
            utf8_index = intern_utf8(class_name.encode("utf-8"))
            class_indexes[class_name] = len(cp_values) + 1
            cp_values.append(("class", utf8_index))
        return class_indexes[class_name]

    def intern_source_constant(source_index):
        if not source_index:
            raise ValueError("constant-pool index zero is invalid here")
        if source_index in source_indexes:
            return source_indexes[source_index]
        if source_index == this_class:
            source_indexes[source_index] = 2
            return 2
        if source_index == super_class and super_class:
            source_indexes[source_index] = 4
            return 4
        if not 0 < source_index < len(source_pool) or source_pool[source_index] is None:
            raise ValueError(f"invalid constant-pool index {source_index}")
        entry = source_pool[source_index]
        tag = entry[0]
        if tag == 1:
            result = intern_utf8(entry[1])
        elif tag == 3:
            result = len(cp_values) + 1
            cp_values.append(("integer", int.from_bytes(entry[1], "big")))
        elif tag == 4:
            result = len(cp_values) + 1
            cp_values.append(("float", int.from_bytes(entry[1], "big")))
        elif tag in (5, 6):
            result = len(cp_values) + 1
            cp_values.append(("long" if tag == 5 else "double", entry[1]))
            cp_values.append(None)
        elif tag == 7:
            result = intern_class(source_pool[entry[1]][1].decode("utf-8"))
        elif tag == 8:
            string_index = intern_source_constant(entry[1])
            result = len(cp_values) + 1
            cp_values.append(("string", string_index))
        elif tag in (9, 10, 11, 12):
            first = intern_source_constant(entry[1])
            second = intern_source_constant(entry[2])
            result = len(cp_values) + 1
            cp_values.append(("pair", tag, (first, second)))
        else:
            raise ValueError(f"minimal E629 encoder does not support constant-pool tag {tag}")
        source_indexes[source_index] = result
        return result

    interface_indexes = [intern_class(interface_name) for interface_name in interfaces]
    # Header word is 0xC350 + (count << 8); 60 is the last count that fits u16 (0xFF50),
    # the decoder's accepted range (restore_class: 0xc350 <= interface_word <= 0xff50).
    if len(interface_indexes) > 0x3C:
        raise ValueError("E629 class header encodes at most 60 interfaces")

    for method in methods:
        method_name, descriptor, _, _, _, method_kind, method_code, exceptions, nested, attributes = method
        intern_utf8(method_name)
        intern_utf8(descriptor)
        if method_kind == "source_bytecode":
            for source_index in _bytecode_cp_references(method_code):
                intern_source_constant(source_index)
        for nested_index, nested_name, payload in nested:
            intern_source_constant(nested_index)
            if nested_name in (b"LocalVariableTable", b"LocalVariableTypeTable"):
                count = int.from_bytes(payload[:2], "big")
                for offset in range(2, 2 + count * 10, 10):
                    intern_source_constant(int.from_bytes(payload[offset + 4:offset + 6], "big"))
                    intern_source_constant(int.from_bytes(payload[offset + 6:offset + 8], "big"))
            elif nested_name == b"StackMapTable":
                _remap_stack_map_payload(payload, intern_source_constant)
            _remap_annotation_payload(nested_name, payload, intern_source_constant)
        for attribute_index, attribute_name, payload in attributes:
            intern_source_constant(attribute_index)
            if attribute_name == b"Signature" and len(payload) == 2:
                intern_source_constant(int.from_bytes(payload, "big"))
            elif attribute_name == b"Exceptions" and len(payload) >= 2:
                count = int.from_bytes(payload[:2], "big")
                for offset in range(2, 2 + count * 2, 2):
                    intern_source_constant(int.from_bytes(payload[offset:offset + 2], "big"))
            elif attribute_name == b"MethodParameters" and payload:
                count = payload[0]
                if len(payload) != 1 + count * 4:
                    raise ValueError("malformed MethodParameters attribute")
                for offset in range(1, len(payload), 4):
                    name_index = int.from_bytes(payload[offset:offset + 2], "big")
                    if name_index:
                        intern_source_constant(name_index)
            _remap_annotation_payload(attribute_name, payload, intern_source_constant)
        for _, _, _, catch_type in exceptions:
            if catch_type:
                intern_source_constant(catch_type)
    for _, _, _, field_name, descriptor, _ in fields:
        intern_utf8(field_name)
        intern_utf8(descriptor)
    code_index = intern_utf8(b"Code")
    for _, _, _, _, _, attributes in fields:
        for attribute_index, attribute_name, payload in attributes:
            intern_source_constant(attribute_index)
            if len(payload) == 2:
                if attribute_name in (b"ConstantValue", b"Signature"):
                    intern_source_constant(int.from_bytes(payload, "big"))
            _remap_annotation_payload(attribute_name, payload, intern_source_constant)
    for attribute_index, attribute_name, payload in class_attributes:
        intern_source_constant(attribute_index)
        if attribute_name in (b"SourceFile", b"Signature") and len(payload) == 2:
            intern_source_constant(int.from_bytes(payload, "big"))
        elif attribute_name == b"InnerClasses" and len(payload) >= 2:
            for offset in range(2, len(payload), 8):
                for value in (int.from_bytes(payload[offset + j:offset + j + 2], "big")
                              for j in (0, 2, 4)):
                    if value:
                        intern_source_constant(value)
        elif attribute_name == b"EnclosingMethod" and len(payload) == 4:
            owner, method = (int.from_bytes(payload[:2], "big"),
                             int.from_bytes(payload[2:], "big"))
            intern_source_constant(owner)
            if method:
                intern_source_constant(method)
        _remap_annotation_payload(attribute_name, payload, intern_source_constant)

    protected_pool = [None]
    for entry in cp_values:
        if entry is None:
            protected_pool.append(None)
            continue
        kind = entry[0]
        if kind == "utf8":
            protected_pool.append((1, entry[1]))
        elif kind == "integer":
            protected_pool.append((3, entry[1]))
        elif kind == "float":
            protected_pool.append((4, entry[1]))
        elif kind == "long":
            protected_pool.append((5, None))
        elif kind == "double":
            protected_pool.append((6, None))
        elif kind == "class":
            protected_pool.append((7, entry[1]))
        elif kind == "string":
            protected_pool.append((8, entry[1]))
        elif kind == "pair":
            protected_pool.append((entry[1], entry[2]))
        else:
            raise ValueError(f"cannot construct bytecode constant pool entry {kind!r}")

    for method_index, method in enumerate(methods):
        if method[5] != "source_bytecode":
            continue
        method_name, descriptor, flags, max_stack, max_locals, _, bytecode, exceptions, nested, attributes = method
        protected_code, positions = _encode_simple_bytecode(
            bytecode, protected_pool, source_indexes
        )
        exceptions, nested = _relocate_simple_code_metadata(
            exceptions, nested, positions, len(bytecode)
        )
        methods[method_index] = (method_name, descriptor, flags, max_stack, max_locals,
                                 "bytecode", (protected_code, positions), exceptions,
                                 nested, attributes)

    cp_count = len(cp_values) + 1
    # The protected parser reads the class name from constant-pool #2.
    scalar = bytearray(b"\xe6\x29")
    scalar.extend(pack(">H", (((major ^ 0xA7) + 0x38ED) & 0xFFFF)))
    scalar.extend(pack(">H", minor ^ 0xA7))
    scalar.extend(pack(">H", cp_count + 0x4111))
    mutations = []
    cursor = 8

    for cp_index, cp_entry in enumerate(cp_values, 1):
        if cp_entry is None:
            continue
        kind = cp_entry[0]
        value = cp_entry[1] if kind != "pair" else cp_entry[1:]
        start = cursor
        mutations.append(("xor", start + 0x179, bytes.fromhex("38f67abf29209cfa21bbd3d4aef903")))
        if kind == "utf8":
            word = _utf8_length_word(len(value))
            scalar.extend((0x8D,))
            scalar.extend(pack("<H", word))
            scalar.extend(value)
            cursor += 3 + len(value)
        elif kind == "class":
            variant, word = _class_operand_word(value)
            scalar.extend((0x99, variant))
            scalar.extend(pack(">H", word))
            cursor += 4
        elif kind == "integer":
            scalar.extend((0x89,))
            scalar.extend(pack(">I", value ^ 0xC098BC84))
            cursor += 5
        elif kind == "float":
            variant, word = _float_operand_word(value & 0xFFFFFFFF)
            scalar.extend((0x81, variant))
            scalar.extend(pack(">I", word))
            cursor += 6
        elif kind in ("long", "double"):
            tag = 0x85 if kind == "long" else 0x71
            scalar.extend((tag, _wide_constant_variant(tag, substitutions)))
            scalar.extend(value)
            cursor += 10
        elif kind == "string":
            variant, word = _string_operand_word(value)
            scalar.extend((0xAD, variant))
            scalar.extend(pack(">H", word))
            cursor += 4
        else:
            pair_tag, operands = value
            variant, left, right = _pair_operand_words(pair_tag, *operands)
            custom_tag = next(custom for custom, standard in PAIR_TAGS.items() if standard == pair_tag)
            scalar.extend((custom_tag, variant))
            scalar.extend(pack(">2H", left, right))
            cursor += 6
        custom_key = (scalar[start], scalar[start + 1]) if scalar[start] != 0x8D else None
        if custom_key in POOL_XORS:
            offset, mask = POOL_XORS[custom_key]
            mutations.append(("xor", start + offset, mask))
        if custom_key in POOL_SWAPS:
            mutations.append(("swap", start, POOL_SWAPS[custom_key]))
        if custom_key in substitutions:
            offset, width, translation = substitutions[custom_key]
            inverse = bytearray(256)
            for source, target in enumerate(translation):
                inverse[target] = source
            mutations.append(("translate_range", start + offset, (width, bytes(inverse))))

    hierarchy_start = cursor + 8 + 0x111
    hierarchy = tables.hierarchy if hasattr(tables, "hierarchy") else None
    if hierarchy is not None:
        inverse_hierarchy = bytearray(256)
        for value, decoded in enumerate(hierarchy):
            inverse_hierarchy[decoded] = value
        mutations.append(("translate", hierarchy_start, bytes(inverse_hierarchy)))

    scalar.extend(pack(">4H", (class_flags << 3 | class_flags >> 13) & 0xFFFF,
                       0xC350 + (len(interface_indexes) << 8), 0x682D,
                       (4 + 0x34E) & 0xFFFF))
    cursor += 8
    for interface_index in interface_indexes:
        scalar.extend(pack(">H", (interface_index + 0xAA26) & 0xFFFF))
        cursor += 2
    scalar.extend(pack(">H", 0x1C7A))
    cursor += 2
    scalar[-2:] = pack(">H", len(fields) ^ 0x1C7A)
    def remap_attribute_payload(attribute_name, payload):
        annotation_payload = _remap_annotation_payload(
            attribute_name, payload, intern_source_constant
        )
        if annotation_payload is not None:
            return annotation_payload
        result = bytearray(payload)

        def remap_u2(offset):
            old_index = int.from_bytes(result[offset:offset + 2], "big")
            result[offset:offset + 2] = pack(">H", intern_source_constant(old_index))

        if attribute_name in (b"ConstantValue", b"Signature", b"SourceFile") and len(result) == 2:
            remap_u2(0)
        elif attribute_name in (b"Deprecated", b"Synthetic", b"SourceDebugExtension"):
            pass
        elif attribute_name == b"InnerClasses" and len(result) >= 2:
            count = int.from_bytes(result[:2], "big")
            if len(result) != 2 + count * 8:
                raise ValueError("malformed InnerClasses attribute")
            for offset in range(2, len(result), 8):
                for part in (0, 2, 4):
                    if int.from_bytes(result[offset + part:offset + part + 2], "big"):
                        remap_u2(offset + part)
        elif attribute_name == b"EnclosingMethod" and len(result) == 4:
            remap_u2(0)
            if int.from_bytes(result[2:4], "big"):
                remap_u2(2)
        elif attribute_name in (b"LineNumberTable",):
            pass
        elif attribute_name in (b"LocalVariableTable", b"LocalVariableTypeTable"):
            count = int.from_bytes(result[:2], "big")
            if len(result) != 2 + count * 10:
                raise ValueError(f"malformed {attribute_name!r} attribute")
            for offset in range(2, len(result), 10):
                remap_u2(offset + 4)
                remap_u2(offset + 6)
        elif attribute_name == b"Exceptions" and len(result) >= 2:
            count = int.from_bytes(result[:2], "big")
            if len(result) != 2 + count * 2:
                raise ValueError("malformed Exceptions attribute")
            for offset in range(2, len(result), 2):
                remap_u2(offset)
        elif attribute_name == b"MethodParameters" and result:
            count = result[0]
            if len(result) != 1 + count * 4:
                raise ValueError("malformed MethodParameters attribute")
            for offset in range(1, len(result), 4):
                if int.from_bytes(result[offset:offset + 2], "big"):
                    remap_u2(offset)
        elif attribute_name == b"StackMapTable":
            result[:] = _remap_stack_map_payload(result, intern_source_constant)
        elif attribute_name in JVM_STANDARD_ATTRIBUTES:
            raise ValueError(f"minimal E629 encoder does not support {attribute_name!r} attribute")
        # Unknown attributes are opaque to the JVM. Keep their bytes intact;
        # their attribute_name_index is still remapped in the surrounding record.
        return bytes(result)

    def encode_field_attribute(attribute_index, attribute_name, payload):
        encoded_payload = remap_attribute_payload(attribute_name, payload)
        index = intern_source_constant(attribute_index)
        length_word = _rotate32(
            (((len(encoded_payload) - 0xEE274C56) & 0xFFFFFFFF) ^ 0xE61CC884), 15
        )
        scalar.extend(pack(">IH", length_word, (index + 0xB342) & 0xFFFF))
        scalar.extend(encoded_payload)

    for field_flags, old_name_index, old_descriptor_index, field_name, descriptor, attributes in fields:
        name_index = cp_indexes[("utf8", field_name)]
        descriptor_index = cp_indexes[("utf8", descriptor)]
        encoded_attributes = (_rotate((len(attributes) + 0x93F6) & 0xFFFF, 2) ^ 0x9D7B) & 0xFFFF
        encoded_descriptor = (descriptor_index + 0xC7D5) & 0xFFFF
        encoded_name = _rotate(name_index, 12)
        scalar.extend(pack(">3H", encoded_attributes, encoded_descriptor, encoded_name))
        cursor += 6
        mutations.append(("swap", cursor + 2, (0x1B, 0x36F, 14)))
        scalar.extend(pack(">H", _field_access_word(field_flags)))
        cursor += 2
        for attribute_index, attribute_name, payload in attributes:
            encode_field_attribute(attribute_index, attribute_name, payload)
            cursor += 6 + len(payload)
    scalar.extend(pack(">H", len(methods) ^ 0x5564))
    cursor += 2

    for (method_name, descriptor, method_flags, max_stack, max_locals, method_kind,
         value, exceptions, nested_attributes, method_attributes) in methods:
        has_code = method_kind != "no_code"
        attribute_count = int(has_code) + len(method_attributes)
        encoded_flags = (((method_flags ^ 0x9569) - 0x9054) & 0xFFFF)
        name_index = cp_indexes[("utf8", method_name)]
        descriptor_index = cp_indexes[("utf8", descriptor)]
        scalar.extend(pack(">4H", attribute_count ^ 0x8C36,
                           (descriptor_index + 0x9A3A) & 0xFFFF,
                           encoded_flags, name_index ^ 0x7456))
        cursor += 8
        mutations.append(("xor", cursor + 2 + 0x57, b"\x55\x54\xbb"))

        if has_code:
            scalar.extend(pack(">H", (code_index + 0x38A0) & 0xFFFF))
            cursor += 2
            payload = bytearray()
            method_code = value[0]
            encoded_code_size = ((len(method_code) ^ 0xCD574C03) + 0x1EF317F9) & 0xFFFFFFFF
            payload.extend(pack(">I", encoded_code_size))
            payload.extend(pack(">H", max_locals ^ 0xE844))
            payload.extend(pack("<H", max_stack << 6))
            payload.extend(method_code)
            payload.extend(pack(">H", len(exceptions)))
            for start_pc, end_pc, handler_pc, catch_type in exceptions:
                payload.extend(pack(">4H", start_pc, end_pc, handler_pc,
                                    intern_source_constant(catch_type) if catch_type else 0))
            payload.extend(pack(">H", len(nested_attributes)))
            for nested_index, nested_name, nested_payload in nested_attributes:
                mapped_payload = remap_attribute_payload(nested_name, nested_payload)
                payload.extend(pack(">HI", intern_source_constant(nested_index), len(mapped_payload)))
                payload.extend(mapped_payload)
            encoded_length = ((len(payload) >> 1) | (len(payload) << 31)) & 0xFFFFFFFF
            scalar.extend(pack(">I", encoded_length))
            cursor += 4
            scalar.extend(payload)
            cursor += len(payload)
        for attribute_index, attribute_name, attribute_payload in method_attributes:
            mapped_payload = remap_attribute_payload(attribute_name, attribute_payload)
            index = intern_source_constant(attribute_index)
            encoded_payload_length = _rotate32(len(mapped_payload), 31)
            scalar.extend(pack(">H", (index + 0x38A0) & 0xFFFF))
            scalar.extend(pack(">I", encoded_payload_length))
            scalar.extend(mapped_payload)
            cursor += 6 + len(mapped_payload)
    scalar.extend(pack(">H", _rotate(len(class_attributes), 11)))
    for attribute_index, attribute_name, payload in class_attributes:
        encoded_payload = remap_attribute_payload(attribute_name, payload)
        index = intern_source_constant(attribute_index)
        rotated_length = (((len(encoded_payload) - 0xCE84C590) & 0xFFFFFFFF)
                          ^ 0x452454ED)
        length_word = _rotate32(rotated_length, 30)
        encoded_index = _rotate((index - 0xCB5C) & 0xFFFF, 4)
        scalar.extend(pack(">IH", length_word, encoded_index))
        scalar.extend(encoded_payload)

    stream = bytearray(decoder.encode_scalar_bytes(scalar))
    for kind, offset, payload in reversed(mutations):
        if kind == "xor":
            _xor_at(stream, offset, payload)
        elif kind == "swap":
            left, right, width = payload
            if offset + max(left, right) + width <= len(stream):
                left += offset
                right += offset
                stream[left:left + width], stream[right:right + width] = (
                    stream[right:right + width], stream[left:left + width]
                )
        elif kind == "translate" and offset + 7 <= len(stream):
            _translate_at(stream, offset, payload)
        elif kind == "translate_range":
            width, table = payload
            if offset + width <= len(stream):
                for index in range(offset, offset + width):
                    stream[index] = table[stream[index]]

    entry = decoder.entry_name(name)
    return name, entry, decoder.encrypt_record(name, stream)


def encode_class_records(data, tables, *, bytecode_patches=None, bytecode_edits=None):
    """Return encrypted E629 records for the input class and generated helpers."""
    source_data = _apply_source_bytecode_patches(data, bytecode_patches)
    parsed = _parse_class(source_data)
    source_pool = parsed[8]
    has_dynamic_sites = any(entry is not None and entry[0] in (15, 16, 18)
                            for entry in source_pool)
    legacy_subroutines = [False]
    for method in parsed[7]:
        if method[5] == "source_bytecode":
            _bytecode_cp_references(method[6], legacy_subroutines)
    needs_lowering = has_dynamic_sites or legacy_subroutines[0]
    if needs_lowering or bytecode_edits:
        transformed = _lower_dynamic_call_sites(source_data, bytecode_edits)
    else:
        transformed = [source_data]
    input_name = parsed[0]
    records = []
    for class_data in transformed:
        class_name = _parse_class(class_data)[0]
        records.append(_encode_class_record(class_data, tables))
    records.sort(key=lambda record: (record[0] == input_name, record[0]))
    return records


def encode_class_record(data, tables, *, bytecode_patches=None, bytecode_edits=None):
    """Return one record; use :func:`encode_class_records` for helper classes."""
    records = encode_class_records(data, tables, bytecode_patches=bytecode_patches,
                                   bytecode_edits=bytecode_edits)
    if len(records) != 1:
        raise ValueError("class lowering produced auxiliary records; use encode_class_records")
    return records[0]
