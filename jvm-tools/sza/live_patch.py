"""Live in-memory patch of a loaded method's (protected) bytecode.

Pipeline: locate the method's ConstMethod bytecode in the running JVM, encode a
new standard JVM body into the client's protected form (szdeob.encoder), pad to
the original byte length with width-1 fillers, and (only with --apply) write it
with a backup of the original bytes. dry-run writes nothing.

The protected transform is the one szdeob already knows (see
jvm-native/docs/live-edit-investigation.md). Field/invoke operands carry a
transformed index into the live pool, so this minimal tool supports only bodies
without constant-pool references (e.g. const-return): exactly what a first,
reversible behaviour change needs.
"""
import argparse
import ctypes as C
import json
from datetime import datetime, timezone
from pathlib import Path

from . import Process
from .java_runtime import JavaRuntime
from szdeob.decoder.restore_class import translate_code
from szdeob.encoder import _encode_simple_bytecode
from szdeob.runtime import winapi as w

def encode_body(standard_body, original):
    """(protected_patch, decoded_core) replacing the head of `original` with a
    no-CP standard body. The original tail is kept: it is dead after the new
    body's return, so no filler bytes are introduced and length is preserved.
    `_encode_simple_bytecode` self-validates the core via `translate_code`.
    """
    core, _ = _encode_simple_bytecode(bytes(standard_body))
    core = bytes(core)
    if len(core) > len(original):
        raise ValueError(f"encoded body {len(core)}B exceeds method length {len(original)}B")
    decoded_core = bytes(translate_code(core, [(0, None)])[0])  # ends in terminal, validates
    patch = core + bytes(original)[len(core):]
    return patch, decoded_core


def locate(rt, cname, name, descriptor):
    process = rt.process
    klass = rt.by_name[cname]
    target = next(m for m in rt.declared_methods(klass)
                  if m.name == name and m.descriptor == descriptor)
    address = klass.address
    count = process.u32(address + 0x130)
    vtable = process.ptr(address)
    array = rt._emulate(address, process.ptr(vtable + 21 * 8), rt.base + 0x1cd3a7d)
    for method in process.unpack(array + 8, f"<{count}Q"):
        const_method = process.ptr(method + 0x28)
        bytecode = const_method + 0x48
        if process.read(bytecode, len(target.runtime_code)) == target.runtime_code:
            return dict(method=method, const_method=const_method, bytecode=bytecode,
                        length=len(target.runtime_code), protected=target.runtime_code,
                        name=name + descriptor)
    raise LookupError(f"{cname}.{name}{descriptor} address not found")


PROCESS_VM_WRITE = 0x0020
PROCESS_VM_OPERATION = 0x0008
PAGE_READWRITE = 0x04


def _write_api():
    """kernel32 WriteProcessMemory/VirtualProtectEx with 64-bit-safe argtypes."""
    k32 = w.k32
    k32.WriteProcessMemory.argtypes = [C.c_void_p, C.c_void_p, C.c_char_p,
                                       C.c_size_t, C.POINTER(C.c_size_t)]
    k32.WriteProcessMemory.restype = C.c_bool
    k32.VirtualProtectEx.argtypes = [C.c_void_p, C.c_void_p, C.c_size_t,
                                     w.W.DWORD, C.POINTER(w.W.DWORD)]
    k32.VirtualProtectEx.restype = C.c_bool
    return k32


def write_memory(pid, address, data):
    """Write to another process; returns bytes written. Needs VM_WRITE|OPERATION."""
    k32 = _write_api()
    w.enable_debug_privilege()
    handle = k32.OpenProcess(PROCESS_VM_WRITE | PROCESS_VM_OPERATION
                             | w.PROCESS_QUERY_INFORMATION, False, pid)
    if not handle:
        raise C.WinError(C.get_last_error())
    try:
        old = w.W.DWORD(0)
        if not k32.VirtualProtectEx(handle, address, len(data), PAGE_READWRITE, C.byref(old)):
            raise C.WinError(C.get_last_error())
        n = C.c_size_t(0)
        ok = k32.WriteProcessMemory(handle, address, data, len(data), C.byref(n))
        restore = w.W.DWORD(0)
        k32.VirtualProtectEx(handle, address, len(data), old.value, C.byref(restore))
        if not ok or n.value != len(data):
            raise C.WinError(C.get_last_error())
        return n.value
    finally:
        k32.CloseHandle(handle)


# Standard bodies with no constant-pool references, keyed by return descriptor.
CONST_RETURN = {"F": {0.0: b"\x0b\xae", 1.0: b"\x0c\xae", 2.0: b"\x0d\xae"},
                "I": {-1: b"\x02\xac", 0: b"\x03\xac", 1: b"\x04\xac", 2: b"\x05\xac"},
                "Z": {0: b"\x03\xac", 1: b"\x04\xac"}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, nargs="?")
    parser.add_argument("--class", dest="cname")
    parser.add_argument("--method")       # name
    parser.add_argument("--descriptor")
    parser.add_argument("--return-const", type=float)  # constant to return
    parser.add_argument("--apply", action="store_true", help="WRITE to the live process")
    parser.add_argument("--backup", type=Path, help="where to save original bytes (json)")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        original = bytes.fromhex("6d6d388103003881030044827ef7") + bytes(50)  # Vector3f.length()F shape
        patch, decoded = encode_body(b"\x0d\xae", original)  # fconst_2; freturn
        assert len(patch) == len(original) and decoded == b"\x0d\xae", (patch.hex(), decoded.hex())
        assert patch[len(_encode_simple_bytecode(b"\x0d\xae")[0]):] == original[len(_encode_simple_bytecode(b"\x0d\xae")[0]):]
        patch, decoded = encode_body(b"\x03\xac", bytes(10))  # iconst_0; ireturn
        assert len(patch) == 10 and decoded == b"\x03\xac"
        try:
            encode_body(b"\x0d\xae", b"\x00")
        except ValueError:
            pass
        else:
            raise AssertionError("expected overflow error")
        print("self-test passed")
        return
    if args.pid is None or not args.cname:
        parser.error("pid, --class, --method, --descriptor required")
    ret = args.descriptor.split(")")[1]
    body = CONST_RETURN.get(ret, {}).get(args.return_const if ret != "F" else float(args.return_const))
    if body is None:
        parser.error(f"no no-CP const body for return {ret!r} value {args.return_const}")
    with Process(args.pid) as process:
        rt = JavaRuntime(process)
        found = locate(rt, args.cname, args.method, args.descriptor)
        patch, decoded = encode_body(body, found["protected"])
        report = dict(created_utc=datetime.now(timezone.utc).isoformat(), pid=args.pid,
                      method=f"{args.cname}.{found['name']}",
                      bytecode_addr=hex(found["bytecode"]), length=found["length"],
                      original=found["protected"].hex(), patch=patch.hex(),
                      patch_decodes_to=decoded.hex(), applied=False)
        print(json.dumps(report, indent=2))
        if not args.apply:
            print("\nDRY-RUN: nothing written. Re-run with --apply to write.")
            return
        if args.backup:
            args.backup.write_text(json.dumps(report, indent=2), encoding="utf-8")
        written = write_memory(args.pid, found["bytecode"], patch)
        # verify by reading back
        with Process(args.pid) as verify:
            now = verify.read(found["bytecode"], found["length"])
        report.update(applied=True, written=written, readback=now.hex(),
                      ok=now == patch)
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
