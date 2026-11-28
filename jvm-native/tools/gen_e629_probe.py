import argparse
import json
import sys
from pathlib import Path
from struct import pack


def class_file(internal_name):
    def utf8(value):
        return b"\x01" + pack(">H", len(value)) + value

    pool = b"".join((
        utf8(internal_name.encode("ascii")),
        b"\x07" + pack(">H", 1),
        utf8(b"java/lang/Object"),
        b"\x07" + pack(">H", 3),
        utf8(b"v"),
        utf8(b"()V"),
        utf8(b"Code"),
        utf8(b"w"),
        utf8(b"x"),
        utf8(b"I"),
        utf8(b"<init>"),
        b"\x0c" + pack(">HH", 11, 6),
        b"\x0a" + pack(">HH", 4, 12),
        utf8(b"()I"),
    ))
    constructor_code = pack(">HHI", 1, 1, 5) + b"\x2a\xb7" + pack(">H", 13) + b"\xb1" + pack(">HH", 0, 0)
    code = pack(">HHI", 0, 0, 1) + b"\xb1" + pack(">HH", 0, 0)
    method_init = pack(">HHHH", 0x0001, 11, 6, 1) + pack(">HI", 7, len(constructor_code)) + constructor_code
    code_v = pack(">HHI", 1, 0, 3) + b"\x10\x0a\xac" + pack(">HH", 0, 0)
    method_v = pack(">HHHH", 0x0009, 5, 14, 1) + pack(">HI", 7, len(code_v)) + code_v
    method_w = pack(">HHHH", 0x0009, 8, 6, 1) + pack(">HI", 7, len(code)) + code
    field = pack(">HHHH", 0x0002, 9, 10, 0)
    return (pack(">IHHH", 0xCAFEBABE, 0, 52, 15) + pool
            + pack(">HHHHH", 0x0031, 2, 4, 0, 1) + field + pack(">H", 3)
            + method_init + method_v + method_w + pack(">H", 0))


