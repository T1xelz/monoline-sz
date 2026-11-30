"""Live in-memory patch of a loaded method's (protected) bytecode.

Pipeline: locate the method's ConstMethod bytecode in the running JVM, encode a
new standard JVM body into the client's protected form (szdeob.encoder), keep
the original dead tail to preserve length, and (only with --apply) write it
with a backup of the original bytes. dry-run writes nothing.

The protected transform is the one szdeob already knows (see
jvm-native/docs/live-edit-investigation.md). Live field/invoke operands use
CP-cache indices; string loads use the resolved-reference map. --println reuses
an existing literal and references from the target class's constant pool.
"""
import argparse
import ctypes as C
import json
from datetime import datetime, timezone
from pathlib import Path

from . import Process
from .class_skeleton import _ConstantPool
from .java_runtime import JavaRuntime
from .live_classfile import _LivePool
from szdeob.decoder.restore_class import INSTRUCTIONS, cp_value, translate_code
from szdeob.encoder import _encode_simple_bytecode
from szdeob.runtime import winapi as w

def reference_operand(rt, klass):
    """Snapshot the inverse of JavaRuntime.code_reference_index."""
    p = rt.process
    pool = rt.constant_pool(klass)
    decode = rt.code_reference_index(klass)  # validates the cache and map lengths
    cache = p.ptr(pool + 0x40)
    if not cache:
        return None  # not rewritten yet: ordinary big-endian CP operands
    fields = {}
    for index in range(p.u32(cache)):
        operand = index.to_bytes(2, "little")
        fields.setdefault(decode(0xb2, operand), operand)
    reference_map = p.ptr(pool + 0x30)
    strings = {}
    for index in range(p.u32(reference_map) if reference_map else 0):
        cp_index = p.u16(reference_map + 4 + index * 2)
        if cp_index:
            strings.setdefault(cp_index, index)

    def operand(opcode, index, width):
        if opcode in (0x12, 0x13):
            if index not in strings:
                raise ValueError(f"CP #{index} has no resolved-reference index")
            return strings[index].to_bytes(width, "little")
        if 0xb2 <= opcode <= 0xb9:
            if index not in fields:
                raise ValueError(f"CP #{index} has no cache entry")
            return fields[index]
        return index.to_bytes(width, "big")

    return operand


def println_body(pool, text):
    """Build a void body using only references already in this class."""
    def member(tag, owner, name, descriptor):
        for index, (kind, value) in enumerate(pool):
            if kind != tag:
                continue
            class_index, nat_index = value
            class_name = cp_value(pool, cp_value(pool, class_index, 7), 1)
            name_index, descriptor_index = cp_value(pool, nat_index, 12)
            if (class_name == owner and cp_value(pool, name_index, 1) == name
                    and cp_value(pool, descriptor_index, 1) == descriptor):
                return index.to_bytes(2, "big")
        raise ValueError(f"missing {owner.decode()}.{name.decode()} in target constant pool")

    out = member(9, b"java/lang/System", b"out", b"Ljava/io/PrintStream;")
    println = member(10, b"java/io/PrintStream", b"println", b"(Ljava/lang/String;)V")
    literal_pool = _ConstantPool()
    literal = literal_pool.entries[literal_pool.utf8(text)][3:]
    for index, (tag, value) in enumerate(pool):
        if tag == 8 and cp_value(pool, value, 1) == literal:
            return b"\xb2" + out + b"\x13" + index.to_bytes(2, "big") + b"\xb6" + println + b"\xb1"
    raise ValueError(f"literal {text!r} is absent from target constant pool")


def encode_body(standard_body, original=None, *, pool=None, operand=None, reference_index=None,
                cp_index_map=None):
    """(protected_patch, decoded_core) replacing the head of `original` with a
    standard body. The original tail is kept: it is dead after the new
    body's return, so no filler bytes are introduced and length is preserved.
    With original=None, return the unpadded core for class-level planning.
    `_encode_simple_bytecode` self-validates the core via `translate_code`.
    """
    pool = [(0, None)] if pool is None else pool
    if cp_index_map is None:
        cp_index_map = {i: i for i in range(1, len(pool))}
    core, positions = _encode_simple_bytecode(bytes(standard_body), pool, cp_index_map)
    expected = bytes(translate_code(core, pool)[0])
    core = bytearray(core)
    if operand is not None:
        if reference_index is None:
            raise ValueError("live operands require a readback decoder")
        for standard_offset, offset in sorted(positions.items(), reverse=True):
            if offset == len(core):
                continue
            width, opcode = INSTRUCTIONS.get(core[offset], (0, None))
            if opcode is not None and (opcode in (0x12, 0x13) or 0xb2 <= opcode <= 0xb9):
                index_width = 1 if opcode == 0x12 else 2
                index = int.from_bytes(core[offset + 1:offset + 1 + index_width], "big")
                if opcode in (0x12, 0x13):
                    if pool[index][0] != 8:
                        continue  # Only String loads use the resolved-reference map.
                    core[offset] = 0xe6 if width == 2 else 0xe7
                    if opcode == 0x12:
                        # The live decoder canonicalizes fast_aldc to ldc_w.
                        expected = (expected[:standard_offset] + b"\x13" + index.to_bytes(2, "big")
                                    + expected[standard_offset + 2:])
                core[offset + 1:offset + 1 + index_width] = operand(opcode, index, index_width)
    core = bytes(core)
    if original is not None and len(core) > len(original):
        raise ValueError(f"encoded body {len(core)}B exceeds method length {len(original)}B")
    decoded_core = bytes(translate_code(core, pool, reference_index=reference_index)[0])
    if decoded_core != expected:
        raise ValueError("live operand round-trip changed the method body")
    if original is None:
        return core, decoded_core
    patch = core + bytes(original)[len(core):]
    return patch, decoded_core


