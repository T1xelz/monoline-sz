"""Write data/formats/<sha>.toml from the old Python decoder and check every formula.

Run from SZ/class-repairing:
    $env:PYTHONPATH = "."; .venv\\Scripts\\python.exe <this file> <output.toml>
"""
import random
import re
import sys

sys.path.insert(0, ".")
from szdeob.decoder import restore_class as rc

SHA = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb"

CLASS = {
    0xda: "rotl 10, xor 0x460, sub 0x102c",
    0xdb: "rotl 7",
    0xdc: "add 0x733b, xor 0x16d9",
    0xdd: "rotl 2, xor 0x5d5a",
    0xde: "xor 0x3726, add 0x5c5",
}
STRING = {
    0x00: "sub 0x34d",
    0x10: "rotl 5, add 0x2fa7, rotl 1",
    0x20: "rotl 4, xor 0x1ec2",
    0x30: "sub 0x3998",
    0x40: "xor 0xa8b6, sub 0x2fed",
}
FLOAT = {
    0x00: "xor 0xd22caf37, sub 0x92e6734",
    0xe7: "rotl 26",
    0xef: "sub 0xbd8bcd8c",
    0xf7: "sub 0x48af6a12",
    0xff: "add 0x2ecc911a, xor 0x634bfae5",
}
PAIRS = {
    (0x69, 0x6e): ("b: xor 0xca23", "a: rotl 2, sub 0x7a37"),
    (0x69, 0x70): ("a: sub 0xf1a2", "b: xor 0x877c"),
    (0x69, 0x72): ("b: add 0xade, lanes 11 (xor 0x10d | rsub 0xb)", "a: xor 0x8581"),
    (0x69, 0x74): ("b: rotl 9, sub 0xaefd", "a: add 0x912, lanes 12 (xor 0xfde | sub 0x3)"),
    (0x69, 0x76): ("b: rotl 5, xor 0x3be", "a: rotl 4, lanes 12 (add 0xa48 | xor 0xb)"),
    (0x75, 0x53): ("a: xor 0x57cc", "b: xor 0x6526"),
    (0x75, 0x59): ("a: sub 0x645e", "b: rotl 7, xor 0xbd16, add 0xc939"),
    (0x75, 0x5b): ("b: xor 0x2713, add 0x366c", "a: xor 0xae6a"),
    (0x75, 0x5d): ("a: sub 0x44b3, xor 0x4b34", "b: sub 0xf136"),
    (0x75, 0x5f): ("b: xor 0xe267", "a: sub 0x55e2"),
    (0x79, 0xf0): ("b: rotl 7", "a: xor 0x2354"),
    (0x79, 0xf1): ("b: rotl 10, sub 0x7508", "a: sub 0x6945, xor 0x598a, add 0x7ff7"),
    (0x79, 0xf2): ("a: xor 0x1355, rotl 2, add 0xad8", "b: sub 0x4dc"),
    (0x79, 0xf3): ("b: xor 0x4b9a", "a: rotl 1"),
    (0x79, 0xf4): ("a: sub 0x1d12", "b: rotl 12"),
    (0x7d, 0x25): ("b: add 0xe88f, rotl 13, xor 0x318", "a: rotl 7, xor 0x92e0"),
    (0x7d, 0x26): ("a: xor 0x5c9f", "b: rotl 15"),
    (0x7d, 0x27): ("b: sub 0x9a8f", "a: rotl 14, lanes 11 (add 0x155 | sub 0x1a)"),
    (0x7d, 0x28): ("a: rotl 14, xor 0x4733", "b: xor 0x4ee7, add 0x1575, xor 0x612b"),
    (0x7d, 0x2c): ("a: sub 0xdc8d, xor 0x26e0", "b: sub 0x564a"),
}
INT_OPS = {0x60: "add", 0x64: "sub", 0x82: "xor"}
LONG_OPS = {0x61: "add", 0x65: "sub", 0x83: "xor"}


# ---------------------------------------------------------------- formula language

def apply(text, word, bits):
    mask = (1 << bits) - 1
    ops = re.findall(r"lanes (\d+) \(([^)]*)\)|(\w+) (-?0x[0-9a-f]+|\d+)", text)
    for lanes, inner, name, value in ops:
        if lanes:
            width = int(lanes)
            low_text, high_text = (part.strip() for part in inner.split("|"))
            low = apply(low_text, word & ((1 << width) - 1), width) if low_text else word & ((1 << width) - 1)
            high = apply(high_text, word >> width, bits - width) if high_text else word >> width
            word = low | high << width
            continue
        k = int(value, 0)
        word = {"add": lambda: word + k, "sub": lambda: word - k, "rsub": lambda: k - word, "xor": lambda: word ^ k,
                "rotl": lambda: ((word << k) | (word >> (bits - k)))}[name]() & mask
    return word & mask


