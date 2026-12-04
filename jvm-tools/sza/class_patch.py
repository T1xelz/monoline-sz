"""Plan, apply and restore bounded method-body changes from a standard class file."""
import ctypes as C
import hashlib
import json
import re
from copy import copy
from datetime import datetime, timezone
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import uuid4
from zipfile import ZipFile

from .live_classfile import _LivePool, dump_live_class
from .live_patch import M_CODE, _open_writer, _write_at, encode_body, reference_operand
from szdeob import config, java_tools
from szdeob.decoder.restore_class import SWITCHES, translate_code
from szdeob.encoder import (
    _encode_simple_bytecode, _parse_class, _relocate_simple_code_metadata, _remap_stack_map_payload,
)
from szdeob.runtime import winapi as w

BACKUPS = Path(__file__).resolve().parents[1] / "out" / "patches"
FORMAT = "sz-class-patch-1"


def read_class(data):
    parsed = _parse_class(data)
    pool = []
    for entry in parsed[8]:
        if entry is None:
            pool.append((0, None))
        elif len(entry) == 3:
            pool.append((entry[0], entry[1:]))
        else:
            pool.append(entry)
    methods = {}
    for method in parsed[7]:
        key = (method[0].decode(), method[1].decode())
        if key in methods:
            raise ValueError(f"duplicate method {key}")
        methods[key] = method
    return parsed, pool, methods


def pool_key(pool, index, seen=()):
    if not 0 < index < len(pool) or index in seen:
        raise ValueError(f"invalid or cyclic constant-pool reference #{index}")
    tag, value = pool[index]
    if tag in (1, 3, 4, 5, 6):
        return tag, value
    if tag in (7, 8, 16):
        return tag, pool_key(pool, value, (*seen, index))
    if tag in (9, 10, 11, 12):
        return tag, *(pool_key(pool, part, (*seen, index)) for part in value)
    # Bootstrap indices are not CP indices; they need a separate bootstrap remapper.
    raise ValueError(f"unsupported constant-pool tag {tag} at #{index}")


def pool_mapping(source, target):
    target_indices = {}
    for index, (tag, _) in enumerate(target):
        if tag:
            try:
                target_indices.setdefault(pool_key(target, index), index)
            except ValueError:
                continue
    result = {}
    for index, (tag, _) in enumerate(source):
        if tag:
            try:
                key = pool_key(source, index)
            except ValueError:
                continue
            if key in target_indices:
                result[index] = target_indices[key]
    return result


def attributes(entries, pool):
    result = []
    for _, name, payload in entries:
        if name in (b"SourceFile", b"SourceDebugExtension", b"LineNumberTable",
                    b"LocalVariableTable", b"LocalVariableTypeTable"):
            continue
        if name in (b"ConstantValue", b"Signature") and len(payload) == 2:
            value = pool_key(pool, int.from_bytes(payload, "big"))
        elif name == b"Exceptions" and len(payload) >= 2:
            count = int.from_bytes(payload[:2], "big")
            if len(payload) != 2 + count * 2:
                raise ValueError("malformed Exceptions attribute")
            value = tuple(pool_key(pool, int.from_bytes(payload[i:i + 2], "big"))
                          for i in range(2, len(payload), 2))
        elif name in (b"Synthetic", b"Deprecated") and not payload:
            value = b""
        else:
            raise ValueError(f"unsupported metadata attribute {name.decode(errors='replace')}")
        result.append((name, value))
    return sorted(result)


def check_schema(source, source_pool, current, current_pool):
    if source[:6] != current[:6]:
        raise ValueError("class name, hierarchy, version or modifiers changed")
    def fields(parsed, pool):
        return sorted((f[3], f[4], f[0], attributes(f[5], pool)) for f in parsed[6])
    if fields(source, source_pool) != fields(current, current_pool):
        raise ValueError("field schema or ConstantValue changed")
    if attributes(source[11], source_pool) != attributes(current[11], current_pool):
        raise ValueError("class metadata changed")


def process_identity(process):
    times = [C.c_uint64() for _ in range(4)]
    get_times = w.k32.GetProcessTimes
    get_times.argtypes = [C.c_void_p, *([C.POINTER(C.c_uint64)] * 4)]
    get_times.restype = C.c_bool
    if not get_times(process.h, *(C.byref(value) for value in times)):
        raise C.WinError(C.get_last_error())
    module = process.module("jvm")
    return dict(pid=process.pid, created_filetime=times[0].value,
                executable=process.path, jvm_base=hex(module.base),
                jvm_sha256=hashlib.sha256(Path(module.path).read_bytes()).hexdigest())