def locate(rt, cname, name, descriptor):
    klass = rt.find_class(cname)
    target = next((m for m in rt.declared_methods(klass)
                   if m.name == name and m.descriptor == descriptor), None)
    if target is None:
        raise LookupError(f"{cname}.{name}{descriptor} not found")
    if not target.address or not target.const_method or target.runtime_code is None:
        raise ValueError(f"{cname}.{name}{descriptor} has no patchable bytecode metadata")
    return dict(method=target.address, const_method=target.const_method,
                bytecode=target.const_method + 0x48, length=len(target.runtime_code),
                protected=target.runtime_code, name=name + descriptor, descriptor=descriptor)


# Method field offsets (this build; see jvm-native/docs/live-edit-investigation.md).
M_I2I = 0x08           # _i2i_entry (interpreter entry)
M_FLAGS = 0x10         # Java access flags; 0x10 is ACC_FINAL, not a JIT flag
M_CODE = 0x20          # _code (nmethod*): 0 = interpreted
M_FROM_COMP = 0x38     # _from_compiled_entry
M_FROM_INTERP = 0x50   # _from_interpreted_entry

DEOPT_UNAVAILABLE = "deoptimization requires a verified VM safepoint and compilation-job protocol"


def _class_methods(rt, klass):
    """(method_address, JavaMethod) pairs, preserving overpass filtering."""
    methods = rt.declared_methods(klass)
    if any(not method.address for method in methods):
        raise ValueError("method metadata has no exact Method address")
    return [(method.address, method) for method in methods]


def deopt_prefixes(rt, prefixes, *, apply=False, pid=None):
    """Report compiled methods; direct entry-point rewriting is unsupported."""
    dotted = tuple(x.replace("/", ".") for x in prefixes)
    classes = [c for c in rt.classes if c.name.startswith(dotted)]
    compiled = 0
    for klass in classes:
        for address, _ in _class_methods(rt, klass):
            if rt.process.ptr(address + M_CODE):
                compiled += 1
    if apply:
        raise RuntimeError(DEOPT_UNAVAILABLE)
    return dict(classes=len(classes), compiled=compiled, deopted=0, skipped=compiled,
                supported=False, reason=DEOPT_UNAVAILABLE)


def _open_writer(pid):
    _write_api()
    w.enable_debug_privilege()
    handle = w.k32.OpenProcess(PROCESS_VM_WRITE | PROCESS_VM_OPERATION
                               | w.PROCESS_QUERY_INFORMATION, False, pid)
    if not handle:
        raise C.WinError(C.get_last_error())
    return handle


def _write_at(handle, address, data):
    old = w.W.DWORD(0)
    if not w.k32.VirtualProtectEx(handle, address, len(data), PAGE_READWRITE, C.byref(old)):
        raise C.WinError(C.get_last_error())
    try:
        n = C.c_size_t(0)
        ok = w.k32.WriteProcessMemory(handle, address, data, len(data), C.byref(n))
        error = C.get_last_error()
        if not ok:
            raise C.WinError(error)
        if n.value != len(data):
            raise OSError(f"short process write at {address:#x}: {n.value}/{len(data)} bytes")
    finally:
        restored = w.W.DWORD(0)
        if not w.k32.VirtualProtectEx(handle, address, len(data), old.value, C.byref(restored)):
            raise C.WinError(C.get_last_error())
    return n.value