def header_text(binary_name, records, fixture, int_check):
    declarations = []
    entries = []
    main_internal_name = binary_name.replace(".", "/")
    for index, (internal_name, _, record) in enumerate(records):
        values = ", ".join(f"0x{value:02x}" for value in record)
        declarations.append(
            f"inline constexpr std::uint8_t sz_jvm_e629_probe_record_{index}[] = {{\n"
            f"    {values}\n}};\n")
        record_name = internal_name.replace("/", ".")
        is_main = internal_name == main_internal_name
        entries.append(
            f'    {{"{record_name}", sz_jvm_e629_probe_record_{index}, '
            f"sizeof(sz_jvm_e629_probe_record_{index}), {'true' if is_main else 'false'}}}")
    return ("#pragma once\n\n#include <cstddef>\n#include <cstdint>\n\n"
            "struct sz_jvm_e629_probe_record_entry {\n"
            "    const char* binary_name;\n"
            "    const std::uint8_t* data;\n"
            "    std::size_t size;\n"
            "    bool is_main;\n"
            "};\n\n"
            f'inline constexpr char sz_jvm_e629_probe_binary_name[] = "{binary_name}";\n'
            f'inline constexpr bool sz_jvm_e629_probe_fixture = {"true" if fixture else "false"};\n'
            f'inline constexpr bool sz_jvm_e629_probe_int_check = {"true" if int_check else "false"};\n'
            f'inline constexpr char sz_jvm_e629_probe_method_name[] = "{int_check[0] if int_check else ""}";\n'
            f'inline constexpr std::int32_t sz_jvm_e629_probe_expected_int = {int_check[1] if int_check else 0};\n'
            + "\n".join(declarations)
            + "inline constexpr sz_jvm_e629_probe_record_entry sz_jvm_e629_probe_records[] = {\n"
            + ",\n".join(entries)
            + "\n};\n"
            + "inline constexpr std::size_t sz_jvm_e629_probe_record_count = "
            + "sizeof(sz_jvm_e629_probe_records) / sizeof(sz_jvm_e629_probe_records[0]);\n")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--tag", required=True)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--class-file", default="", help="ordinary class-file to convert; default builds the probe fixture")
    parser.add_argument(
        "--patch", default="",
        help=("method,descriptor,offset,hex-bytes,- or "
              "method,descriptor,offset,hex-bytes,verify-method,expected-int"),
    )
    parser.add_argument(
        "--edit-int", default="",
        help="method,descriptor,instruction-index,int-value,verify-method,expected-int",
    )
    parser.add_argument(
        "--edit-constant", action="append", default=[],
        help="method,descriptor,instruction-index,kind,value,verify-method,expected-int",
    )
    parser.add_argument("--edits-json", type=Path, default=None,
                        help="JSON document with multiple typed bytecode edits")
    args = parser.parse_args()

    project_root = Path(__file__).resolve().parents[2]
    sys.path.insert(0, str(project_root / "class-repairing"))
    from szdeob import config
    from szdeob.encoder import encode_class_records
    from szdeob.tables import load

    fixture = not args.class_file
    if fixture:
        internal_name = f"sz/probe/E629Probe_{args.tag}"
        ordinary_class = class_file(internal_name)
    else:
        ordinary_class = Path(args.class_file).read_bytes()
    patch = None
    int_check = None
    bytecode_edits = None
    if args.patch:
        parts = args.patch.split(",")
        if len(parts) == 4:
            method_name, offset, hex_bytes, expected = parts
            descriptor = "()I"
            verify_method = method_name
        elif len(parts) == 5:
            method_name, descriptor, offset, hex_bytes, expected = parts
            verify_method = method_name
        elif len(parts) == 6:
            method_name, descriptor, offset, hex_bytes, verify_method, expected = parts
        else:
            raise ValueError("--patch must have four, five, or six comma-separated fields")
        replacement = bytes.fromhex(hex_bytes)
        patch = {(method_name, descriptor): (int(offset, 0), replacement)}
        if expected != "-":
            if len(parts) == 5 and descriptor != "()I":
                raise ValueError(
                    "a non-()I patch target needs six fields to select a ()I verify-method"
                )
            int_check = verify_method, int(expected, 0)
    if args.edit_int or args.edit_constant or args.edits_json:
        if patch:
            raise ValueError("--patch and ASM bytecode edits cannot be combined")
        if args.edit_int and (args.edit_constant or args.edits_json):
            raise ValueError("--edit-int cannot be combined with other ASM edit options")
        if args.edits_json and args.edit_constant:
            raise ValueError("--edits-json and --edit-constant cannot be combined")
        bytecode_edits = []
        checks = set()
        if args.edit_int:
            parts = args.edit_int.split(",")
            if len(parts) != 6:
                raise ValueError("--edit-int must have six comma-separated fields")
            method_name, descriptor, instruction_index, value, verify_method, expected = parts
            kind = "int"
            edit_parts = [parts]
        else:
            edit_parts = [edit.split(",") for edit in args.edit_constant]
        for parts in edit_parts:
            expected_fields = 6 if args.edit_int else 7
            if len(parts) != expected_fields:
                raise ValueError(
                    f"constant edit must have {expected_fields} comma-separated fields"
                )
            if args.edit_int:
                method_name, descriptor, instruction_index, value, verify_method, expected = parts
                kind = "int"
            else:
                method_name, descriptor, instruction_index, kind, value, verify_method, expected = parts
            if kind not in ("int", "long", "float", "double", "string"):
                raise ValueError(f"unsupported constant-edit kind: {kind!r}")
            if kind == "string":
                constant_value = value
            elif kind in ("float", "double"):
                constant_value = float(value)
            else:
                constant_value = int(value, 0)
            bytecode_edits.append((method_name, descriptor, int(instruction_index, 0),
                                   kind, constant_value))
            if verify_method != "-":
                checks.add((verify_method, int(expected, 0)))
        if args.edits_json:
            edit_document = json.loads(args.edits_json.read_text(encoding="utf-8"))
            for edit in edit_document.get("edits", []):
                kind = edit["kind"]
                if kind == "instruction":
                    bytecode_edits.append({
                        "method": edit["method"],
                        "descriptor": edit["descriptor"],
                        "instruction_index": int(edit["instruction_index"]),
                        "operation": edit["operation"],
                        "opcode": edit["opcode"],
                        "operands": edit.get("operands", []),
                    })
                    continue
                value = edit["value"]
                if kind not in ("int", "long", "float", "double", "string"):
                    raise ValueError(f"unsupported constant-edit kind: {kind!r}")
                if kind in ("int", "long"):
                    constant_value = int(value)
                elif kind in ("float", "double"):
                    constant_value = float(value)
                else:
                    constant_value = str(value)
                bytecode_edits.append((edit["method"], edit["descriptor"],
                                       int(edit["instruction_index"]), kind, constant_value))
            verify = edit_document.get("verify")
            if verify:
                checks.add((verify["method"], int(verify["expected_int"])))
        if len(checks) > 1:
            raise ValueError("all constant edits must use the same runtime verification result")
        if checks:
            int_check = checks.pop()
    records = encode_class_records(
        ordinary_class,
        # Without an installed client (CI), encode for the build the decoder constants target.
        load() if config.JVM_DLL.is_file() else load(jvm_sha=config.SUPPORTED_JVM_SHA256),
        bytecode_patches=patch, bytecode_edits=bytecode_edits
    )
    internal_name = next(record[0] for record in records if record[0] == _class_name(ordinary_class))
    binary_name = internal_name.replace("/", ".")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(header_text(binary_name, records, fixture, int_check), encoding="ascii")


def _class_name(data):
    from szdeob.encoder import _parse_class
    return _parse_class(data)[0]


if __name__ == "__main__":
    main()
