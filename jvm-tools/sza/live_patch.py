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


def encode_body(standard_body, original, *, pool=None, operand=None, reference_index=None):
    """(protected_patch, decoded_core) replacing the head of `original` with a
    standard body. The original tail is kept: it is dead after the new
    body's return, so no filler bytes are introduced and length is preserved.
    `_encode_simple_bytecode` self-validates the core via `translate_code`.
    """
    pool = [(0, None)] if pool is None else pool
    core, positions = _encode_simple_bytecode(bytes(standard_body), pool,
                                             {i: i for i in range(1, len(pool))})
    expected = bytes(translate_code(core, pool)[0])
    core = bytearray(core)
    if operand is not None:
        if reference_index is None:
            raise ValueError("live operands require a readback decoder")
        for standard_offset, offset in sorted(positions.items(), reverse=True):
            if offset == len(core):
                continue
            width, opcode = INSTRUCTIONS.get(core[offset], (0, None))
            if opcode in (0x12, 0x13) or 0xb2 <= opcode <= 0xb9:
                index_width = 1 if opcode == 0x12 else 2
                index = int.from_bytes(core[offset + 1:offset + 1 + index_width], "big")
                if opcode in (0x12, 0x13):
                    cp_value(pool, index, 8)
                    core[offset] = 0xe6 if width == 2 else 0xe7
                    if opcode == 0x12:
                        # The live decoder canonicalizes fast_aldc to ldc_w.
                        expected = (expected[:standard_offset] + b"\x13" + index.to_bytes(2, "big")
                                    + expected[standard_offset + 2:])
                core[offset + 1:offset + 1 + index_width] = operand(opcode, index, index_width)
    core = bytes(core)
    if len(core) > len(original):
        raise ValueError(f"encoded body {len(core)}B exceeds method length {len(original)}B")
    decoded_core = bytes(translate_code(core, pool, reference_index=reference_index)[0])
    if decoded_core != expected:
        raise ValueError("live operand round-trip changed the method body")
    patch = core + bytes(original)[len(core):]
    return patch, decoded_core


def locate(rt, cname, name, descriptor):
    process = rt.process
    klass = rt.find_class(cname)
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
                        name=name + descriptor, descriptor=descriptor)
    raise LookupError(f"{cname}.{name}{descriptor} address not found")


# Method field offsets (this build; see jvm-native/docs/live-edit-investigation.md).
M_I2I = 0x08           # _i2i_entry (interpreter entry)
M_FLAGS = 0x10         # access flags + flags; bit 0x10 marks compiled
M_CODE = 0x20          # _code (nmethod*): 0 = interpreted
M_FROM_COMP = 0x38     # _from_compiled_entry
M_FROM_INTERP = 0x50   # _from_interpreted_entry
COMPILED_FLAG = 0x10


def _class_methods(rt, klass):
    """(method_address, JavaMethod) pairs for a loaded Klass."""
    p = rt.process
    count = p.u32(klass.address + 0x130)
    vtable = p.ptr(klass.address)
    array = rt._emulate(klass.address, p.ptr(vtable + 21 * 8), rt.base + 0x1cd3a7d)
    return list(zip(p.unpack(array + 8, f"<{count}Q"), rt.declared_methods(klass)))


def find_sibling_c2i(rt, cname, descriptor, exclude):
    """_from_compiled_entry of any interpreted method with the same descriptor.
    The c2i adapter is shared per signature, so any such method supplies it."""
    p = rt.process
    mods = [(m.base, m.end) for m in p.modules]
    cc = [(r.base, r.end) for r in p.regions()
          if r.readable and "x" in r.prot and not any(lo <= r.base < hi for lo, hi in mods)]
    in_cc = lambda a: any(lo <= a < hi for lo, hi in cc)
    pkg = cname.rsplit("/", 1)[0]
    same_pkg = [c for c in rt.classes if c.name.rsplit(".", 1)[0] == pkg.replace("/", ".")]
    order = [rt.by_name[cname]] + same_pkg + list(rt.classes)  # target, package, then the rest
    scanned = set()
    for klass in order:
        if klass.address in scanned or len(scanned) > 400:
            continue
        scanned.add(klass.address)
        try:
            for method, jm in _class_methods(rt, klass):
                c2i = p.ptr(method + M_FROM_COMP)
                # a linked, interpreted method gives the signature's shared c2i adapter
                if (jm.descriptor == descriptor and method != exclude
                        and p.ptr(method + M_CODE) == 0 and in_cc(c2i)):
                    return c2i
        except Exception:
            continue
    return None


