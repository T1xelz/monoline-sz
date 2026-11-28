"""Inspect live JNI slot pointers read-only; never call their targets."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys


def known_invalid(slot, preceding):
    if slot == 23 and preceding.endswith(bytes.fromhex("4889f1")):
        return "DeleteLocalRef points one byte into mov rcx,rsi (48 89 f1)"
    if slot == 208 and preceding.endswith(bytes.fromhex("66440f7f5c2460")):
        return "SetByteArrayRegion points five bytes into movdqa [rsp+0x60],xmm11"
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", nargs="?", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--self-check", action="store_true")
    args = parser.parse_args()
    if args.self_check:
        assert known_invalid(23, bytes.fromhex("4889f1"))
        assert known_invalid(208, bytes.fromhex("66440f7f5c2460"))
        assert known_invalid(23, bytes.fromhex("4889f0")) is None
        assert known_invalid(171, bytes.fromhex("4889f1")) is None
        print("PASS known instruction-interior signatures")
        return 0
    if not args.log:
        parser.error("log is required unless --self-check is supplied")
    text = args.log.read_text()
    match = re.search(r"probe PID=(\d+)", text)
    if not match:
        parser.error("log has no probe PID")
    slots = {int(slot): int(address, 16) for slot, address in re.findall(
        r"slot=(\d+) address=0x([0-9a-fA-F]+)", text)}
    if set(slots) != {23, 171, 176, 200, 208, 228}:
        parser.error("log must contain all six slot pointers")
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "class-repairing"))
    import capstone
    from szdeob import config
    from szdeob.runtime.process import Process
    result = dict(pid=int(match[1]), slots=[], status="unverified")
    with Process(result["pid"]) as process:
        if Path(process.path).name.lower() != "stalzonew.exe":
            raise ValueError("logged PID is no longer stalzonew.exe")
        module = process.module("jvm")
        result["jvm_sha256"] = hashlib.sha256(Path(module.path).read_bytes()).hexdigest()
        if result["jvm_sha256"] != config.SUPPORTED_JVM_SHA256:
            raise ValueError("current jvm.dll hash is unsupported; no slot decoding attempted")
        result["jvm_base"] = hex(module.base)
        disassembler = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
        for slot, address in sorted(slots.items()):
            if not module.base <= address < module.end:
                raise ValueError("slot address is outside current jvm.dll; stale log")
            anchor = address - (1 if slot == 23 else 5 if slot == 208 else 0)
            data = process.read(anchor, 32)
            evidence = known_invalid(slot, data[:3 if slot == 23 else 7])
            result["slots"].append(dict(
                slot=slot, address=hex(address), rva=hex(address - module.base),
                decode_start=hex(anchor), bytes=data.hex(), invalid=evidence,
                instructions=[f"{instruction.address:#x}: {instruction.mnemonic} {instruction.op_str}"
                              for instruction in disassembler.disasm(data, anchor)],
            ))
    if any(item["invalid"] for item in result["slots"]):
        result["status"] = "FAIL_instruction_interior"
    serialized = json.dumps(result, indent=2)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(serialized + "\n", encoding="utf-8")
    print(serialized)
    return 2 if result["status"].startswith("FAIL") else 0


if __name__ == "__main__":
    raise SystemExit(main())
