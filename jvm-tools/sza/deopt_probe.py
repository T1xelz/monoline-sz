"""Locate live WhiteBox/VM-operation deoptimization evidence without target writes."""
import argparse
import json
from datetime import datetime, timezone
from pathlib import Path
from struct import pack, unpack_from

from capstone import Cs, CS_ARCH_X86, CS_MODE_64

from . import Process
from .jvm_layout import jvm_sha256

TARGETS = ("WhiteBox", "deoptimizeAll", "deoptimizeMethod0", "makeMethodNotCompilable0",
           "deoptimizeFrames", "isMethodCompiled0", "enqueueMethodForCompilation0",
           "addToBootstrapClassLoaderSearch", "addToSystemClassLoaderSearch",
           "addToBootstrapClassLoaderSearch0", "addToSystemClassLoaderSearch0",
           "Deoptimize", "DeoptimizeAll", "VM_Operation", "Compiler.directives_add",
           "Compiler.codecache", "Compiler.queue", "WB_DeoptimizeAll")


def occurrences(data, needle):
    start = 0
    while True:
        offset = data.find(needle, start)
        if offset < 0:
            return
        yield offset
        start = offset + 1


def function_listing(process, module, address):
    bounds = process.pe(module).func_bounds(address)
    start, end = bounds if bounds else (address, address + 0x60)
    listing = [dict(rva=item.address - module.base, mnemonic=item.mnemonic, operands=item.op_str)
               for item in Cs(CS_ARCH_X86, CS_MODE_64).disasm(process.read(start, end - start), start)]
    return dict(rva=address - module.base, pdata_bounds=[start - module.base, end - module.base]
                if bounds else None, listing=listing)


def native_row(data, offset, code_ranges, read_text):
    if offset < 0 or offset + 24 > len(data):
        return None
    name, signature, function = unpack_from("<3Q", data, offset)
    if not name or not signature or not any(lo <= function < hi for lo, hi in code_ranges):
        return None
    text = read_text(signature)
    if not text.startswith("(") or ")" not in text:
        return None
    return dict(signature=text, function=function)


def operation_type(slots, code_ranges, read_bytes):
    if len(slots) != 12 or not all(any(lo <= value < hi for lo, hi in code_ranges) for value in slots):
        return None
    raw = read_bytes(slots[5], 6)
    if len(raw) != 6 or raw[0] != 0xb8 or raw[5] != 0xc3:
        return None
    return unpack_from("<I", raw, 1)[0]