def deopt_prefixes(rt, prefixes, *, apply=False, pid=None):
    """Deopt every compiled method in classes whose name starts with any prefix.
    c2i adapters are cached per descriptor from interpreted methods in the set, so
    the whole inline chain (e.g. the physics engine) can be made to recompile and
    re-inline patched leaf methods. Writes go through a single handle to shrink the
    window where a running thread sees a half-updated method."""
    p = rt.process
    mods = [(m.base, m.end) for m in p.modules]
    cc = [(r.base, r.end) for r in p.regions()
          if r.readable and "x" in r.prot and not any(lo <= r.base < hi for lo, hi in mods)]
    in_cc = lambda a: any(lo <= a < hi for lo, hi in cc)
    dotted = tuple(x.replace("/", ".") for x in prefixes)
    classes = [c for c in rt.classes if c.name.startswith(dotted)]
    compiled, c2i_by_desc = [], {}
    for klass in classes:
        try:
            methods = _class_methods(rt, klass)
        except Exception:
            continue
        for method, jm in methods:
            code = p.ptr(method + M_CODE)
            c = p.ptr(method + M_FROM_COMP)
            if code == 0 and in_cc(c):
                c2i_by_desc.setdefault(jm.descriptor, c)
            elif code:
                compiled.append((method, jm.descriptor))
    # Seed c2i for signatures missing from the target set by scanning more classes.
    missing = {d for _, d in compiled if d not in c2i_by_desc}
    if missing:
        for klass in rt.classes:
            if not missing:
                break
            if klass.name.startswith(dotted):
                continue
            try:
                methods = _class_methods(rt, klass)
            except Exception:
                continue
            for method, jm in methods:
                if jm.descriptor in missing:
                    c = p.ptr(method + M_FROM_COMP)
                    if p.ptr(method + M_CODE) == 0 and in_cc(c):
                        c2i_by_desc[jm.descriptor] = c
                        missing.discard(jm.descriptor)
    plan = []
    for method, desc in compiled:
        c2i = c2i_by_desc.get(desc)
        if c2i is None:
            continue  # no interpreted method of this signature to source the c2i adapter
        i2i = p.ptr(method + M_I2I)
        flags = p.u32(method + M_FLAGS)
        plan += [(method + M_FROM_INTERP, i2i.to_bytes(8, "little")),
                 (method + M_FROM_COMP, c2i.to_bytes(8, "little")),
                 (method + M_CODE, bytes(8)),
                 (method + M_FLAGS, (flags & ~COMPILED_FLAG).to_bytes(4, "little"))]
    result = dict(classes=len(classes), compiled=len(compiled),
                  deopted=len(plan) // 4, skipped=len(compiled) - len(plan) // 4)
    if apply:
        handle = _open_writer(pid)
        try:
            for address, data in plan:
                _write_at(handle, address, data)
        finally:
            w.k32.CloseHandle(handle)
    return result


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
    w.k32.VirtualProtectEx(handle, address, len(data), PAGE_READWRITE, C.byref(old))
    n = C.c_size_t(0)
    ok = w.k32.WriteProcessMemory(handle, address, data, len(data), C.byref(n))
    restore = w.W.DWORD(0)
    w.k32.VirtualProtectEx(handle, address, len(data), old.value, C.byref(restore))
    if not ok or n.value != len(data):
        raise C.WinError(C.get_last_error())


def deopt_plan(rt, cname, found):
    """Field writes that turn a compiled method back to interpreted (and let the
    JIT recompile it from the current bytecode via normal invocation counting)."""
    p = rt.process
    method = found["method"]
    i2i = p.ptr(method + M_I2I)
    c2i = find_sibling_c2i(rt, cname, found["descriptor"], method)
    if c2i is None:
        raise LookupError(f"no interpreted sibling for descriptor {found['descriptor']}")
    flags = p.u32(method + M_FLAGS)
    # Point entries at the interpreter first, then drop _code: callers always
    # reach valid code (the old nmethod stays in the code cache, just orphaned).
    return [(method + M_FROM_INTERP, i2i.to_bytes(8, "little")),
            (method + M_FROM_COMP, c2i.to_bytes(8, "little")),
            (method + M_CODE, bytes(8)),
            (method + M_FLAGS, (flags & ~COMPILED_FLAG).to_bytes(4, "little"))]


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
    parser.add_argument("--println", help="replace a void method with println of an existing literal")
    parser.add_argument("--deopt", action="store_true", help="force the method back to interpreted")
    parser.add_argument("--deopt-prefix", action="append", default=[],
                        help="deopt all compiled methods in classes under this prefix (repeatable)")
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
            str(Path(__file__).resolve().parents[1] / "tests"), pattern="test_live_patch.py")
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
            print("\nDRY-RUN: nothing written. Re-run with --apply to deopt.")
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
            plan = deopt_plan(rt, args.cname, found)
            report["deopt_writes"] = [(hex(a), v.hex()) for a, v in plan]
            writes += plan
        report["writes"] = [dict(address=hex(a), original=process.read(a, len(v)).hex(), patch=v.hex())
                            for a, v in writes]
        print(json.dumps(report, indent=2))
        if not writes:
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
