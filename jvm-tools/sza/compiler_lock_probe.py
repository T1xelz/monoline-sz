"""Read-only WhiteBox compilation lock/queue ABI and live flag consumer analysis."""
import argparse
import json
from datetime import datetime, timezone
from pathlib import Path
from struct import pack, unpack_from

from capstone import Cs, CS_ARCH_X86, CS_MODE_64

from . import Process
from .deopt_probe import function_listing, native_row, occurrences
from .jvm_layout import jvm_sha256

NAMES = ("lockCompilation", "unlockCompilation", "getCompileQueueSize",
         "isMethodQueuedForCompilation0", "enqueueMethodForCompilation0")
SOURCES = ["https://raw.githubusercontent.com/openjdk/jdk9u/master/hotspot/src/share/vm/prims/whitebox.cpp",
           "https://raw.githubusercontent.com/openjdk/jdk9u/master/hotspot/src/share/vm/compiler/compileBroker.cpp"]


def byte_flag_references(data, start, target):
    # Common x64 RIP-relative byte loads, comparisons, tests and immediate stores.
    patterns = [(b"\x80\x3d", 2, 7), (b"\xf6\x05", 2, 7), (b"\xc6\x05", 2, 7)]
    patterns += [(bytes((0x0f, 0xb6, modrm)), 3, 7)
                 for modrm in (5, 13, 21, 29, 37, 45, 53, 61)]
    for pattern, displacement, length in patterns:
        for offset in occurrences(data, pattern):
            if offset + length > len(data):
                continue
            delta = unpack_from("<i", data, offset + displacement)[0]
            if start + offset + length + delta == target:
                yield start + offset


def probe(process):
    module = process.module("jvm")
    if module is None:
        raise RuntimeError("jvm.dll is not loaded")
    base = module.base
    sections = process.pe(module).sections
    code_ranges = [(base + section.rva, base + section.rva + section.vsize)
                   for section in sections if section.chars & 0x20000000]
    blobs = {section.name: (base + section.rva, process.read(base + section.rva, section.vsize))
             for section in sections if section.name in (".rdata", ".data")}
    functions = []
    for name in NAMES:
        for _, (start, data) in blobs.items():
            for offset in occurrences(data, name.encode() + b"\0"):
                pointer = start + offset
                for _, (owner, body) in blobs.items():
                    for at in occurrences(body, pack("<Q", pointer)):
                        if at & 7:
                            continue
                        row = native_row(body, at, code_ranges, lambda address: process.cstr(address, 512))
                        if row:
                            listing = function_listing(process, module, row["function"])
                            listing.update(name=name, signature=row["signature"], row_rva=owner + at - base)
                            functions.append(listing)
    lock = next((function for function in functions if function["name"] == "lockCompilation"), None)
    flag = None
    if lock:
        for item in lock["listing"]:
            if item["mnemonic"] == "mov" and item["operands"].startswith("byte ptr [rip + ") and item["operands"].endswith(", 1"):
                address = base + item["rva"]
                raw = process.read(address, 7)
                if raw[:2] == b"\xc6\x05":
                    flag = address + 7 + unpack_from("<i", raw, 2)[0]
                    break
    consumers = []
    if flag is not None:
        seen = set()
        for section in sections:
            if not section.chars & 0x20000000:
                continue
            start = base + section.rva
            body = process.read(start, section.vsize)
            for reference in byte_flag_references(body, start, flag):
                bounds = process.pe(module).func_bounds(reference)
                if not bounds or bounds[0] in seen:
                    continue
                listing = function_listing(process, module, reference)
                seen.add(bounds[0])
                listing["reference_rva"] = reference - base
                # Reject a byte pattern inside another instruction.
                if any(item["rva"] == reference - base for item in listing["listing"]):
                    consumers.append(listing)
    return dict(created_utc=datetime.now(timezone.utc).isoformat(), pid=process.pid,
                jvm_base=base, jvm_sha256=jvm_sha256(process), sources=SOURCES,
                native_functions=functions, compilation_locked_rva=flag - base if flag else None,
                compilation_locked_value=process.u8(flag) if flag else None,
                flag_referencing_functions=consumers)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, nargs="?")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        code = b"\x80\x3d" + pack("<i", 0x2000 - 0x1000 - 7) + b"\0"
        assert list(byte_flag_references(code, 0x1000, 0x2000)) == [0x1000]
        assert not list(byte_flag_references(code[:-1], 0x1000, 0x2000))
        assert not list(byte_flag_references(code, 0x1000, 0x2001))
        load = b"\x0f\xb6\x05" + pack("<i", -0x107)
        assert list(byte_flag_references(load, 0x1000, 0xf00)) == [0x1000]
        print("self-test passed")
        return
    if args.pid is None or args.output is None:
        parser.error("pid and --output required")
    with Process(args.pid) as process:
        report = probe(process)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for function in report["native_functions"]:
        print(function["name"], function["signature"], hex(function["rva"]), function["pdata_bounds"])
    print("compilation_locked", report["compilation_locked_rva"], report["compilation_locked_value"])
    print("consumer functions", [(hex(function["rva"]), function["pdata_bounds"])
                                 for function in report["flag_referencing_functions"]])


if __name__ == "__main__":
    main()
