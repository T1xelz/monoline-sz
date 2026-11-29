"""Read-only check whether VM_RedefineClasses/RetransformClasses are compiled
into the live jvm.dll: locate the operation vtable via its type() getter, show
whether doit() is a real body, and find the constructor site(s) in code.

No writes to the target. Follows code, not just surviving strings.
"""
import argparse
import json
from datetime import datetime, timezone
from pathlib import Path
from struct import pack, unpack_from

from . import Process
from .deopt_probe import function_listing, occurrences, operation_type
from .jvm_layout import jvm_sha256

TARGETS = ("RedefineClasses", "RetransformClasses")


def operation_names(process, data_blobs):
    """VM operations name table, anchored on the first entry "Dummy".

    Name strings live in .rdata but the pointer table lives in .data, so the
    string and its pointer are searched across every data blob.
    """
    for str_start, str_blob in data_blobs:
        for off in occurrences(str_blob, b"Dummy\0"):
            dummy = str_start + off
            for tbl_start, tbl_blob in data_blobs:
                for slot in occurrences(tbl_blob, pack("<Q", dummy)):
                    if slot & 7:
                        continue
                    names, at = [], slot
                    while at + 8 <= len(tbl_blob):
                        pointer = unpack_from("<Q", tbl_blob, at)[0]
                        name = process.cstr(pointer, 64) if pointer else ""
                        if not name or not name.replace("_", "").replace("$", "").isalnum():
                            break
                        names.append(name)
                        at += 8
                    if "RedefineClasses" in names and len(names) > 20:
                        return tbl_start + slot, names
    return None, []


def rip_lea_refs(data, start, target):
    """Offsets of `lea r64, [rip+disp]` (REX.W / REX.WR) pointing at target."""
    for prefix in (0x48, 0x4c):
        for reg in range(8):
            for off in occurrences(data, bytes((prefix, 0x8d, reg * 8 + 5))):
                if off + 7 > len(data):
                    continue
                disp = unpack_from("<i", data, off + 3)[0]
                if start + off + 7 + disp == target:
                    yield start + off


def stub(listing):
    """A near-empty body: a getter/return, not a real doit()."""
    body = listing["listing"]
    return len(body) <= 4 and all(item["mnemonic"] in
                                  ("mov", "xor", "lea", "ret", "nop", "push", "pop")
                                  for item in body)


def probe(process):
    module = process.module("jvm")
    if module is None:
        raise RuntimeError("jvm.dll is not loaded")
    base = module.base
    sections = process.pe(module).sections
    executable = [(base + s.rva, base + s.rva + s.vsize)
                  for s in sections if s.chars & 0x20000000]
    data_blobs = [(base + s.rva, process.read(base + s.rva, s.vsize))
                  for s in sections if s.name in (".rdata", ".data")]
    table, names = operation_names(process, data_blobs)
    table_rva = table - base if table else None
    operations = []
    for target in TARGETS:
        if target not in names:
            operations.append(dict(operation=target, present=False, reason="not in VM op name table"))
            continue
        index = names.index(target)
        getter_pattern = b"\xb8" + pack("<I", index) + b"\xc3"  # mov eax, index; ret
        getters = []
        for lo, hi in executable:
            body = process.read(lo, hi - lo)
            getters += [lo + off for off in occurrences(body, getter_pattern)]
        vtables = []
        for getter in getters:
            for start, blob in data_blobs:
                for at in occurrences(blob, pack("<Q", getter)):
                    if at & 7 or at < 5 * 8:
                        continue
                    vtable = start + at - 5 * 8
                    slots = list(process.unpack(vtable, "<12Q"))
                    if operation_type(slots, executable, process.read) != index:
                        continue
                    listings = [function_listing(process, module, slot) for slot in slots]
                    sizes = [None if item["pdata_bounds"] is None
                             else item["pdata_bounds"][1] - item["pdata_bounds"][0]
                             for item in listings]
                    constructors = []
                    for lo, hi in executable:
                        code = process.read(lo, hi - lo)
                        for off in rip_lea_refs(code, lo, vtable):
                            constructors.append(function_listing(process, module, lo + off))
                    vtables.append(dict(
                        vtable_rva=vtable - base, type_getter_rva=getter - base,
                        slot_sizes=sizes,
                        non_stub_slots=[i for i, item in enumerate(listings) if not stub(item)],
                        slots=listings, constructor_sites=constructors))
        operations.append(dict(operation=target, present=bool(vtables),
                               type_index=index, vtables=vtables))
    return dict(created_utc=datetime.now(timezone.utc).isoformat(), pid=process.pid,
                jvm_base=base, jvm_sha256=jvm_sha256(process),
                op_name_table_rva=table_rva, op_name_count=len(names),
                operations=operations)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, nargs="?")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        code = b"\x48\x8d\x05" + pack("<i", 0x3000 - 0x1000 - 7)
        assert list(rip_lea_refs(code, 0x1000, 0x3000)) == [0x1000]
        assert not list(rip_lea_refs(code, 0x1000, 0x3001))
        rcode = b"\x4c\x8d\x3d" + pack("<i", 0x100 - 0x2000 - 7)
        assert list(rip_lea_refs(rcode, 0x2000, 0x100)) == [0x2000]
        assert stub(dict(listing=[dict(mnemonic="xor"), dict(mnemonic="ret")]))
        assert not stub(dict(listing=[dict(mnemonic="call")] * 6))
        print("self-test passed")
        return
    if args.pid is None or args.output is None:
        parser.error("pid and --output are required")
    with Process(args.pid) as process:
        with process.snapshot():
            report = probe(process)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print("op name table rva", hex(report["op_name_table_rva"] or 0),
          "count", report["op_name_count"])
    for operation in report["operations"]:
        print(operation["operation"], "present" if operation["present"] else "ABSENT",
              "index", operation.get("type_index"))
        for vtable in operation.get("vtables", []):
            print("  vtable", hex(vtable["vtable_rva"]),
                  "getter", hex(vtable["type_getter_rva"]),
                  "non-stub slots", vtable["non_stub_slots"],
                  "sizes", vtable["slot_sizes"],
                  "ctor sites", [hex(c["rva"]) for c in vtable["constructor_sites"]])


if __name__ == "__main__":
    main()