def check(label, text, function, bits):
    values = range(1 << 16) if bits == 16 else (random.getrandbits(32) for _ in range(200_000))
    for value in values:
        expected = function(value) & ((1 << bits) - 1)
        got = apply(text, value, bits)
        if got != expected:
            raise SystemExit(f"{label}: {text!r} gives {got:#x} for {value:#x}, expected {expected:#x}")


def check_pair(key, texts):
    function = rc.PAIR_OPERANDS[key]
    for component, text in enumerate(texts):
        source, _, chain = text.partition(": ")
        other = 0x1234
        for value in range(1 << 16):
            a, b = (value, other) if source == "a" else (other, value)
            expected = function(a, b)[component] & 0xffff
            if apply(chain, value, 16) != expected:
                raise SystemExit(f"pair {key}: component {component} wrong at {value:#x}")


assert set(CLASS) == set(rc.CLASS_OPERANDS) and set(STRING) == set(rc.STRING_OPERANDS)
assert set(FLOAT) == set(rc.FLOAT_BITS) and set(PAIRS) == set(rc.PAIR_OPERANDS)
for variant, text in CLASS.items():
    check(f"class {variant:#x}", text, rc.CLASS_OPERANDS[variant], 16)
for variant, text in STRING.items():
    check(f"string {variant:#x}", text, rc.STRING_OPERANDS[variant], 16)
for variant, text in FLOAT.items():
    check(f"float {variant:#x}", text, rc.FLOAT_BITS[variant], 32)
for key, texts in PAIRS.items():
    check_pair(key, texts)
print("all 35 operand formulas match the Python lambdas", file=sys.stderr)


# ---------------------------------------------------------------- writer

def chain(operations, names):
    return ", ".join(f"{names[op]} {'-' if value < 0 else ''}{abs(value):#x}" for op, value in operations)


lines = [
    "# Format of the class records for one jvm.dll build: everything the decoder needs",
    "# besides the tables in data/jvm-tables.json. Generated from the old Python decoder",
    "# (class-repairing/szdeob/decoder/restore_class.py, master) and checked against it.",
    "# Formula syntax: docs/record-format.md.",
    "",
    f'jvm_sha256 = "{SHA}"',
    "",
    "[header]",
    'pool_count = "sub 0x4111"                     # word [6:8]',
    'major = "sub 0x38ed, xor 0xa7"                # word [2:4]',
    'minor = "xor 0xa7"                            # word [4:6]',
    "",
    "[pool]",
    'entry_xor = { offset = 0x179, mask = "38f67abf29209cfa21bbd3d4aef903" }',
    "tags = { utf8 = 0x8d, integer = 0x89, float = 0x81, long = 0x85, double = 0x71, class = 0x99, string = 0xad }",
    'integer = "xor 0xc098bc84"                    # 32 bits',
    'utf8_length = "rotl 1, sub 0xaf, xor 0x116"   # little-endian word; two bit fixups follow in code',
    "",
    "[pool.class]                                  # variant -> name index",
]
lines += [f'{v:#04x} = "{t}"' for v, t in sorted(CLASS.items())]
lines += ["", "[pool.string]                                 # variant -> Utf8 index"]
lines += [f'{v:#04x} = "{t}"' for v, t in sorted(STRING.items())]
lines += ["", "[pool.float]                                  # variant -> float bits, 32 bits"]
lines += [f'{v:#04x} = "{t}"' for v, t in sorted(FLOAT.items())]
lines += ["", "[pool.pair_tags]                              # tag -> standard tag",
          *(f"{t:#04x} = {s}" for t, s in sorted(rc.PAIR_TAGS.items()))]
