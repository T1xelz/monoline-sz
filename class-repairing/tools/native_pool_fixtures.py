"""Small standard/E629 CP fixtures for local native-parser experiments."""
from functools import lru_cache
from struct import pack

from szdeob.decoder.restore_class import POOL_SWAPS, POOL_XORS
from szdeob.encoder import _class_operand_word, _pair_operand_words, _utf8_length_word


def rotate16(value, amount):
    return ((value << amount) | (value >> (16 - amount))) & 65535


def protected_entry(entry):
    tag, *values = entry
    if tag == 1:
        return b"\x8d" + pack("<H", _utf8_length_word(len(values[0]))) + values[0]
    if tag == 7:
        variant, word = _class_operand_word(values[0])
        return bytes((0x99, variant)) + pack(">H", word)
    if tag in (9, 10, 11, 12):
        variant, left, right = pair_words(tag, *values)
        custom = {9: 0x75, 10: 0x7d, 11: 0x69, 12: 0x79}[tag]
        return bytes((custom, variant)) + pack(">HH", left, right)
    if tag == 15:
        kind, index = values
        if not 1 <= kind <= 9:
            raise ValueError("MethodHandle kind must be 1..9")
        return b"\x61" + pack(">HB", (index - 0x1975) & 65535, ((kind >> 5) | (kind << 3)) & 255)
    if tag == 16:
        return b"\x6d" + pack(">H", (values[0] - 0x67a5) & 65535)
    if tag == 18:
        bootstrap, name_and_type = values
        return b"\xa5" + pack(">HH", (name_and_type - 0x79dd) & 65535,
                                rotate16((bootstrap - 0xda80) & 65535, 1))
    raise ValueError(f"unsupported fixture tag {tag}")


pair_words = lru_cache(maxsize=None)(_pair_operand_words)


class PoolFixture:
    def __init__(self, name):
        self.name = name
        self.pool = []
        self.utf8(name)
        self.add((7, 1))
        self.utf8("java/lang/Object")
        self.add((7, 3))
        self.attributes = []

    def add(self, entry):
        if entry not in self.pool:
            self.pool.append(entry)
        return self.pool.index(entry) + 1

    def utf8(self, value):
        return self.add((1, value.encode("utf-8")))

    def class_entry(self, name):
        return self.add((7, self.utf8(name)))

    def reference(self, tag, owner, name, descriptor):
        owner_index = self.class_entry(owner)
        name_and_type = self.add((12, self.utf8(name), self.utf8(descriptor)))
        return self.add((tag, owner_index, name_and_type))

    def ordinary(self):
        pool = bytearray()
        for tag, *values in self.pool:
            pool.append(tag)
            if tag == 1:
                pool.extend(pack(">H", len(values[0])) + values[0])
            elif tag in (7, 16):
                pool.extend(pack(">H", *values))
            elif tag == 15:
                pool.extend(pack(">BH", *values))
            else:
                pool.extend(pack(">HH", *values))
        header = pack(">IHHH", 0xcafebabe, 0, 53, len(self.pool) + 1)
        body = pack(">7H", 0x21, 2, 4, 0, 0, 0, len(self.attributes))
        for index, payload in self.attributes:
            body += pack(">HI", index, len(payload)) + payload
        return header + pool + body

    def protected(self, tables):
        decoder = tables.decoder()
        scalar = bytearray(pack(">4H", 0xe629, (53 ^ 0xa7) + 0x38ed, 0xa7, len(self.pool) + 1 + 0x4111))
        mutations = []
        for entry in self.pool:
            start = len(scalar)
            data = protected_entry(entry)
            scalar.extend(data)
            mutations.append(("xor", start + 0x179, bytes.fromhex("38f67abf29209cfa21bbd3d4aef903")))
            key = tuple(data[:2])
            if key in POOL_XORS:
                offset, mask = POOL_XORS[key]
                mutations.append(("xor", start + offset, mask))
            if key in POOL_SWAPS:
                left, right, width = POOL_SWAPS[key]
                mutations.append(("swap", start, (left, right, width)))
            if key in tables.substitutions:
                offset, width, substitution = tables.substitutions[key]
                inverse = bytearray(256)
                for source, target in enumerate(substitution):
                    inverse[target] = source
                mutations.append(("translate", start + offset, (width, bytes(inverse))))
        hierarchy_offset = len(scalar) + 8 + 0x111
        inverse = bytearray(256)
        for source, target in enumerate(tables.hierarchy):
            inverse[target] = source
        mutations.append(("translate", hierarchy_offset, (7, bytes(inverse))))
        scalar.extend(pack(">7H", 0x21 << 3, 0xc350, 0x682d, 4 + 0x34e,
                           0x1c7a, 0x5564, rotate16(len(self.attributes), 11)))
        for index, payload in self.attributes:
            word = ((len(payload) - 0xce84c590) & 0xffffffff) ^ 0x452454ed
            word = ((word << 30) | (word >> 2)) & 0xffffffff
            scalar.extend(pack(">IH", word, rotate16((index - 0xcb5c) & 65535, 4)))
            scalar.extend(payload)
        stream = bytearray(decoder.encode_scalar_bytes(scalar))
        for kind, offset, payload in reversed(mutations):
            if kind == "xor":
                if offset + len(payload) <= len(stream):
                    for index, value in enumerate(payload, offset):
                        stream[index] ^= value
            elif kind == "swap":
                left, right, width = payload
                if offset + max(left, right) + width <= len(stream):
                    left += offset
                    right += offset
                    stream[left:left + width], stream[right:right + width] = (
                        stream[right:right + width], stream[left:left + width])
            else:
                width, translation = payload
                if offset + width <= len(stream):
                    stream[offset:offset + width] = stream[offset:offset + width].translate(translation)
        return decoder.encrypt_record(self.name, stream), bytes(stream)


def fixtures():
    result = []
    result.append(PoolFixture("sz/probe/NativePoolEmpty"))
    method_type = PoolFixture("sz/probe/NativePoolMethodType")
    method_type.add((16, method_type.utf8("(I)Ljava/lang/String;")))
    result.append(method_type)
    for kind in range(1, 10):
        item = PoolFixture(f"sz/probe/NativePoolHandle{kind}")
        if kind in (1, 2, 3, 4):
            reference = item.reference(9, "java/lang/System", "out", "Ljava/io/PrintStream;")
        elif kind == 8:
            reference = item.reference(10, "java/lang/Object", "<init>", "()V")
        elif kind == 9:
            reference = item.reference(11, "java/lang/Runnable", "run", "()V")
        elif kind == 6:
            reference = item.reference(10, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;")
        else:
            reference = item.reference(10, "java/lang/Object", "hashCode", "()I")
        item.add((15, kind, reference))
        result.append(item)
    dynamic = PoolFixture("sz/probe/NativePoolInvokeDynamic")
    bootstrap = dynamic.reference(10, "java/lang/invoke/StringConcatFactory", "makeConcat",
                                  "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;"
                                  "Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;")
    handle = dynamic.add((15, 6, bootstrap))
    name_and_type = dynamic.add((12, dynamic.utf8("concat"), dynamic.utf8("(I)Ljava/lang/String;")))
    dynamic.add((18, 0, name_and_type))
    dynamic.attributes.append((dynamic.utf8("BootstrapMethods"), pack(">HHH", 1, handle, 0)))
    result.append(dynamic)
    return result
