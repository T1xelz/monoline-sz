"""Read-only evidence for JVMTI/instrumentation presence; never invokes target code."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import re
import sys
from pathlib import Path
from struct import pack

import capstone

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from sza import Process  # noqa: E402

KEYWORDS = (b"jvmti", b"redefine", b"retransform", b"instrument", b"agent_onload",
            b"agent_onattach", b"virtualmachine", b"getenv", b"ghotspotvm", b"jplis")
# Reserved entries shared by the JDK 9 and JDK 17 function interfaces (one-based).
RESERVED = (1, 67, 105, 113, 117, 118, 119, 141)
SELECTED = {87: "RedefineClasses", 88: "GetVersionNumber", 89: "GetCapabilities",
            140: "GetPotentialCapabilities", 142: "AddCapabilities", 152: "RetransformClasses"}


def in_ranges(value, ranges):
    return any(lo <= value < hi for lo, hi in ranges)


def direct_xrefs(data, base, targets):
    """Candidate rel32 call/jump sites; callers must check instruction boundaries."""
    for match in re.finditer(rb"(?=([\xe8\xe9].{4}))", data, re.S):
        raw = match.group(1)
        at = base + match.start()
        target = at + 5 + int.from_bytes(raw[1:], "little", signed=True)
        if target in targets:
            yield dict(address=at, target=target, kind="call" if raw[0] == 0xe8 else "jump")


def table_candidates(data, base, executable):
    words = memoryview(data[:len(data) - len(data) % 8]).cast("Q")
    result = []
    count = 155
    for start in range(len(words) - count + 1):
        if words[start] or not in_ranges(words[start + 1], executable):
            continue
        if any(words[start + i - 1] for i in RESERVED):
            continue
        if not all(in_ranges(words[start + i - 1], executable) for i in SELECTED):
            continue
        actual = [words[start + i] for i in range(count)]
        pointers = sum(in_ranges(value, executable) for value in actual)
        if pointers >= 140 and all(not value or in_ranges(value, executable) for value in actual):
            result.append(dict(address=hex(base + start * 8), executable_entries=pointers,
                               selected={name: hex(actual[index - 1]) for index, name in SELECTED.items()}))
    return result


def strings(data, base):
    found = []
    for match in re.finditer(rb"[\x20-\x7e]{4,}", data):
        value = match.group()
        if any(word in value.lower() for word in KEYWORDS):
            found.append(dict(address=hex(base + match.start()), encoding="ascii",
                              text=value[:1000].decode("ascii")))
    for match in re.finditer(rb"(?:[\x20-\x7e]\x00){4,}", data):
        value = match.group().decode("utf-16-le")
        if any(word.decode() in value.lower() for word in KEYWORDS):
            found.append(dict(address=hex(base + match.start()), encoding="utf16", text=value[:1000]))
    return found


def probe(pid, follow=()):
    with Process(pid) as process:
        module = process.module("jvm")
        if module is None:
            raise RuntimeError("jvm.dll is not loaded")
        pe = process.pe(module)
        code = [(module.base + s.rva, module.base + s.rva + s.vsize)
                for s in pe.sections if "x" in s.prot]
        exports = pe.exports()
        imports = pe.imports()
        report = dict(created_utc=datetime.now(timezone.utc).isoformat(), pid=pid, image=module.path, base=hex(module.base), size=hex(module.size),
                      sha256=hashlib.sha256(Path(module.path).read_bytes()).hexdigest(),
                      export_count=len(exports), exports=[dict(name=e.name, address=hex(e.addr)) for e in exports],
                      related_imports=[dict(dll=i.dll, name=i.name, value=hex(i.value)) for i in imports
                                       if any(w.decode() in i.name.lower() for w in KEYWORDS)],
                      modules=[dict(name=m.name, base=hex(m.base), path=m.path) for m in process.modules
                               if any(w in m.name.lower() for w in ("instrum", "attach", "jvm", "agent"))],
                      sections=[], strings=[], table_candidates=[], references=[], version_immediates=[])
        blobs = []
        for section in pe.sections:
            if "r" not in section.prot:
                continue
            address = module.base + section.rva
            data, mask = process.read_masked(address, section.vsize)
            blobs.append((section, address, data))
            report["sections"].append(dict(name=section.name, rva=hex(section.rva), size=hex(section.vsize),
                                            protection=section.prot,
                                            unreadable_bytes=mask.count(0) if mask is not None else 0))
            report["strings"].extend(strings(data, address))
            if "x" in section.prot:
                for version in (0x30010000, 0x30010100, 0x30010200, 0x30090000):
                    position = data.find(pack("<I", version))
                    while position >= 0:
                        report["version_immediates"].append(dict(version=hex(version), address=hex(address + position)))
                        position = data.find(pack("<I", version), position + 1)
            if "x" not in section.prot and section.name not in (".pdata", ".rsrc", ".reloc"):
                report["table_candidates"].extend(table_candidates(data, address, code))
        if follow:
            targets = {module.base + int(rva, 0) for rva in follow}
            decoder = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
            report["follow_functions"] = []
            report["direct_xrefs"] = []
            for target in sorted(targets):
                bounds = pe.func_bounds(target)
                body = process.read(target, bounds[1] - target if bounds else 128)
                instructions = []
                for instruction in decoder.disasm(body, target):
                    if bounds is None and instruction.mnemonic == "int3":
                        break
                    instructions.append(dict(address=hex(instruction.address), mnemonic=instruction.mnemonic,
                                             operands=instruction.op_str))
                report["follow_functions"].append(dict(address=hex(target),
                    function=[hex(x) for x in bounds] if bounds else None,
                    instructions=instructions))
            for section, address, data in blobs:
                if "x" not in section.prot:
                    continue
                for ref in direct_xrefs(data, address, targets):
                    bounds = pe.func_bounds(ref["address"])
                    on_boundary = None
                    if bounds and bounds[1] - bounds[0] <= 0x20000:
                        body = process.read(bounds[0], ref["address"] + 5 - bounds[0])
                        on_boundary = any(i.address == ref["address"] for i in decoder.disasm(body, bounds[0]))
                    report["direct_xrefs"].append(dict(address=hex(ref["address"]), target=hex(ref["target"]),
                        kind=ref["kind"], instruction_boundary=on_boundary,
                        function=[hex(x) for x in bounds] if bounds else None))
        anchors = {int(item["address"], 16): item["text"] for item in report["strings"]
                   if item["text"] in ("TraceRedefineClasses", "RedefineClasses_lock", "RedefineClasses",
                                        "appendToClassPathForInstrumentation", "classRedefinedCount",
                                        "JvmtiThreadState_lock", "Classes redefined", "Agent_OnLoad")}
        disassembler = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
        disassembler.detail = True
        report["lock_globals"] = []
        for target, text in list(anchors.items()):
            if not text.endswith("_lock"):
                continue
            for section, address, data in blobs:
                if "x" not in section.prot:
                    continue
                for match in re.finditer(rb"[\x40-\x4f]\x8d[\x05\x0d\x15\x1d\x25\x2d\x35\x3d].{4}", data, re.S):
                    referenced = address + match.start() + 7 + int.from_bytes(match.group()[-4:], "little", signed=True)
                    if referenced != target:
                        continue
                    at = address + match.start()
                    for instruction in disassembler.disasm(data[match.start():match.start() + 64], at):
                        if (instruction.mnemonic == "mov" and len(instruction.operands) >= 2
                                and instruction.operands[0].type == capstone.x86.X86_OP_MEM
                                and instruction.operands[0].mem.base == capstone.x86.X86_REG_RIP):
                            slot = instruction.address + instruction.size + instruction.operands[0].mem.disp
                            value = process.ptr(slot)
                            report["lock_globals"].append(dict(name=text, slot=hex(slot), value=hex(value),
                                                                 inference="first RIP-relative mov destination after lock-name load"))
                            anchors[slot] = "global:" + text
                            break
        rip_pattern = re.compile(rb"[\x40-\x4f][\x8b\x8d\x89][\x05\x0d\x15\x1d\x25\x2d\x35\x3d].{4}", re.S)
        for section, address, data in blobs:
            for target, text in anchors.items():
                pointer = pack("<Q", target)
                position = data.find(pointer)
                while position >= 0:
                    report["references"].append(dict(kind="pointer", address=hex(address + position), target=hex(target), text=text))
                    position = data.find(pointer, position + 1)
            if "x" in section.prot:
                for match in rip_pattern.finditer(data):
                    displacement = int.from_bytes(match.group()[-4:], "little", signed=True)
                    target = address + match.start() + 7 + displacement
                    if target not in anchors:
                        continue
                    at = address + match.start()
                    instruction = next(disassembler.disasm(match.group(), at), None)
                    bounds = pe.func_bounds(at)
                    report["references"].append(dict(kind="rip", address=hex(at), target=hex(target),
                                                      text=anchors[target], function=[hex(x) for x in bounds] if bounds else None,
                                                      instruction=f"{instruction.mnemonic} {instruction.op_str}" if instruction else None))
        report["vm_operation_enum"] = []
        for reference in report["references"]:
            if reference["kind"] != "pointer" or reference["text"] != "RedefineClasses":
                continue
            entry = int(reference["address"], 16)
            for index in range(256):
                first = entry - index * 8
                pointer = process.ptr(first)
                if not module.base <= pointer < module.end or process.cstr(pointer, 64) != "Dummy":
                    continue
                detail = dict(table=hex(first), entry=hex(entry), index=index, getters=[])
                pattern = b"\xb8" + pack("<I", index) + b"\xc3"
                for section, address, data in blobs:
                    if "x" not in section.prot:
                        continue
                    position = data.find(pattern)
                    while position >= 0:
                        getter = address + position
                        getter_detail = dict(address=hex(getter), code=pattern.hex(), pointer_references=[])
                        for _, table_base, table_data in blobs:
                            needle = pack("<Q", getter)
                            offset = table_data.find(needle)
                            while offset >= 0:
                                getter_detail["pointer_references"].append(hex(table_base + offset))
                                offset = table_data.find(needle, offset + 1)
                        detail["getters"].append(getter_detail)
                        position = data.find(pattern, position + 1)
                report["vm_operation_enum"].append(detail)
                break
        return report


def self_test():
    base = 0x100000
    words = [base + 0x100 + 8 * i for i in range(155)]
    for slot in RESERVED:
        words[slot - 1] = 0
    data = pack("<155Q", *words)
    candidates = table_candidates(data, 0x200000, [(base, base + 0x10000)])
    assert len(candidates) == 1
    assert candidates[0]["selected"]["RedefineClasses"] == hex(words[86])
    assert not table_candidates(bytes(155 * 8), 0x200000, [(base, base + 0x10000)])
    assert strings(b"prefix\0RedefineClasses\0", base)[0]["text"] == "RedefineClasses"
    assert strings("InstrumentationImpl".encode("utf-16-le"), base)[0]["encoding"] == "utf16"
    calls = list(direct_xrefs(b"\xe8\x00\x00\x00\x00\xe9\xfb\xff\xff\xff", base, {base + 5}))
    assert [(r["address"], r["kind"]) for r in calls] == [(base, "call"), (base + 5, "jump")]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pid", type=int)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--follow-rva", action="append", default=[], help="read function and rel32 caller sites (hex RVA)")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        print("self-test passed")
    else:
        if args.pid is None or args.out is None:
            parser.error("--pid and --out are required")
        result = probe(args.pid, args.follow_rva)
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(dict(output=str(args.out), strings=len(result["strings"]),
                              candidates=len(result["table_candidates"]), exports=result["export_count"])))