lines += ["", "[pool.pairs]                                  # tag and variant -> formulas of the two output words"]
lines += [f'0x{t:02x}{v:02x} = ["{a}", "{b}"]' for (t, v), (a, b) in sorted(PAIRS.items())]
lines += ["", "[pool.xors]                                   # tag and variant -> mask at offset from the entry start"]
lines += [f'0x{t:02x}{v:02x} = {{ offset = {o:#x}, mask = "{m.hex()}" }}' for (t, v), (o, m) in sorted(rc.POOL_XORS.items())]
lines += ["", "[pool.swaps]                                  # tag and variant -> swap two ranges from the entry start"]
lines += [f"0x{t:02x}{v:02x} = {{ left = {l:#x}, right = {r:#x}, width = {w} }}" for (t, v), (l, r, w) in sorted(rc.POOL_SWAPS.items())]
lines += [
    "",
    "[class]",
    "hierarchy = { offset = 0x111, width = 7 }     # after the header; the table is in jvm-tables.json",
    "this_word = 0x682d",
    "interface_word = 0xc350                       # + 0x100 per interface",
    'flags = "rotl 13"',
    'super = "sub 0x34e"',
    'interface = "sub 0xaa26"',
    'attribute_count = "rotl 5"',
    'attribute_length = "rotl 2, xor 0x452454ed, add 0xce84c590"   # 32 bits',
    'attribute_name = "rotl 12, add 0xcb5c"',
    "",
    "[fields]",
    'count = "xor 0x1c7a"',
    "swap = { offset = 2, left = 0x1b, right = 0x36f, width = 14 }   # after the three words",
    'attributes = "xor 0x9d7b, rotl 14, sub 0x93f6"',
    'descriptor = "sub 0xc7d5"',
    'name = "rotl 4"',
    'access = "xor 0x3e98, sub 0x2b4c"',
    'attribute_length = "rotl 17, xor 0xe61cc884, add 0xee274c56"   # 32 bits',
    'attribute_name = "sub 0xb342"',
    "",
    "[methods]",
    'count = "xor 0x5564"',
    'xor = { offset = 0x59, mask = "5554bb" }     # after the header',
    'attributes = "xor 0x8c36"',
    'descriptor = "sub 0x9a3a"',
    'flags = "add 0x9054, xor 0x9569"',
    'name = "xor 0x7456"',
    'attribute_name = "sub 0x38a0"',
    'attribute_length = "rotl 1"                   # 32 bits',
    "",
    "[code]",
    'size = "sub 0x1ef317f9, xor 0xcd574c03"       # 32 bits',
    'max_locals = "xor 0xe844"',
    "",
    "[opcodes]                                     # opcode -> [width with the opcode, standard opcode]",
]
lines += [f"{o:#04x} = [{w}, {s:#04x}]" for o, (w, s) in sorted(rc.INSTRUCTIONS.items())]
lines += ["", "[opcodes.branches]                            # opcode -> standard branch"]
lines += [f"{o:#04x} = {s:#04x}" for o, s in sorted(rc.BRANCHES.items())]
lines += ["", "[opcodes.switches]                            # opcode -> tableswitch or lookupswitch"]
lines += [f"{o:#04x} = {s:#04x}" for o, s in sorted(rc.SWITCHES.items())]
lines += ["", "[opcodes.wide]",
          "prefix = 0x23",
          "iinc = 0x8a                                   # the one wide operation with 4 operand bytes",
          "operations = [" + ", ".join(f"{o:#04x}" for o in sorted(rc.WIDE_OPCODES)) + "]"]
lines += ["", "[transforms.integer]                          # selector -> chain applied to an int",
          "opcode = 0x7d"]
lines += [f'{s:#04x} = "{chain(ops, INT_OPS)}"' for s, ops in sorted(rc.INTEGER_TRANSFORMS.items())]
lines += ["", "[transforms.short]                            # selector -> chain applied to an int, then i2s",
          "opcode = 0x4f"]
lines += [f'{s:#04x} = "{chain(ops, INT_OPS)}"' for s, ops in sorted(rc.SHORT_TRANSFORMS.items())]
for opcode, selectors in sorted(rc.LONG_TRANSFORMS.items()):
    lines += ["", f"[transforms.long.{opcode:#04x}]                     # selector -> chain applied to a long"]
    lines += [f'{s:#04x} = "{chain(ops, LONG_OPS)}"' for s, ops in sorted(selectors.items())]

assert set(rc.INTEGER_TRANSFORMS.values()).__len__() and all(op in INT_OPS for ops in rc.INTEGER_TRANSFORMS.values() for op, _ in ops)
assert all(op in LONG_OPS for sel in rc.LONG_TRANSFORMS.values() for ops in sel.values() for op, _ in ops)

open(sys.argv[1], "w", encoding="utf-8", newline="\n").write("\n".join(lines) + "\n")
print(f"wrote {sys.argv[1]}: {len(rc.INSTRUCTIONS)} opcodes", file=sys.stderr)