def select_class(rt, name, loader=None):
    name = name.replace(".", "/")
    candidates = [klass for klass in rt.classes if klass.name.replace(".", "/") == name]
    if loader is not None:
        candidates = [klass for klass in candidates if rt.process.ptr(
            klass.address + rt.layout.klass_loader_data) == loader]
    if len(candidates) != 1:
        raise LookupError(f"expected one system-loader class {name}, found {len(candidates)}")
    return candidates[0]


def check_code_metadata(source, target, pool, mapping, padding):
    """Allow existing tables only when the encoded edit preserves their exact bytes."""
    stack_maps = [entry for entry in source[8] if entry[1] == b"StackMapTable"]
    if len(stack_maps) > 1:
        raise ValueError("duplicate StackMapTable attributes")
    source_stack_map = stack_maps[0][2] if stack_maps else b""
    if (not source[7] and not target.handlers
            and source_stack_map in (b"", b"\0\0") and target.stack_map in (b"", b"\0\0")):
        return
    encoded, positions = _encode_simple_bytecode(source[6], pool, mapping)
    # shortcut: the encoder returns normalized BCIs; reject ldc widening until it exposes source BCIs.
    if len(translate_code(encoded, pool)[0]) != len(source[6]):
        raise ValueError("code metadata relocation does not support widened ldc instructions")
    positions = {offset: protected + padding for offset, protected in positions.items()}

    def mapped_index(index):
        if index not in mapping:
            raise ValueError(f"unmapped metadata constant-pool entry #{index}")
        return mapping[index]

    handlers = [(start, end, handler, mapped_index(catch) if catch else 0)
                for start, end, handler, catch in source[7]]
    remapped_maps = [(index, name, _remap_stack_map_payload(payload, mapped_index))
                     for index, name, payload in stack_maps]
    handlers, relocated_maps = _relocate_simple_code_metadata(
        handlers, remapped_maps, positions, len(source[6]))
    if tuple(handlers) != target.handlers:
        raise ValueError("changed method would alter live exception handlers")
    relocated_map = relocated_maps[0][2] if relocated_maps else b"\0\0"
    if relocated_map != (target.stack_map or b"\0\0"):
        raise ValueError("changed method would alter live stack maps")


def plan_patch(rt, name, data, method=None, descriptor=None, loader=None):
    if rt.layout.jvm_sha256 != config.SUPPORTED_JVM_SHA256:
        raise ValueError("this JVM build has no supported live bytecode encoder")
    klass = select_class(rt, name, loader)
    source, source_pool, source_methods = read_class(data)
    view = copy(rt)
    view.by_name = dict(getattr(rt, "by_name", {}))
    view.by_name[klass.name.replace(".", "/")] = klass
    current_data = dump_live_class(view, klass.name)
    current, current_pool, current_methods = read_class(current_data)
    check_schema(source, source_pool, current, current_pool)
    if set(source_methods) != set(current_methods):
        raise ValueError("methods were added, removed or their descriptors changed")
    for key in source_methods:
        if source_methods[key][2] != current_methods[key][2]:
            raise ValueError(f"method modifiers changed: {key[0]}{key[1]}")
        if attributes(source_methods[key][9], source_pool) != attributes(
                current_methods[key][9], current_pool):
            raise ValueError(f"method metadata changed: {key[0]}{key[1]}")
    selected = [key for key in source_methods if (method is None or key[0] == method)
                and (descriptor is None or key[1] == descriptor)]
    if not selected:
        raise ValueError("method selection matched nothing")
    if method is not None and descriptor is None and len(selected) > 1:
        raise ValueError("method is overloaded; provide --descriptor")
    live_methods = {(m.name, m.descriptor): m for m in rt.declared_methods(klass)}
    pool = _LivePool(rt, rt.constant_pool(klass)).entries
    mapping = pool_mapping(source_pool, pool)
    same_pool = source_pool == current_pool
    operand = reference_operand(rt, klass)
    decode = rt.code_reference_index(klass)
    report = dict(format=FORMAT, created_utc=datetime.now(timezone.utc).isoformat(),
                  process=process_identity(rt.process), class_name=current[0],
                  klass=hex(klass.address), loader=hex(rt.process.ptr(
                      klass.address + rt.layout.klass_loader_data)),
                  source_sha256=hashlib.sha256(data).hexdigest(),
                  methods=[], writes=[], applied=False)
    for key in selected:
        target = live_methods[key]
        row = dict(method=key[0], descriptor=key[1], status="unchanged")
        report["methods"].append(row)
        new = source_methods[key]
        if new[6] is None:
            continue
        if same_pool and new[6] == current_methods[key][6]:
            continue
        try:
            core, decoded = encode_body(new[6], None, pool=pool, operand=operand,
                                        reference_index=decode, cp_index_map=mapping)
            old = translate_code(target.runtime_code, pool, reference_index=decode)[0]
            if decoded.lstrip(b"\0") == old.lstrip(b"\0"):
                continue
            if new[3] > target.max_stack or new[4] > target.max_locals:
                raise ValueError("max_stack or max_locals exceeds the existing allocation")
            if len(core) > len(target.runtime_code):
                raise ValueError(f"encoded body {len(core)}B exceeds {len(target.runtime_code)}B")
            if rt.process.ptr(target.address + M_CODE):
                raise ValueError("method is JIT-compiled; coordinated VM deoptimization is unavailable")
            padding = len(target.runtime_code) - len(core)
            positions = translate_code(core, pool, reference_index=decode)[1]
            if padding % 4 and any(core[offset] in SWITCHES for offset in positions if offset < len(core)):
                raise ValueError("switch padding would change protected alignment")
            check_code_metadata(new, target, pool, mapping, padding)
            # Leading nops preserve valid instruction boundaries throughout the allocation.
            patch = b"\x05" * padding + core
            row.update(status="ready", old_length=len(target.runtime_code), core_length=len(core),
                       decodes_to=decoded.hex())
            report["writes"].append(dict(method=key[0], descriptor=key[1],
                method_address=hex(target.address), const_method=hex(target.const_method),
                address=hex(target.const_method + 0x48), original=target.runtime_code.hex(),
                patch=patch.hex(), core_offset=padding, core_length=len(core), decodes_to=decoded.hex(),
                stack_map=target.stack_map.hex(), handlers=[list(entry) for entry in target.handlers]))
        except (ValueError, LookupError, OverflowError) as error:
            row.update(status="blocked", reason=str(error))
    report["ready"] = not any(row["status"] == "blocked" for row in report["methods"])
    return report


