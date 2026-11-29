"""Read-only live JavaVM/GetEnv discovery and isolated Unicorn execution traces.

Run from jvm-tools: .venv/Scripts/python.exe -m sza.getenv_probe PID --output ../out/getenv-probe.json
"""
import argparse
import json
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path
from struct import pack, unpack_from

from capstone import Cs, CS_ARCH_X86, CS_MODE_64
from unicorn import Uc, UcError, UC_ARCH_X86, UC_MODE_64, UC_HOOK_CODE, UC_HOOK_MEM_UNMAPPED
from unicorn import x86_const as X

from szdeob.runtime.process import Process
from .jvm_layout import _Memory, jvm_sha256

_ARENA = 0x100000000000
_RETURN = _ARENA + 0xf000


def invoke_candidates(data, start, executable):
    """JNIInvokeInterface: three nulls, five executable pointers, then no function."""
    for offset in range(0, len(data) - 72 + 1, 8):
        words = unpack_from("<9Q", data, offset)
        if not any(words[:3]) and all(executable(value) for value in words[3:8]) and not executable(words[8]):
            yield start + offset


def emulate_get_env(memory, entry, table, teb, version, *, trace=False, limit=200_000):
    """All target pages are copied; every emulated write stays in this machine."""
    machine = Uc(UC_ARCH_X86, UC_MODE_64)
    machine.mem_map(_ARENA, 0x10000)
    machine.mem_write(_ARENA, pack("<Q", table))
    machine.mem_write(_ARENA + 0x8008, pack("<Q", _RETURN))
    for register, value in ((X.UC_X86_REG_RSP, _ARENA + 0x8008),
                            (X.UC_X86_REG_RCX, _ARENA), (X.UC_X86_REG_RDX, _ARENA + 0x100),
                            (X.UC_X86_REG_R8, version), (X.UC_X86_REG_GS_BASE, teb)):
        machine.reg_write(register, value)

    def populate(uc, access, address, size, value, context):
        for page in range(address & ~0xfff, ((address + size - 1) & ~0xfff) + 1, 0x1000):
            data = memory.try_read(page, 0x1000)
            if data is None:
                return False
            uc.mem_map(page, 0x1000)
            uc.mem_write(page, data)
        return True

    machine.hook_add(UC_HOOK_MEM_UNMAPPED, populate)
    path, calls = [], []
    decoder = Cs(CS_ARCH_X86, CS_MODE_64)
    decoded = {}
    pending = [None]

    def code(uc, address, size, context):
        if pending[0] is not None:
            calls.append(dict(target=address, rcx=pending[0]))
            pending[0] = None
        instruction = decoded.get(address)
        if instruction is None:
            item = next(decoder.disasm(bytes(uc.mem_read(address, size)), address, count=1), None)
            if item is None:
                return
            instruction = dict(address=address, mnemonic=item.mnemonic, operands=item.op_str)
            decoded[address] = instruction
        path.append(instruction)
        if instruction["mnemonic"] == "call":
            pending[0] = uc.reg_read(X.UC_X86_REG_RCX)

    if trace:
        machine.hook_add(UC_HOOK_CODE, code)
    error = None
    try:
        machine.emu_start(entry, _RETURN, count=limit)
    except UcError as failure:
        error = str(failure)
    returned = machine.reg_read(X.UC_X86_REG_RIP) == _RETURN
    rc = machine.reg_read(X.UC_X86_REG_RAX) & 0xffffffff
    if rc & 0x80000000:
        rc -= 1 << 32
    return dict(teb=teb, version=version, returned=returned, rc=rc,
                env=unpack_from("<Q", bytes(machine.mem_read(_ARENA + 0x100, 8)))[0],
                rip=machine.reg_read(X.UC_X86_REG_RIP), error=error, trace=path, calls=calls)


def candidate_runs(memory, candidates, data, data_start, teb):
    """Test every invoke-shaped table, including unproven C++ vtable lookalikes."""
    results = []
    for table in candidates:
        entry = memory.ptr(table + 6 * 8)
        refs = [data_start + offset for offset in range(0, len(data) - 7, 8)
                if unpack_from("<Q", data, offset)[0] == table]
        runs = [emulate_get_env(memory, entry, table, teb, version, trace=True, limit=20_000)
                for version in (0x90000, 0x30010200, 0x30090000)]
        results.append(dict(invoke_table=table, get_env=entry, data_references=refs,
                            instruction_limit=20_000, runs=runs))
    return results


