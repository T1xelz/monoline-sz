"""Coverage of input class instructions, kept separate from execution evidence."""
from .decoder.restore_class import BRANCHES, INSTRUCTIONS, JVM_STANDARD_ATTRIBUTES, SWITCHES
from .encoder import _bytecode_cp_references, _parse_class


_CP_WIDTHS = {0x12: 2, 0x13: 3, 0x14: 3, **dict.fromkeys(range(0xB2, 0xB9), 3),
              0xB9: 5, 0xBA: 5, 0xBB: 3, 0xBD: 3, 0xC0: 3, 0xC1: 3, 0xC5: 4}
_LOCAL_OPS = {*range(0x15, 0x1A), *range(0x36, 0x3B), 0xA9}
_LOWERED = {0xA8: "jsr", 0xA9: "ret", 0xBA: "invokedynamic", 0xC9: "jsr_w"}


def instructions(code):
    """Yield (BCI, opcode) including concrete compact and wide input forms."""
    _bytecode_cp_references(code)
    offset = 0
    while offset < len(code):
        opcode = code[offset]
        yield offset, opcode
        if opcode in _CP_WIDTHS:
            width = _CP_WIDTHS[opcode]
        elif opcode in _LOCAL_OPS or opcode in (0x10, 0xBC):
            width = 2
        elif opcode in (0x11, 0x84) or 0x99 <= opcode <= 0xA8 or opcode in (0xC6, 0xC7):
            width = 3
        elif opcode in (0xC8, 0xC9):
            width = 5
        elif opcode == 0xC4:
            width = 6 if code[offset + 1] == 0x84 else 4
        elif opcode in (0xAA, 0xAB):
            aligned = (offset + 4) & ~3
            if opcode == 0xAA:
                low = int.from_bytes(code[aligned + 4:aligned + 8], "big", signed=True)
                high = int.from_bytes(code[aligned + 8:aligned + 12], "big", signed=True)
                width = aligned - offset + 12 + 4 * (high - low + 1)
            else:
                count = int.from_bytes(code[aligned + 4:aligned + 8], "big", signed=True)
                width = aligned - offset + 8 + count * 8
        else:
            width = 1
        offset += width


def class_features(data):
    parsed = _parse_class(data)
    opcodes, wide, attributes = set(), set(), set()
    for field in parsed[6]:
        attributes.update(attribute[1].decode("ascii") for attribute in field[-1])
    for method in parsed[7]:
        if method[5] == "source_bytecode":
            code = method[6]
            attributes.add("Code")
            for offset, opcode in instructions(code):
                opcodes.add(opcode)
                if opcode == 0xC4:
                    wide.add(code[offset + 1])
        attributes.update(attribute[1].decode("ascii") for attribute in method[8])
        attributes.update(attribute[1].decode("ascii") for attribute in method[9])
    attributes.update(attribute[1].decode("ascii") for attribute in parsed[11])
    return dict(name=parsed[0], major=parsed[3], opcodes=sorted(opcodes), wide=sorted(wide),
                constant_pool_tags=sorted({item[0] for item in parsed[8] if item}),
                attributes=sorted(attributes))


def matrix(cases):
    """Describe code routes and fixture presence without claiming operand completeness."""
    opcodes = []
    for standard in range(0xCA):
        encodings = [dict(opcode=protected, width=width)
                     for protected, (width, opcode) in INSTRUCTIONS.items()
                     if opcode == standard and width >= 1 and protected not in (0x7D, 0x4F, 0x23)]
        route = "mapped" if encodings else "unsupported"
        if standard in BRANCHES.values():
            route = "branch"
        elif standard in SWITCHES.values():
            route = "switch"
        elif standard == 0xC4:
            route = "wide"
        elif standard in _LOWERED:
            route = "lowered"
        opcodes.append(dict(
            opcode=standard, hex=f"{standard:02x}", route=route, encodings=encodings,
            fixtures=[case["name"] for case in cases if standard in case.get("features", {}).get("opcodes", [])]
        ))
    return dict(
        opcodes=opcodes,
        constant_pool=[dict(tag=tag, scope="module" if tag in (19, 20) else "class",
                            fixtures=[case["name"] for case in cases
                                      if tag in case.get("features", {}).get("constant_pool_tags", [])])
                       for tag in (1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 15, 16, 18, 19, 20)],
        attributes=[dict(name=name.decode("ascii"), fixtures=[case["name"] for case in cases
                         if name.decode("ascii") in case.get("features", {}).get("attributes", [])])
                    for name in sorted(JVM_STANDARD_ATTRIBUTES)],
        boundaries=[dict(name=name, status="not_tested") for name in (
            "stack_1023_1024", "interfaces_58_59", "cp_count_48878_48879",
            "ldc_remap_255_256", "protected_branch_s16", "code_length_65535",
            "modified_utf8", "opaque_attribute_references")],
    )