class _PreviewMemory:
    def __init__(self, process, writes):
        self.process = process
        self.writes = [(int(write["address"], 16), bytes.fromhex(write["patch"])) for write in writes]

    def __getattr__(self, name):
        return getattr(self.process, name)

    def read(self, address, size):
        result = bytearray(self.process.read(address, size))
        for start, data in self.writes:
            lo, hi = max(address, start), min(address + size, start + len(data))
            if lo < hi:
                result[lo - address:hi - address] = data[lo - start:hi - start]
        return bytes(result)


def preview_class(rt, report):
    preview = copy(rt)
    klass = select_class(rt, report["class_name"], int(report["loader"], 16))
    preview.by_name = dict(getattr(rt, "by_name", {}))
    preview.by_name[report["class_name"]] = klass
    preview.process = _PreviewMemory(rt.process, report["writes"])
    return dump_live_class(preview, report["class_name"])


def verify_source(rt, name, data, classpath=()):
    """Use the existing structural analyzer and actual HotSpot type verifier."""
    with TemporaryDirectory() as directory:
        target = Path(directory) / "target.jar"
        dependencies = Path(directory) / "dependencies.jar"
        with ZipFile(target, "w") as jar:
            jar.writestr(name + ".class", data)
        result = java_tools.check(target, analyze=True)
        if name not in result or result[name] is not None:
            raise ValueError(f"bytecode analysis failed: {result.get(name, 'no result')}")
        loaded = {}
        while True:
            with ZipFile(dependencies, "w") as jar:
                for entry, body in loaded.items():
                    jar.writestr(entry + ".class", body)
            result = java_tools.verify(target, dependencies, *classpath)
            if name in result and result[name] is None:
                return dict(asm="ok", hotspot="ok", dependencies=sorted(loaded))
            error = result.get(name, ("missing", "verifier did not report target"))
            if (len(error) < 2 or error[0] != "NoClassDefFoundError"
                    or not re.fullmatch(r"[A-Za-z0-9_$/]+", error[1])
                    or error[1] in loaded or len(loaded) >= 64):
                raise ValueError(f"HotSpot verification failed: {error}; supply --classpath if needed")
            # shortcut: at most 64 live dependencies; use an explicit classpath for larger graphs.
            dependency = error[1]
            try:
                loaded[dependency] = dump_live_class(rt, dependency)
            except (LookupError, ValueError) as failure:
                raise ValueError(f"cannot verify dependency {dependency}: {failure}; use --classpath") from failure