def probe(process):
    module = process.module("jvm")
    if module is None:
        raise RuntimeError("jvm.dll is not loaded")
    sections = process.pe(module).sections
    executable = [(module.base + section.rva, module.base + section.rva + section.vsize)
                  for section in sections if section.chars & 0x20000000]
    blobs = {section.name: (module.base + section.rva,
                            process.read(module.base + section.rva, section.vsize))
             for section in sections if section.name in (".rdata", ".data")}
    hits = []
    for target in TARGETS:
        for section, (start, data) in blobs.items():
            for offset in occurrences(data, target.encode() + b"\0"):
                address = start + offset
                references = []
                for owner, (owner_start, owner_data) in blobs.items():
                    for at in occurrences(owner_data, pack("<Q", address)):
                        if at & 7:
                            continue
                        native = native_row(owner_data, at, executable,
                                            lambda pointer: process.cstr(pointer, 512))
                        if native:
                            native = dict(signature=native["signature"],
                                          function_rva=native["function"] - module.base)
                        context = []
                        for nearby in range(max(0, at - 32), min(len(owner_data) - 7, at + 40), 8):
                            pointer = unpack_from("<Q", owner_data, nearby)[0]
                            if module.base <= pointer < module.end:
                                value = process.cstr(pointer, 100)
                                if value and all(32 <= ord(char) < 127 for char in value):
                                    context.append(dict(slot_rva=owner_start + nearby - module.base,
                                                        value=value))
                        references.append(dict(section=owner, rva=owner_start + at - module.base,
                                               native=native, context=context))
                hits.append(dict(target=target, section=section, rva=address - module.base,
                                 references=references))
    # The table supplies real JNI ABI entries; follow code, not just names.
    native_functions = []
    for hit in hits:
        for reference in hit["references"]:
            if reference["native"]:
                native = reference["native"]
                function = function_listing(process, module, module.base + native["function_rva"])
                function.update(name=hit["target"], signature=native["signature"])
                native_functions.append(function)
    operation_names = []
    operation_vtables = []
    deopt = next((hit for hit in hits if hit["target"] == "Deoptimize" and hit["references"]), None)
    if deopt:
        at = module.base + deopt["references"][0]["rva"]
        for offset in range(0, 8 * 64, 8):
            if process.cstr(process.ptr(at - offset), 100) == "Dummy":
                start = at - offset
                for index in range(200):
                    name = process.cstr(process.ptr(start + index * 8), 100)
                    if not name or not name.replace("_", "").isalnum():
                        break
                    operation_names.append(name)
                break
    decoder = Cs(CS_ARCH_X86, CS_MODE_64)
    decoder.detail = True
    rdata_start, rdata = blobs[".rdata"]
    for function in native_functions:
        for item in function["listing"]:
            if item["mnemonic"] != "lea":
                continue
            instruction = next(decoder.disasm(process.read(module.base + item["rva"], 15),
                                              module.base + item["rva"], count=1), None)
            if instruction is None or len(instruction.operands) != 2:
                continue
            operand = instruction.operands[1]
            if operand.type != 3 or instruction.reg_name(operand.mem.base) != "rip":
                continue
            address = instruction.address + instruction.size + operand.mem.disp
            if not rdata_start <= address <= rdata_start + len(rdata) - 12 * 8:
                continue
            slots = process.unpack(address, "<12Q")
            operation = operation_type(slots, executable, process.read)
            if operation is None:
                continue
            operation_vtables.append(dict(native=function["name"], vtable_rva=address - module.base,
                                           constructor_rva=item["rva"], type=operation,
                                           operation_name=operation_names[operation]
                                           if operation < len(operation_names) else None,
                                           slots=[function_listing(process, module, value) for value in slots]))
    whitebox = next((function for function in native_functions if function["name"] == "deoptimizeAll"), None)
    callees = []
    if whitebox:
        targets = {int(item["operands"], 16) for item in whitebox["listing"]
                   if item["mnemonic"] == "call" and item["operands"].startswith("0x")}
        callees = [function_listing(process, module, target) for target in sorted(targets)]
    return dict(created_utc=datetime.now(timezone.utc).isoformat(), pid=process.pid,
                jvm_base=module.base, jvm_sha256=jvm_sha256(process), hits=hits,
                native_functions=native_functions, operation_names=operation_names,
                operation_vtables=operation_vtables, deoptimize_all_callees=callees)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, nargs="?")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        assert list(occurrences(b"abaaba", b"aba")) == [0, 3]
        assert list(occurrences(b"aaaa", b"aa")) == [0, 1, 2]
        assert not list(occurrences(b"abc", b"de"))
        code_ranges = [(0x1000, 0x2000)]
        row = pack("<3Q", 0x3000, 0x4000, 0x1500)
        assert native_row(row, 0, code_ranges, lambda _: "()V") == dict(signature="()V", function=0x1500)
        assert native_row(row[:-1], 0, code_ranges, lambda _: "()V") is None
        assert native_row(row, -1, code_ranges, lambda _: "()V") is None
        assert native_row(row, 0, [(0x1000, 0x1500)], lambda _: "()V") is None
        assert native_row(row, 0, code_ranges, lambda _: "bad") is None
        slots = [0x1500] * 12
        getter = bytes.fromhex("b808000000c3")
        assert operation_type(slots, code_ranges, lambda *_: getter) == 8
        assert operation_type(slots[:-1], code_ranges, lambda *_: getter) is None
        assert operation_type([0x2000] + slots[1:], code_ranges, lambda *_: getter) is None
        assert operation_type(slots, code_ranges, lambda *_: getter[:-1]) is None
        assert operation_type(slots, code_ranges, lambda *_: b"\x90" * 6) is None
        print("self-test passed")
        return
    if args.pid is None or args.output is None:
        parser.error("pid and --output are required")
    with Process(args.pid) as process:
        report = probe(process)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for hit in report["hits"]:
        print(f"{hit['target']}: jvm+{hit['rva']:#x}: {hit['references']}")


if __name__ == "__main__":
    main()
