"""Trace the E629 native wrapper locally; the game is opened read-only.

python -m tools.trace_e629_parser --pid <current-pid> --limit 1000000 --out out/parser-trace.json
"""
import argparse
from collections import deque
import hashlib
import json
from pathlib import Path
import random
import re
import struct
import sys
from zipfile import ZipFile

import capstone
from unicorn import Uc, UcError, UC_ARCH_X86, UC_MODE_64, UC_HOOK_CODE, UC_HOOK_MEM_UNMAPPED, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE
from unicorn import x86_const as X

from szdeob import config
from szdeob.runtime.process import Process, MemError
from szdeob.decoder.restore_class import restore_class
from szdeob.tables import load


ARENA = 0x200000000000


def java_thread(process):
    module = process.module("jvm")
    for teb in process.tebs():
        for slot in range(64):
            try:
                thread = process.ptr(teb + 0x1480 + slot * 8)
                vtable = process.ptr(thread)
                if module.base <= vtable < module.end and process.ptr(thread + 0x378):
                    return teb, thread
            except MemError:
                continue
    raise ValueError("no JavaThread candidate in TEB TLS")


def trace(process, name, encrypted, expected, limit, sweep=False, tags=range(256), probe=False, finish=False,
          cp_index=1):
    if limit <= 0:
        raise ValueError("instruction limit must be positive")
    module = process.module("jvm")
    machine = Uc(UC_ARCH_X86, UC_MODE_64)
    machine.mem_map(ARENA, 0x200000)
    stack = ARENA + 0x100008
    buffer = ARENA + 0x10000
    teb, thread = java_thread(process)
    env = thread + 0x1d8
    machine.mem_write(buffer, encrypted)
    machine.mem_write(ARENA + 0x2000, name.encode("utf-8") + b"\0")
    machine.mem_write(stack, struct.pack("<Q", ARENA))
    machine.mem_write(stack + 0x28, struct.pack("<Q", len(encrypted)))
    machine.mem_write(stack + 0x40, struct.pack("<Q", thread))
    for register, value in ((X.UC_X86_REG_RCX, env), (X.UC_X86_REG_RDX, ARENA + 0x2000),
                            (X.UC_X86_REG_R8, 0), (X.UC_X86_REG_R9, buffer),
                            (X.UC_X86_REG_RSP, stack)):
        machine.reg_write(register, value)
    machine.reg_write(X.UC_X86_REG_GS_BASE, teb)
    disassembler = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
    recent = deque(maxlen=800)
    calls, failures = [], []
    count = 0
    matched = False
    readers, input_reads, visited = [], [], set()
    pending = {}
    checkpoint = None
    sweeping = False
    sweep_events = []
    sweep_writes = []
    sweep_count = 0
    operand_values = None
    operand_index = 0
    strings = []
    diagnostics = []
    cp_occurrence = 0
    crt = {}
    for module_name in ("VCRUNTIME140", "ucrtbase", "msvcrt"):
        if process.module(module_name):
            for export in process.pe(module_name).exports():
                if export.name in ("memmove", "memcpy", "memset", "strlen", "strnlen"):
                    crt[export.addr] = export.name

    def populate(uc, access, address, size, value, context):
        try:
            for page in range(address & ~4095, ((address + size - 1) & ~4095) + 4096, 4096):
                try:
                    uc.mem_read(page, 4096)
                except UcError:
                    data = process.read(page, 4096)
                    uc.mem_map(page, 4096)
                    uc.mem_write(page, data)
            return True
        except (MemError, UcError) as error:
            failures.append(dict(address=hex(address), access=access, error=str(error)))
            return False

    def instruction(uc, address, size, context):
        nonlocal count, matched, checkpoint, sweep_count, operand_index, cp_occurrence
        count += 1
        visited.add(address)
        if sweeping:
            sweep_count += 1
            if address in pending:
                event = pending.pop(address)
                if (operand_values is not None and event["reader_rva"] != "0x1510900"
                        and address != module.base + 0x13f6ded and operand_index < len(operand_values)):
                    mask = 255 if event["reader_rva"] == "0x156ed10" else 65535
                    uc.reg_write(X.UC_X86_REG_RAX, operand_values[operand_index] & mask)
                    operand_index += 1
                event["result"] = hex(uc.reg_read(X.UC_X86_REG_RAX))
                sweep_events.append(event)
            if address == ARENA or (not finish and address == module.base + 0x13f6ded and sweep_count > 1):
                uc.emu_stop()
                return
        elif sweep and address == module.base + 0x13f6ded and checkpoint is None:
            cp_occurrence += 1
            if cp_occurrence == cp_index:
                checkpoint = uc.context_save()
                uc.emu_stop()
                return
        if address in pending:
            pending.pop(address)["result"] = hex(uc.reg_read(X.UC_X86_REG_RAX))
        if address in (module.base + 0x1510900, module.base + 0x156ed10,
                       module.base + 0x156ed50, module.base + 0x156edc0) and len(readers) < 160:
            pointer = uc.reg_read(X.UC_X86_REG_RCX)
            try:
                raw = bytes(uc.mem_read(pointer, 32))
                cursor = struct.unpack_from("<Q", raw, 24)[0]
                if not matched and bytes(uc.mem_read(cursor - 2, len(expected))) == expected:
                    matched = True
                stack_pointer = uc.reg_read(X.UC_X86_REG_RSP)
                caller = struct.unpack("<Q", uc.mem_read(stack_pointer, 8))[0]
                readers.append(dict(reader_rva=hex(address - module.base), context=hex(pointer), raw=raw.hex(), cursor=hex(cursor),
                                    data=bytes(uc.mem_read(cursor, 16)).hex(),
                                    caller_rva=hex(caller - module.base)))
                pending[caller] = readers[-1]
            except UcError:
                pass
        if address in crt:
            operation = crt[address]
            destination = uc.reg_read(X.UC_X86_REG_RCX)
            source = uc.reg_read(X.UC_X86_REG_RDX)
            length = uc.reg_read(X.UC_X86_REG_R8)
            if operation in ("memmove", "memcpy"):
                try:
                    data = bytes(uc.mem_read(source, length))
                except UcError:
                    populate(uc, 0, source, length, 0, None)
                    data = bytes(uc.mem_read(source, length))
                try:
                    uc.mem_read(destination, length)
                except UcError:
                    populate(uc, 0, destination, length, 0, None)
                uc.mem_write(destination, data)
                result = destination
            elif operation == "memset":
                try:
                    uc.mem_read(destination, length)
                except UcError:
                    populate(uc, 0, destination, length, 0, None)
                uc.mem_write(destination, bytes([source & 255]) * length)
                result = destination
            else:
                maximum = min(source, 1 << 20) if operation == "strnlen" else 1 << 20
                result = 0
                while result < maximum:
                    pointer = destination + result
                    length = min(4096 - pointer % 4096, maximum - result)
                    try:
                        data = bytes(uc.mem_read(pointer, length))
                    except UcError:
                        populate(uc, 0, pointer, length, 0, None)
                        data = bytes(uc.mem_read(pointer, length))
                    end = data.find(b"\0")
                    if end >= 0:
                        text = data[:min(end, 256)].decode("utf-8", "replace")
                        if len(strings) < 40:
                            strings.append(dict(operation=operation, address=hex(destination),
                                                value=text))
                        if sweeping and finish and text == "java/lang/ClassFormatError":
                            for candidate in re.findall(rb"[\x20-\x7e]{8,}", bytes(uc.mem_read(ARENA, 0x200000))):
                                if any(word in candidate.lower() for word in (b"constant", b"method", b"bootstrap", b"signature", b"handle")):
                                    diagnostics.append(candidate[:512].decode("ascii"))
                            uc.emu_stop()
                        result += end
                        break
                    result += length
                else:
                    if maximum == 1 << 20:
                        raise ValueError("unterminated emulated CRT string exceeds trace bound")
            pointer = uc.reg_read(X.UC_X86_REG_RSP)
            uc.reg_write(X.UC_X86_REG_RAX, result)
            uc.reg_write(X.UC_X86_REG_RIP, struct.unpack("<Q", uc.mem_read(pointer, 8))[0])
            uc.reg_write(X.UC_X86_REG_RSP, pointer + 8)
            return
        decoded = next(disassembler.disasm(bytes(uc.mem_read(address, size)), address), None)
        if decoded:
            item = dict(address=hex(address), rva=hex(address - module.base),
                        instruction=f"{decoded.mnemonic} {decoded.op_str}")
            recent.append(item)
            if decoded.mnemonic == "call":
                calls.append(item)
        if address == ARENA:
            uc.emu_stop()

    machine.hook_add(UC_HOOK_MEM_UNMAPPED, populate)
    machine.hook_add(UC_HOOK_CODE, instruction)
    def input_read(uc, access, address, size, value, context):
        if len(input_reads) < 100:
            input_reads.append(dict(rip=hex(uc.reg_read(X.UC_X86_REG_RIP)),
                                    offset=address - buffer, size=size))
    machine.hook_add(UC_HOOK_MEM_READ, input_read, begin=buffer, end=buffer + len(encrypted) - 1)
    def pool_write(uc, access, address, size, value, context):
        rip = uc.reg_read(X.UC_X86_REG_RIP) - module.base
        if (sweeping and 0x13f0000 <= rip < 0x1450000
                and not ARENA <= address < ARENA + 0x200000 and len(sweep_writes) < 100):
            sweep_writes.append(dict(address=hex(address), size=size, value=hex(value), rva=hex(rip)))
    machine.hook_add(UC_HOOK_MEM_WRITE, pool_write)
    error = None
    try:
        machine.emu_start(module.base + 0x1de3890, ARENA, count=limit)
    except UcError as caught:
        error = str(caught)
    sweep_results = []
    if checkpoint is not None:
        snapshot = [(start, end - start + 1, bytes(machine.mem_read(start, end - start + 1)))
                    for start, end, _ in machine.mem_regions()]
        sweeping = True
        probes = [(0, 0), (1, 0), (0, 1), (65535, 0), (0x1234, 0),
                  (0x8000, 0), (0, 65535), (0, 0x1234), (0, 0x8000)] if probe else [None]
        if probe:
            probes += [(1 << bit, 0) for bit in range(16)]
            probes += [(0, 1 << bit) for bit in range(16)]
            generator = random.Random(0xe629)
            probes += [(generator.randrange(65536), generator.randrange(65536)) for _ in range(16)]
        for tag, operands in ((tag, operands) for tag in tags for operands in probes):
            for start, end, _ in list(machine.mem_regions()):
                machine.mem_unmap(start, end - start + 1)
            for start, size, data in snapshot:
                machine.mem_map(start, size)
                machine.mem_write(start, data)
            machine.context_restore(checkpoint)
            machine.reg_write(X.UC_X86_REG_RAX, tag)
            pending.clear()
            readers.clear()
            sweep_events.clear()
            sweep_writes.clear()
            strings.clear()
            diagnostics.clear()
            sweep_count = 0
            operand_values = operands
            operand_index = 0
            # The checkpoint address itself must execute once before stopping there again.
            machine.emu_start(module.base + 0x13f6ded, ARENA, count=1)
            caught_error = None
            try:
                machine.emu_start(machine.reg_read(X.UC_X86_REG_RIP), ARENA, count=limit if finish else 10000)
            except UcError as caught:
                caught_error = str(caught)
            sweep_results.append(dict(tag=tag, operands=operands, instructions=sweep_count, error=caught_error,
                                      rip=hex(machine.reg_read(X.UC_X86_REG_RIP)),
                                      readers=list(sweep_events), writes=list(sweep_writes), strings=list(strings),
                                      diagnostics=list(diagnostics)))
    return dict(instructions=count, stream_matches=matched, thread=hex(thread), teb=hex(teb), error=error,
                wrapper_returned=checkpoint is None and machine.reg_read(X.UC_X86_REG_RIP) == ARENA,
                cp_checkpoint_reached=checkpoint is not None,
                input_buffer_prefix=bytes(machine.mem_read(buffer, min(32, len(encrypted)))).hex(),
                readers=readers, input_reads=input_reads,
                sweep=sweep_results,
                unique_instructions=len(visited),
                failures=failures, calls=calls[-100:], recent=list(recent),
                registers={name: hex(machine.reg_read(getattr(X, "UC_X86_REG_" + name)))
                           for name in ("RIP", "RAX", "RBX", "RCX", "RDX", "RDI", "RSI", "R8", "R9", "RSP")})