def probe(process):
    module = process.module("jvm")
    if module is None:
        raise RuntimeError("jvm.dll is not loaded")
    memory = _Memory(process)
    sections = {section.name: section for section in process.pe(module).sections}
    code = [(module.base + section.rva, module.base + section.rva + section.vsize)
            for section in sections.values() if section.chars & 0x20000000]

    def executable(address):
        return any(lo <= address < hi for lo, hi in code)

    rdata = sections[".rdata"]
    rlo, rhi = module.base + rdata.rva, module.base + rdata.rva + rdata.vsize
    tebs = list(process.tebs())
    votes = Counter()
    threads = {}
    for teb in tebs:
        for slot in range(64):
            raw = memory.try_read(teb + 0x1480 + slot * 8, 8)
            thread = unpack_from("<Q", raw)[0] if raw else 0
            vtable = memory.try_read(thread, 8) if thread and not thread & 7 else None
            if vtable and rlo <= unpack_from("<Q", vtable)[0] < rhi:
                votes[slot] += 1
                threads[(teb, slot)] = thread
    if not votes or votes.most_common(1)[0][1] < 2:
        raise RuntimeError("No TLS slot holds HotSpot Thread objects")
    tls_slot = votes.most_common(1)[0][0]
    java_threads = [(teb, thread) for (teb, slot), thread in threads.items() if slot == tls_slot]
    data = process.read(rlo, rdata.vsize)
    candidates = list(invoke_candidates(data, rlo, executable))
    for table in candidates:
        entry = memory.ptr(table + 6 * 8)
        for teb, thread in java_threads[:16]:
            result = emulate_get_env(memory, entry, table, teb, 0x90000)
            if not result["returned"] or result["rc"] or not thread < result["env"] < thread + 0x1000:
                continue
            functions = memory.try_read(result["env"], 8)
            if not functions:
                continue
            native_table = memory.try_read(unpack_from("<Q", functions)[0], 234 * 8)
            if not native_table or not all(executable(value) for value in unpack_from("<234Q", native_table)[4:]):
                continue
            invalid = emulate_get_env(memory, entry, table, teb, 0x12345)
            if not invalid["returned"] or invalid["rc"] != -3:
                continue
            section = sections[".data"]
            dlo = module.base + section.rva
            words = process.read(dlo, section.vsize)
            main_vm = next((dlo + offset for offset in range(0, len(words) - 7, 8)
                            if unpack_from("<Q", words, offset)[0] == table), None)
            versions = (0x90000, 0x10008, 0x30010000, 0x30010100, 0x30010200,
                        0x30090000, 0x12345)
            attached = []
            for other_teb, _ in java_threads:
                check = emulate_get_env(memory, entry, table, other_teb, 0x90000)
                if check["returned"] and check["rc"] == 0:
                    attached.append(other_teb)
                    if len(attached) == 3:
                        break
            runs = [emulate_get_env(memory, entry, table, other_teb, version, trace=True)
                    for other_teb in attached for version in versions]
            listing = [dict(address=item.address, rva=item.address - module.base,
                            mnemonic=item.mnemonic, operands=item.op_str)
                       for item in Cs(CS_ARCH_X86, CS_MODE_64).disasm(memory.read(entry, 0x200), entry)]
            alternatives = candidate_runs(memory, candidates, words, dlo, teb)
            return dict(created_utc=datetime.now(timezone.utc).isoformat(), pid=process.pid,
                        jvm_sha256=jvm_sha256(process), jvm_base=module.base,
                        invoke_table=table, main_vm=main_vm, get_env=entry, tls_slot=tls_slot,
                        env_offset=result["env"] - thread, candidate_count=len(candidates),
                        get_env_disassembly=listing, candidate_results=alternatives, runs=runs)
    raise RuntimeError(f"No JavaVM GetEnv passed invariants ({len(candidates)} candidate tables)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    with Process(args.pid) as process:
        report = probe(process)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({key: value for key, value in report.items()
                      if key not in ("runs", "get_env_disassembly", "candidate_results")}, indent=2))
    for run in report["runs"]:
        print(f"TEB {run['teb']:#x} version {run['version']:#x}: rc={run['rc']} "
              f"returned={run['returned']} env={run['env']:#x} instructions={len(run['trace'])}")


if __name__ == "__main__":
    main()