def validate_writes(rt, report, restoring=False, partial=False):
    if report.get("format") != FORMAT or process_identity(rt.process) != report.get("process"):
        raise ValueError("backup belongs to a different process session or JVM build")
    klass = select_class(rt, report["class_name"], int(report["loader"], 16))
    if hex(klass.address) != report["klass"]:
        raise ValueError("class identity changed")
    rt._uc = None  # Refresh emulated metadata reads as well as direct process reads.
    methods = {(m.name, m.descriptor): m for m in rt.declared_methods(klass)}
    seen = set()
    for write in report["writes"]:
        key = (write["method"], write["descriptor"])
        if key in seen or key not in methods:
            raise ValueError(f"duplicate or missing method in backup: {key}")
        seen.add(key)
        target = methods[key]
        address = target.const_method + 0x48
        if (hex(target.address) != write["method_address"]
                or hex(target.const_method) != write["const_method"] or hex(address) != write["address"]):
            raise ValueError(f"method allocation changed: {key}")
        if rt.process.ptr(target.address + M_CODE):
            raise ValueError(f"method became compiled: {key}")
        if ((target.stack_map or b"\0\0") != (bytes.fromhex(write.get("stack_map", "")) or b"\0\0")
                or target.handlers != tuple(tuple(entry) for entry in write.get("handlers", []))):
            raise ValueError(f"method metadata changed since planning: {key}")
        original, patch = bytes.fromhex(write["original"]), bytes.fromhex(write["patch"])
        if not original or len(original) != len(patch) or len(original) != len(target.runtime_code):
            raise ValueError(f"invalid bytecode range in backup: {key}")
        expected = patch if restoring else original
        now = rt.process.read(address, len(expected))
        if partial:
            if any(value not in (a, b) for value, a, b in zip(now, original, patch)):
                raise ValueError(f"conflicting edit prevents rollback: {key}")
        elif now != expected:
            raise ValueError(f"method bytes changed since planning: {key}")


def execute_report(rt, report, restoring=False, backup=None):
    """One writer, fresh guards/readback, best-effort rollback on write failure."""
    verification = report.get("verification", {})
    if not restoring and (not report.get("ready") or any(
            verification.get(check) != "ok" for check in ("asm", "hotspot"))):
        raise ValueError("the entire plan must pass compatibility and bytecode verification")
    pid = report["process"]["pid"]
    process = rt.process
    if process._pages is not None:
        raise ValueError("apply/restore requires fresh reads outside a process snapshot")
    validate_writes(rt, report, restoring)
    if not report["writes"]:
        return dict(applied=False, restored=False, changed=0, verified=True)
    if not restoring:
        backup = Path(backup) if backup else BACKUPS / (
            f"{datetime.now(timezone.utc):%Y%m%dT%H%M%S}-{pid}-{uuid4().hex[:8]}.json")
        backup.parent.mkdir(parents=True, exist_ok=True)
        with backup.open("x", encoding="utf-8") as output:
            json.dump(report, output, indent=2)
            output.flush()
    touched = []
    handle = _open_writer(pid)
    try:
        validate_writes(rt, report, restoring)
        for write in report["writes"]:
            value = write["original"] if restoring else write["patch"]
            expected = write["patch"] if restoring else write["original"]
            method_address = int(write["method_address"], 16)
            if (process.ptr(method_address + M_CODE)
                    or process.ptr(method_address + 0x28) != int(write["const_method"], 16)
                    or process.read(int(write["address"], 16), len(bytes.fromhex(expected))).hex() != expected):
                raise ValueError("method changed immediately before write")
            touched.append(write)
            _write_at(handle, int(write["address"], 16), bytes.fromhex(value))
        validate_writes(rt, report, not restoring)
        if not restoring:
            klass = select_class(rt, report["class_name"], int(report["loader"], 16))
            pool = _LivePool(rt, rt.constant_pool(klass)).entries
            decoder = rt.code_reference_index(klass)
            for write in report["writes"]:
                core = process.read(int(write["address"], 16) + write["core_offset"], write["core_length"])
                if translate_code(core, pool, reference_index=decoder)[0].hex() != write["decodes_to"]:
                    raise ValueError("readback decoded to different instructions")
    except Exception as failure:
        try:
            rollback = dict(report, writes=touched)
            validate_writes(rt, rollback, partial=True)
            for write in reversed(touched):
                value = write["patch"] if restoring else write["original"]
                _write_at(handle, int(write["address"], 16), bytes.fromhex(value))
            validate_writes(rt, rollback, restoring)
        except Exception as rollback_failure:
            raise RuntimeError(f"write failed: {failure}; rollback failed: {rollback_failure}; backup: {backup}") from failure
        raise RuntimeError(f"write failed and touched methods were rolled back: {failure}; backup: {backup}") from failure
    finally:
        w.k32.CloseHandle(handle)
    return dict(applied=not restoring, restored=restoring, changed=len(touched), verified=True,
                backup=str(backup) if backup else None)