def save_report(path, report):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(report, indent=2), encoding="utf-8")
    temporary.replace(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pid", type=int, required=True)
    parser.add_argument("--entry", help="binary class name; defaults to smallest archive record")
    parser.add_argument("--limit", type=int, default=100000)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--sweep", action="store_true", help="sweep first CP tag in local snapshots")
    parser.add_argument("--tags", help="comma-separated hexadecimal tags for a focused sweep")
    parser.add_argument("--probe", action="store_true", help="override scalar operands to measure transforms")
    parser.add_argument("--finish", action="store_true", help="continue a tag trial past CP to parser return")
    parser.add_argument("--cp-index", type=int, default=1, help="CP tag occurrence used as local checkpoint")
    args = parser.parse_args()
    report = dict(status="starting", pid=args.pid, command=[sys.executable, *sys.argv],
                  tool_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest())
    save_report(args.out, report)
    try:
        if args.limit <= 0:
            raise ValueError("instruction limit must be positive")
        tags = [int(tag, 16) for tag in args.tags.split(",")] if args.tags else range(256)
        if any(not 0 <= tag <= 255 for tag in tags):
            raise ValueError("tags must be bytes")
        if args.cp_index < 1:
            raise ValueError("CP index must be positive")
        tables = load()
        decoder = tables.decoder()
        with ZipFile(config.ARCHIVE) as archive:
            entry = decoder.entry_name(args.entry) if args.entry else min(
                (item for item in archive.infolist() if len(item.filename) == 32 and item.file_size),
                key=lambda item: item.file_size).filename
            encrypted = archive.read(entry)
            record = decoder.read_record(archive, entry)
            name = restore_class(record, decoder._stream_table, entry, decoder.entry_name,
                                 tables.substitutions, tables.hierarchy)[0]
            expected = record.stream
        report.update(name=name, entry=entry, stream_prefix=expected[:16].hex(),
                      input_sha256=hashlib.sha256(encrypted).hexdigest())
        with Process(args.pid) as process:
            module = process.module("jvm")
            digest = hashlib.sha256(Path(module.path).read_bytes()).hexdigest()
            report.update(jvm_sha256=digest, base=hex(module.base))
            if digest != config.SUPPORTED_JVM_SHA256:
                raise ValueError(f"unsupported JVM: {digest}")
            report.update(trace(process, name, encrypted, expected, args.limit, args.sweep, tags,
                                args.probe, args.finish, args.cp_index))
        report["status"] = "failed" if report["error"] else "completed"
    except Exception as error:
        report.update(status="failed", error=f"{type(error).__name__}: {error}")
        save_report(args.out, report)
        raise
    save_report(args.out, report)
    print(json.dumps({key: report[key] for key in ("instructions", "stream_matches", "error", "registers")}))


if __name__ == "__main__":
    main()