def deopt_plan(rt, cname, found, *, apply=False):
    """No entry or access-flag writes: compiled targets need real VM deoptimization."""
    if apply and rt.process.ptr(found["method"] + M_CODE):
        raise RuntimeError(DEOPT_UNAVAILABLE)
    return []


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
    handle = _open_writer(pid)
    try:
        return _write_at(handle, address, data)
    finally:
        w.k32.CloseHandle(handle)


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
    parser.add_argument("--println", help="replace a void method with println of an existing literal")
    parser.add_argument("--deopt", action="store_true", help="report whether VM deoptimization is required")
    parser.add_argument("--deopt-prefix", action="append", default=[],
                        help="report compiled methods under this prefix; apply is unsupported (repeatable)")
    parser.add_argument("--apply", action="store_true", help="WRITE to the live process")
    parser.add_argument("--backup", type=Path, help="where to save original bytes (json)")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        import unittest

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
        suite = unittest.defaultTestLoader.discover(
            str(Path(__file__).resolve().parents[1] / "tests"), pattern="test_live_patch*.py")
        if not unittest.TextTestRunner().run(suite).wasSuccessful():
            raise AssertionError("live CP self-test failed")
        print("self-test passed")
        return
    if args.pid is None:
        parser.error("pid required")
    if args.println is not None:
        if args.return_const is not None or args.deopt_prefix:
            parser.error("--println cannot be combined with --return-const or --deopt-prefix")
        if args.apply and args.backup is None:
            parser.error("--println --apply requires --backup")
    if args.deopt_prefix:
        with Process(args.pid) as process:
            rt = JavaRuntime(process)
            result = deopt_prefixes(rt, args.deopt_prefix, apply=args.apply, pid=args.pid)
        result["applied"] = args.apply
        print(json.dumps(result, indent=2))
        if not args.apply:
            print("\nREAD-ONLY: " + DEOPT_UNAVAILABLE)
        return
    if not all((args.cname, args.method, args.descriptor)):
        parser.error("--class, --method, --descriptor required")
    with Process(args.pid) as process:
        rt = JavaRuntime(process)
        found = locate(rt, args.cname, args.method, args.descriptor)
        report = dict(created_utc=datetime.now(timezone.utc).isoformat(), pid=args.pid,
                      method=f"{args.cname}.{found['name']}",
                      bytecode_addr=hex(found["bytecode"]), length=found["length"],
                      code_before=hex(process.ptr(found["method"] + M_CODE)), applied=False)
        writes = []  # (address, bytes) to apply, in order
        if args.println is not None:
            klass = rt.find_class(args.cname)
            target = next(m for m in rt.declared_methods(klass)
                          if m.name == args.method and m.descriptor == args.descriptor)
            if not args.descriptor.endswith(")V") or target.max_stack < 2 or target.handlers:
                parser.error("--println requires a void method, max_stack >= 2, and no exception handlers")
            pool = _LivePool(rt, rt.constant_pool(klass)).entries
            body = println_body(pool, args.println)
            patch, decoded = encode_body(body, found["protected"], pool=pool,
                                         operand=reference_operand(rt, klass),
                                         reference_index=rt.code_reference_index(klass))
            report.update(original=found["protected"].hex(), patch=patch.hex(),
                          patch_decodes_to=decoded.hex(), core_length=len(_encode_simple_bytecode(
                              body, pool, {i: i for i in range(1, len(pool))})[0]),
                          println=args.println)
            writes.append((found["bytecode"], patch))
        if args.return_const is not None:
            ret = args.descriptor.split(")")[1]
            body = CONST_RETURN.get(ret, {}).get(float(args.return_const) if ret == "F" else int(args.return_const))
            if body is None:
                parser.error(f"no no-CP const body for return {ret!r} value {args.return_const}")
            patch, decoded = encode_body(body, found["protected"])
            report.update(original=found["protected"].hex(), patch=patch.hex(),
                          patch_decodes_to=decoded.hex())
            writes.append((found["bytecode"], patch))
        if args.deopt:
            plan = deopt_plan(rt, args.cname, found, apply=args.apply)
            report["deopt_writes"] = [(hex(a), v.hex()) for a, v in plan]
            report["deopt_required"] = bool(process.ptr(found["method"] + M_CODE))
            report["deopt_supported"] = False
            report["deopt_reason"] = DEOPT_UNAVAILABLE
            writes += plan
        report["writes"] = [dict(address=hex(a), original=process.read(a, len(v)).hex(), patch=v.hex())
                            for a, v in writes]
        print(json.dumps(report, indent=2))
        if args.apply and writes and process.ptr(found["method"] + M_CODE):
            raise RuntimeError("compiled method cannot be patched: " + DEOPT_UNAVAILABLE)
        if not writes:
            if args.deopt:
                return
            parser.error("nothing to do: pass --println, --return-const and/or --deopt")
        if not args.apply:
            print("\nDRY-RUN: nothing written. Re-run with --apply to write.")
            return
        if args.backup:
            with args.backup.open("x", encoding="utf-8") as backup:
                backup.write(json.dumps(report, indent=2))
        for address, data in writes:
            write_memory(args.pid, address, data)
        with Process(args.pid) as verify:
            report.update(applied=True, code_after=hex(verify.ptr(found["method"] + M_CODE)))
            if args.return_const is not None or args.println is not None:
                now = verify.read(found["bytecode"], found["length"])
                report.update(readback=now.hex(), bytecode_ok=now == writes[0][1])
                if not report["bytecode_ok"]:
                    raise RuntimeError("bytecode readback differs from patch; original bytes are in backup")
                if args.println is not None:
                    decoded = translate_code(now[:report["core_length"]], pool,
                                             reference_index=rt.code_reference_index(klass))[0]
                    report["readback_decodes_to"] = decoded.hex()
                    if decoded != body:
                        raise RuntimeError("println readback did not round-trip")
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
