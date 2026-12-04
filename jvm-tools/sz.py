"""sz: command-line front end for sza. Run `sz -h` or see README.md."""
import argparse
import code
import fnmatch
import json
import os
import re
import struct
import sys
import tempfile
import time
from dataclasses import asdict
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

from sza import (JavaObject, JavaRuntime, LoadedClass, Process, disasm,
                 dump_live_class, hexdump, list_processes,
                 system_loader_classes, write_browseable_class_jar,
                 write_loaded_class_skeletons,
                 write_simple_constructor_preview,
                 write_simple_interface_preview,
                 write_simple_interface_previews)
from sza import jvm_layout, method_check
from sza.live_classfile import _klass_name
from sza.inspection import inspect_object, static_fields
from sza.class_preview import preview_class
from szdeob import config as szdeob_config
from szdeob.runtime.process import TYPES

ARCHIVE = str(szdeob_config.ARCHIVE)
FINAL_JAR = szdeob_config.ROOT / "out" / "final.jar"


def num(s):
    return int(s, 0)


# ---- JVM: classes, fields, objects ------------------------------------------
_ELEMENT_SIZE = {"Z": 1, "B": 1, "C": 2, "S": 2, "I": 4, "F": 4, "J": 8, "D": 8}


def klass_arg(rt, p, text):
    """Class by name (system loader), else a Klass address expression."""
    try:
        return rt.find_class(text)
    except LookupError:
        try:
            address = p.resolve(text)
        except (LookupError, ValueError):
            raise LookupError(f"class {text!r} is absent from the system loader "
                              "(boot classes: pass the Klass address)") from None
        return LoadedClass(address, _klass_name(rt, address) or f"<Klass {address:#x}>")


def klass_chain(rt, klass):
    """klass and its superclasses up to java.lang.Object."""
    seen = set()
    while klass.address and klass.address not in seen:
        seen.add(klass.address)
        yield klass
        parent = rt.process.ptr(klass.address + rt.layout.klass_super)
        if not parent:
            return
        klass = rt.by_address.get(parent) or LoadedClass(
            parent, _klass_name(rt, parent) or f"<Klass {parent:#x}>")


def show(rt, value):
    if isinstance(value, JavaObject):
        return f"{value.address:#x}  {_klass_name(rt, value.klass) or hex(value.klass)}"
    return repr(value)


def follow(rt, value, path):
    """Read instance fields along a dotted path starting at value."""
    for name in filter(None, path.split(".")):
        if not isinstance(value, JavaObject):
            raise ValueError(f"cannot read field {name!r} of {value!r}")
        value = rt.read_field(value, name)
    return value


def print_object(rt, obj, count):
    p = rt.process
    name = _klass_name(rt, obj.klass) or f"<Klass {obj.klass:#x}>"
    print(f"{obj.address:#x}  {name}  (Klass {obj.klass:#x})")
    if name == "java/lang/String":
        print(f"  = {rt.read_string(obj)!r}")
        return
    if name.startswith("["):
        element = name[1:]
        length = p.u32(obj.address + 12)
        step = _ELEMENT_SIZE.get(element, 4)  # references are compressed oops
        print(f"  length {length}")
        for i in range(min(length, count)):
            print(f"  [{i}] {show(rt, rt._value(obj.address + 16 + i * step, element))}")
        if length > count:
            print(f"  ... {length - count} more (--count)")
        return
    for klass in klass_chain(rt, LoadedClass(obj.klass, name)):
        instance = [f for f in rt.declared_fields(klass) if not f.is_static]
        if instance:
            print(f"  -- {klass.name}")
        for f in sorted(instance, key=lambda f: f.offset):
            print(f"  +{f.offset:<#6x} {f.descriptor:<28} {f.name:<24} "
                  f"= {show(rt, rt._value(obj.address + f.offset, f.descriptor))}")


def cmd_layout(p, a):
    if a.rediscover:
        layout = jvm_layout.discover(p)
        cache = jvm_layout.DEFAULT_CACHE
        stored = json.loads(cache.read_text("utf-8")) if cache.is_file() else {}
        stored[layout.jvm_sha256] = layout.to_json()
        cache.parent.mkdir(parents=True, exist_ok=True)
        cache.write_text(json.dumps(stored, indent=2, sort_keys=True) + "\n", "utf-8")
    else:
        layout = jvm_layout.load(p)
    values = {k: v for k, v in asdict(layout).items() if k not in ("jvm_sha256", "version")}
    if not a.compare:
        print(f"jvm.dll sha256 {layout.jvm_sha256}")
        for key in sorted(values):
            print(f"{key}={values[key]:#x}")
        return
    native = {}
    for line in Path(a.compare).read_text("utf-8").splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            native[key.strip()] = int(value.strip(), 0)
    # Method members are measured only by the C++ library so far.
    for key in sorted(native.keys() - values.keys()):
        print(f"native only {key}={native[key]:#x}")
    diff = sorted(k for k in values if values.get(k) != native.get(k))
    for key in diff:
        print(f"MISMATCH {key}: python={values.get(key)} native={native.get(key)}")
    print("layouts agree" if not diff else f"{len(diff)} members differ")
    if diff:
        sys.exit(1)


def cmd_fields(p, a):
    rt = JavaRuntime(p)
    klass = klass_arg(rt, p, a.klass)
    for k in ([klass] if a.own else klass_chain(rt, klass)):
        fields = rt.declared_fields(k)
        if fields:
            print(f"-- {k.name}  (Klass {k.address:#x})")
        for f in sorted(fields, key=lambda f: (not f.is_static, f.offset)):
            kind = "static" if f.is_static else "      "
            print(f"  +{f.offset:<#6x} {f.flags:04x} {kind} {f.descriptor:<28} {f.name}")


def cmd_methods(p, a):
    rt = JavaRuntime(p)
    klass = klass_arg(rt, p, a.klass)
    for m in rt.declared_methods(klass, include_code=False):
        print(f"  {m.flags:04x}  {m.name}{m.descriptor}")


def cmd_static(p, a):
    rt = JavaRuntime(p)
    klass = klass_arg(rt, p, a.klass)
    if a.path:
        field, _, rest = a.path.partition(".")
        value = follow(rt, rt.read_static(klass.name, field), rest)
        if isinstance(value, JavaObject) and a.expand:
            print_object(rt, value, a.count)
        else:
            print(show(rt, value))
        return
    mirror = p.ptr(klass.address + rt.layout.klass_mirror)
    for f in sorted(rt.declared_fields(klass), key=lambda f: f.offset):
        if f.is_static:
            print(f"  +{f.offset:<#6x} {f.descriptor:<28} {f.name:<24} "
                  f"= {show(rt, rt._value(mirror + f.offset, f.descriptor))}")


def cmd_obj(p, a):
    rt = JavaRuntime(p)
    obj = rt.object(p.resolve(a.addr))
    if obj is None:
        sys.exit("sz: null reference")
    value = follow(rt, obj, a.path or "")
    if isinstance(value, JavaObject):
        print_object(rt, value, a.count)
    else:
        print(show(rt, value))


def cmd_verify_methods(p, a):
    dump = a.dump
    if a.live:
        rt = JavaRuntime(p)
        dump = Path(a.out)
        lines = []
        for line, error in method_check.dump_lines(rt, a.live):
            if error:
                print(error, file=sys.stderr)
            else:
                lines.append(line)
        dump.write_text("\n".join(lines) + "\n", "utf-8")
        print(f"wrote {len(lines)} methods to {dump}")
    if method_check.compare(Path(dump), Path(a.jar)):
        sys.exit(1)


def class_names(rt, patterns, everything=False):
    """Loaded class names (a/b/C) for exact names and glob patterns like org/lwjgl/*."""
    loaded = [c.name.replace(".", "/") for c in rt.classes if not c.name.startswith("[")]
    if everything:
        return loaded
    names = []
    for pattern in patterns:
        pattern = pattern.replace(".", "/")
        if any(ch in pattern for ch in "*?["):
            matched = fnmatch.filter(loaded, pattern)
            if not matched:
                raise LookupError(f"no loaded class matches {pattern!r}")
            names.extend(matched)
        else:
            names.append(pattern)
    return list(dict.fromkeys(names))


def dump_classes(rt, names, output, progress=None):
    """Write live class files to a .jar (atomically) or a directory; return (written, failed)."""
    output = Path(output).resolve()
    failed = {}
    written = 0

    def each_class():
        nonlocal written
        for index, name in enumerate(names, 1):
            if progress:
                progress(index, len(names))
            try:
                data = dump_live_class(rt, name)
            except Exception as error:  # one class must not stop a bulk dump
                failed[name] = f"{type(error).__name__}: {error}"
                continue
            written += 1
            yield name, data

    if output.suffix.lower() == ".jar":
        output.parent.mkdir(parents=True, exist_ok=True)
        # Write to a temp file first so a crash leaves no half-written jar.
        with tempfile.TemporaryDirectory(dir=output.parent) as temp:
            candidate = Path(temp) / output.name
            with ZipFile(candidate, "w", ZIP_DEFLATED) as archive:
                for name, data in each_class():
                    archive.writestr(f"{name}.class", data)
            candidate.replace(output)
    else:
        for name, data in each_class():
            target = output / f"{name}.class"
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
    return written, failed


def cmd_class_dump(p, a):
    rt = JavaRuntime(p)
    if not a.classes and not a.all:
        raise ValueError("give class names or patterns, or --all")
    names = class_names(rt, a.classes, a.all)

    def progress(index, total):
        if total > 50 and (index % 50 == 0 or index == total):
            print(f"\r  {index}/{total}", end="" if index < total else "\n", file=sys.stderr, flush=True)

    written, failed = dump_classes(rt, names, a.output, progress)
    print(f"wrote {written} classes to {Path(a.output).resolve()}")
    for name, error in sorted(failed.items())[:20]:
        print(f"  failed {name}: {error}", file=sys.stderr)
    if failed:
        print(f"{len(failed)} classes failed", file=sys.stderr)
        sys.exit(1)


def cmd_serve(p, a):
    """JSON lines on stdin/stdout for the GUI: one live JavaRuntime for every request.

    Request  {"id": 1, "op": "classes" | "class" | "statics" | "object" | "preview" | "dump" | "refresh", ...}
    Answer   {"id": 1, "ok": true, "result": ...}  or  {"id": 1, "ok": false, "error": "..."}
    Patch ops: patch_plan(name, source, method?, descriptor?), patch_apply(token),
    patch_restore(backup). Plans stay server-side; writes run outside snapshots.
    A dump also sends {"id": 1, "progress": [done, total]} lines.
    """
    def send(message):
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()

    def runtime():
        with p.snapshot():
            return JavaRuntime(p)

    rt = runtime()
    from sza.patch_session import PatchSession
    patches = PatchSession(rt)
    send({"ready": True, "pid": p.pid, "classes": len(rt.classes)})
    for line in sys.stdin:
        if not line.strip():
            continue
        request = {}
        try:
            request = json.loads(line)
            op = request.get("op")
            if op in ("patch_plan", "patch_apply", "patch_restore"):
                if op == "patch_plan":
                    result = patches.plan(request["name"], request["source"],
                                          request.get("method"), request.get("descriptor"))
                elif op == "patch_apply":
                    result = patches.apply(request["token"])
                else:
                    result = patches.restore(request["backup"])
                send({"id": request.get("id"), "ok": True, "result": result})
                continue
            with p.snapshot():  # memory changes between requests, not within one
                if op == "classes":
                    result = [dict(name=c.name.replace(".", "/"), klass=hex(c.address)) for c in rt.classes]
                elif op == "class":
                    result = class_info(rt, p, klass_arg(rt, p, request["name"]))
                elif op == "statics":
                    result = static_fields(rt, request["name"])
                elif op == "object":
                    result = inspect_object(rt, request["address"], request.get("limit", 50))
                elif op == "preview":
                    result = preview_class(rt, request["name"], request["kind"],
                                           request.get("method"), request.get("descriptor"))
                elif op == "dump":
                    names = class_names(rt, request.get("names", []), request.get("all", False))
                    last = [0]

                    def progress(index, total):
                        if index == total or index - last[0] >= 50:
                            last[0] = index
                            send({"id": request.get("id"), "progress": [index, total]})

                    written, failed = dump_classes(rt, names, request["output"], progress)
                    result = dict(written=written, failed=failed, output=str(Path(request["output"]).resolve()))
                elif op == "refresh":
                    rt = runtime()
                    patches = PatchSession(rt)
                    result = dict(classes=len(rt.classes))
                else:
                    raise ValueError(f"unknown op {op!r}")
            send({"id": request.get("id"), "ok": True, "result": result})
        except Exception as error:  # report and keep serving
            send({"id": request.get("id"), "ok": False, "error": f"{type(error).__name__}: {error}"})


_CLASS_FLAGS = ((0x0001, "public"), (0x0010, "final"), (0x0200, "interface"), (0x0400, "abstract"),
                (0x1000, "synthetic"), (0x2000, "annotation"), (0x4000, "enum"))


def class_info(rt, p, klass):
    """Everything `sz class` shows, as plain data (also the serve protocol's answer)."""
    address = klass.address
    flags = p.u16(address + 0x90) & 0xf631
    minor, major = p.unpack(address + 0x120, "<HH")
    chain = [k.name.replace(".", "/") for k in klass_chain(rt, klass)]
    interfaces = []
    table = p.ptr(address + 0x118)
    if table:
        for index in range(p.u32(table)):
            pointer = p.ptr(table + 8 + index * 8)
            interfaces.append(_klass_name(rt, pointer) or f"<Klass {pointer:#x}>")
    fields = rt.declared_fields(klass)
    methods = rt.declared_methods(klass, include_code=False)
    return dict(
        name=chain[0], klass=hex(address), flags=flags,
        modifiers=[word for bit, word in _CLASS_FLAGS if flags & bit], version=f"{major}.{minor}",
        superclasses=chain[1:], interfaces=interfaces,
        fields=[dict(name=f.name, descriptor=f.descriptor, flags=f.flags, offset=f.offset, static=f.is_static)
                for f in sorted(fields, key=lambda f: (not f.is_static, f.offset))],
        methods=[dict(name=m.name, descriptor=m.descriptor, flags=m.flags) for m in methods])


def cmd_class(p, a):
    rt = JavaRuntime(p)
    info = class_info(rt, p, klass_arg(rt, p, a.klass))
    address, flags, interfaces = int(info["klass"], 16), info["flags"], info["interfaces"]
    if a.json:
        print(json.dumps(info, indent=2))
        return
    print(f"{info['name']}  (Klass {address:#x})")
    print(f"  modifiers   {' '.join(info['modifiers']) or '-'}  ({flags:#06x}), class file {info['version']}")
    print(f"  extends     {' -> '.join(info['superclasses']) or '-'}")
    print(f"  implements  {', '.join(interfaces) or '-'}  (with inherited)")
    print(f"  fields      {len(info['fields'])}")
    for f in info["fields"]:
        kind = "static" if f["static"] else "      "
        print(f"    +{f['offset']:<#6x} {f['flags']:04x} {kind} {f['descriptor']:<28} {f['name']}")
    print(f"  methods     {len(info['methods'])}")
    for m in info["methods"]:
        print(f"    {m['flags']:04x}  {m['name']}{m['descriptor']}")


def cmd_ps(a):
    flt = (a.filter or "").lower()
    for pid, ppid, nthr, name in sorted(list_processes(), key=lambda r: r[3].lower()):
        if flt in name.lower():
            print(f"{pid:>7}  ppid {ppid:>7}  thr {nthr:>4}  {name}")


def cmd_mods(p, a):
    flt = (a.filter or "").lower()
    for m in p.modules:
        if flt in m.name.lower():
            print(f"{m.base:016x}  {m.size:>10x}  {m.name:<32} {m.path}")


def cmd_classes(p, a):
    flt = (a.filter or "").replace(".", "/").lower()
    for klass in system_loader_classes(p):
        if flt in klass.name.replace(".", "/").lower():
            print(f"{klass.address:016x}  {klass.name}")


def cmd_class_skeletons(p, a):
    count = write_loaded_class_skeletons(p, a.output)
    print(f"Wrote {count} class skeletons to {a.output}")


def cmd_class_preview(p, a):
    if a.kind == "constructor":
        count = write_simple_constructor_preview(
            p, a.class_name, a.archive, a.output)
    else:
        count = write_simple_interface_preview(
            p, a.class_name, a.archive, a.output)
    print(f"Wrote {a.class_name} with {count} methods to {a.output}")


def cmd_class_interfaces(p, a):
    written, methods, skipped = write_simple_interface_previews(
        p, a.archive, a.output)
    print(f"Wrote {written} interfaces with {methods} methods to {a.output}; "
          f"skipped {skipped} unsupported interfaces")


def cmd_class_browseable(p, a):
    total, upgraded, methods, skipped = write_browseable_class_jar(
        p, a.archive, a.output)
    print(f"Wrote {total} classes to {a.output}; upgraded {upgraded} "
          f"interfaces with {methods} methods; skipped {skipped} interfaces")


def cmd_regions(p, a):
    lo, hi = (p.span(a.within) if a.within else (0, None))
    hi = lo + hi if a.within else None
    for r in p.regions(lo, hi):
        if a.prot and any(c not in r.prot for c in a.prot):
            continue
        m = p.module_at(r.base)
        name = m.name if m else (p.mapped_name(r.base) if r.kind != "private" else "")
        print(f"{r.base:016x}  {r.size:>10x}  {r.prot:<5} {r.kind:<8} {name}")


def cmd_read(p, a):
    addr = p.resolve(a.addr)
    data, mask = p.read_masked(addr, a.size)
    print(hexdump(data, addr, mask=mask))


def cmd_val(p, a):
    addr = p.resolve(a.addr)
    if a.type in ("str", "wstr"):
        print(repr(p.cstr(addr) if a.type == "str" else p.wstr(addr)))
        return
    step = p.psize if a.type == "ptr" else struct.calcsize(TYPES[a.type])
    vals = p.val(addr, a.type, a.count)
    for i, v in enumerate(vals if a.count > 1 else [vals]):
        s = f"{v:#x}  ({v})" if isinstance(v, int) else repr(v)
        print(f"{addr + i * step:016x}  {s}")


def cmd_ptrs(p, a):
    """Pointer-sized slots with symbols and string previews (telescope)."""
    addr = p.resolve(a.addr)
    for i, v in enumerate(p.val(addr, "ptr", a.count) if a.count > 1
                          else [p.val(addr, "ptr")]):
        note = p.sym(v) or (repr(p.peek_string(v)) if p.peek_string(v) else "")
        if not note and p.region_at(v) and p.region_at(v).readable:
            note = f"[{p.region_at(v).prot}]"
        print(f"{addr + i * p.psize:016x}  +{i * p.psize:<5x} {v:016x}  {note}")


def cmd_chain(p, a):
    addr = p.resolve(a.base)
    print(f"base           {addr:016x}")
    for i, off in enumerate(a.offsets):
        last = i == len(a.offsets) - 1
        if last:
            addr += off
            print(f"+{off:<#12x}  {addr:016x}  (final address)")
        else:
            nxt = p.ptr(addr + off)
            print(f"[+{off:<#11x}] {nxt:016x}")
            addr = nxt
    data, mask = p.read_masked(addr, 0x40)
    print(hexdump(data, addr, mask=mask))


def cmd_dis(p, a):
    for i in disasm(p, a.addr, a.count, func=a.func):
        print(i)


def cmd_scan(p, a):
    if a.within:
        lo, size = p.span(a.within)
        hi = lo + size
    else:
        lo, hi = 0, None
    ptr_fmt = "<Q" if p.is64 else "<I"
    if a.str:
        pat = a.str.encode()
    elif a.wstr:
        pat = a.wstr.encode("utf-16-le")
    elif a.u32 is not None:
        pat = struct.pack("<I", a.u32)
    elif a.u64 is not None:
        pat = struct.pack("<Q", a.u64)
    elif a.ptr:
        pat = struct.pack(ptr_fmt, p.resolve(a.ptr))
    elif a.pattern:
        pat = a.pattern
    else:
        sys.exit("scan: give a pattern or one of --str/--wstr/--u32/--u64/--ptr")
    n = 0
    for addr in p.scan(pat, lo, hi, a.prot, a.limit):
        print(f"{addr:016x}  {p.sym(addr) or ''}")
        n += 1
    print(f"{n} hit(s)" + (" (limit reached)" if n >= a.limit else ""),
          file=sys.stderr)


def cmd_strings(p, a):
    addr, size = p.span(a.range, a.size)
    rx = re.compile(a.grep, re.I) if a.grep else None
    for at, s in p.strings(addr, size, a.min, a.wide):
        if not rx or rx.search(s):
            print(f"{at:016x}  {s}")


def cmd_exports(p, a):
    flt = (a.filter or "").lower()
    for e in p.pe(a.module).exports():
        if flt in e.name.lower():
            fwd = f"  -> {e.forwarder}" if e.forwarder else ""
            print(f"{e.addr:016x}  {e.ordinal:>5}  {e.name}{fwd}")


def cmd_imports(p, a):
    flt = (a.filter or "").lower()
    for i in p.pe(a.module).imports():
        if flt in i.name.lower() or flt in i.dll.lower():
            print(f"{i.slot:016x}  {i.dll}!{i.name:<40} = {i.value:016x}  "
                  f"{p.sym(i.value) or '?'}")


def cmd_sections(p, a):
    pe = p.pe(a.module)
    print(f"base {pe.base:#x}  size {pe.size_of_image:#x}  "
          f"entry {pe.base + pe.entry_rva:#x}  {'x64' if pe.is64 else 'x86'}")
    for s in pe.sections:
        print(f"{pe.base + s.rva:016x}  {s.vsize:>9x}  {s.prot}  {s.name}")


def cmd_threads(p, a):
    for tid, pri, start in p.threads():
        print(f"{tid:>7}  pri {pri:>2}  {start:016x}  {p.sym(start) or ''}")


def cmd_sym(p, a):
    addr = p.resolve(a.addr)
    r = p.region_at(addr)
    print(f"{addr:016x}  {p.sym(addr) or '(no module)'}")
    if r:
        print(f"region {r.base:016x} +{r.size:x}  {r.prot} {r.kind}  "
              f"alloc {r.alloc_base:016x}")
    m = p.module_at(addr)
    if m:
        pe = p.pe(m)
        s = pe.section_at(addr - m.base)
        if s:
            print(f"section {s.name} +{addr - m.base - s.rva:#x}")
        b = pe.func_bounds(addr)
        if b:
            print(f"function {b[0]:016x}..{b[1]:016x}  ({p.sym(b[0])})")


def cmd_dump(p, a):
    n = p.dump_module(a.module, a.out, fix=not a.raw)
    print(f"wrote {n:#x} bytes to {a.out}")


def cmd_watch(p, a):
    addr = p.resolve(a.addr)
    prev = None
    try:
        while True:
            cur = p.read_safe(addr, a.size)
            if cur != prev:
                print(time.strftime("--- %H:%M:%S"))
                for off in range(0, a.size, 16):
                    if prev is None or cur[off:off + 16] != prev[off:off + 16]:
                        print(hexdump(cur[off:off + 16], addr + off))
                prev = cur
            time.sleep(a.interval)
    except KeyboardInterrupt:
        pass


def repl_namespace(p):
    def dis(addr, n=24, **k):
        print(*disasm(p, addr, n, **k), sep="\n")

    def hd(addr, n=0x100):
        addr = p.resolve(addr)
        data, mask = p.read_masked(addr, n)
        print(hexdump(data, addr, mask=mask))

    runtime = []

    def jvm():
        """JavaRuntime for p, created on first use (measuring the layout takes a while)."""
        if not runtime:
            runtime.append(JavaRuntime(p))
        return runtime[0]

    return {"p": p, "hexdump": hexdump, "dis": dis, "hd": hd, "jvm": jvm}


def cmd_repl(p, a):
    ns = repl_namespace(p)
    code.interact(banner=f"{p!r}  names: p, dis(addr, n), hd(addr, n), hexdump, "
                  "jvm() -> JavaRuntime", local=ns)


def cmd_patch(p, a):
    from sza.class_patch import execute_report
    from sza.patch_session import prepare_plan
    with p.snapshot():
        rt = JavaRuntime(p)
    report = prepare_plan(rt, a.cname, a.source, a.method, a.descriptor, a.loader, a.classpath)
    print(json.dumps(report, indent=2, ensure_ascii=False))
    if not report["ready"]:
        raise ValueError("patch blocked: the entire plan must be compatible; nothing written")
    if a.apply:
        print(json.dumps(execute_report(rt, report, backup=a.backup), indent=2))
    else:
        print("DRY-RUN: nothing written. Use --apply to write with an automatic backup.")


def cmd_restore(p, a):
    from sza.patch_session import restore_backup
    result = restore_backup(JavaRuntime(p), a.backup)
    print(json.dumps(result, indent=2))


def main():
    ap = argparse.ArgumentParser(
        prog="sz", description="Runtime inspection and explicit class-body patching. "
        "Addresses are expressions: hex, module+off, module!Export, [deref].")
    ap.add_argument("-p", "--proc",
                    default=os.environ.get("SZ_TARGET", szdeob_config.PROCESS),
                    help="pid or exe name (default: env SZ_TARGET, else %(default)s)")
    sub = ap.add_subparsers(dest="cmd", required=True)

    def add(name, fn, help_):
        sp = sub.add_parser(name, help=help_)
        sp.set_defaults(fn=fn)
        return sp

    s = add("patch", cmd_patch, "plan/apply compatible methods from an edited .class")
    s.add_argument("--class", dest="cname", required=True)
    s.add_argument("--from", dest="source", type=Path, required=True)
    s.add_argument("--pid", type=int, help="target PID (overrides global -p)")
    s.add_argument("--method", help="only this declared method; default: all changed methods")
    s.add_argument("--descriptor", help="required to select an overloaded method")
    s.add_argument("--loader", type=num, help="ClassLoaderData address from a previous plan")
    s.add_argument("--classpath", action="append", type=Path, default=[],
                   help="standard verification dependency jar/directory (repeatable)")
    s.add_argument("--apply", action="store_true", help="write after the entire plan passes")
    s.add_argument("--backup", type=Path, help="backup destination; default: automatic out/patches file")
    s = add("restore", cmd_restore, "restore a class-patch backup in the same process session")
    s.add_argument("backup", type=Path)
    s.add_argument("--pid", type=int, help="target PID (overrides global -p)")

    s = add("ps", cmd_ps, "list processes")
    s.add_argument("filter", nargs="?")
    s = add("mods", cmd_mods, "list loaded modules")
    s.add_argument("filter", nargs="?")
    s = add("classes", cmd_classes, "list classes defined by the STALZONE system class loader")
    s.add_argument("filter", nargs="?", help="substring of the class name")
    s = add("layout", cmd_layout, "measured JVM layout (cached in data/jvm_layout.json)")
    s.add_argument("--rediscover", action="store_true", help="ignore the cache and measure again")
    s.add_argument("--compare", metavar="FILE",
                   help="name=value lines from sz_jvm_layout_to_string() of the C++ library")
    s = add("fields", cmd_fields, "fields of a class and its superclasses: offset, flags, type")
    s.add_argument("klass", help="class name (a/b/C or a.b.C) or Klass address")
    s.add_argument("--own", action="store_true", help="only fields declared by this class")
    s = add("methods", cmd_methods, "methods declared by a class")
    s.add_argument("klass", help="class name or Klass address")
    s = add("static", cmd_static, "static field values; with a path, one value")
    s.add_argument("klass", help="class name or Klass address")
    s.add_argument("path", nargs="?", help="field or field.inner.inner")
    s.add_argument("-x", "--expand", action="store_true", help="print the resulting object's fields")
    s.add_argument("--count", type=num, default=32, help="array elements to show")
    s = add("obj", cmd_obj, "a Java object: class and field values (arrays, strings too)")
    s.add_argument("addr", help="object address expression")
    s.add_argument("path", nargs="?", help="follow field.inner.inner first")
    s.add_argument("--count", type=num, default=32, help="array elements to show")
    s = add("class", cmd_class, "one class: modifiers, superclasses, interfaces, fields, methods")
    s.add_argument("klass", help="class name (a/b/C or a.b.C) or Klass address")
    s.add_argument("--json", action="store_true", help="machine-readable output")
    s = add("serve", cmd_serve, "JSON lines on stdin/stdout for the GUI (one live runtime)")
    s = add("class-dump", cmd_class_dump, "class files rebuilt from live metadata")
    s.add_argument("output", help="out.jar, or a directory for loose .class files")
    s.add_argument("classes", nargs="*", help="names or glob patterns, e.g. org/lwjgl/*")
    s.add_argument("--all", action="store_true", help="every class of the system loader")
    s = add("verify-methods", cmd_verify_methods,
            "compare a methods.txt dump (native probe or --live) with final.jar")
    s.add_argument("dump", nargs="?", help="class<TAB>name<TAB>descriptor<TAB>flags lines")
    s.add_argument("--jar", default=str(FINAL_JAR), help="default: %(default)s")
    s.add_argument("--live", type=num, metavar="N",
                   help="first dump about N classes from the running game")
    s.add_argument("--out", default="methods-python.txt", help="where --live writes its dump")
    s = add("class-skeletons", cmd_class_skeletons,
            "export browseable class-file skeletons from the live JVM")
    s.add_argument("output", help="output JAR path")
    s = add("class-preview", cmd_class_preview,
            "convert a supported simple interface from classes.jar")
    s.add_argument("class_name")
    s.add_argument("output")
    s.add_argument("--archive", default=ARCHIVE)
    s.add_argument("--kind", choices=("interface", "constructor"),
                   default="interface")
    s = add("class-browseable", cmd_class_browseable,
            "write all loaded classes, upgrading supported interfaces")
    s.add_argument("output")
    s.add_argument("--archive", default=ARCHIVE)
    s = add("class-interfaces", cmd_class_interfaces,
            "export all loaded interfaces supported by the simple decoder")
    s.add_argument("output")
    s.add_argument("--archive", default=ARCHIVE)
    s = add("regions", cmd_regions, "memory map")
    s.add_argument("--in", dest="within", help="module or address")
    s.add_argument("--prot", default="", help="required letters, e.g. x, rw")
    s = add("read", cmd_read, "hexdump")
    s.add_argument("addr")
    s.add_argument("size", nargs="?", type=num, default=0x100)
    s = add("val", cmd_val, "typed read")
    s.add_argument("addr")
    s.add_argument("type", choices=[*TYPES, "ptr", "str", "wstr"])
    s.add_argument("count", nargs="?", type=num, default=1)
    s = add("ptrs", cmd_ptrs, "pointer slots with symbols")
    s.add_argument("addr")
    s.add_argument("count", nargs="?", type=num, default=16)
    s = add("chain", cmd_chain, "follow pointer chain: base off1 off2 ...")
    s.add_argument("base")
    s.add_argument("offsets", nargs="+", type=num)
    s = add("dis", cmd_dis, "disassemble")
    s.add_argument("addr")
    s.add_argument("-n", "--count", type=num, default=24)
    s.add_argument("-f", "--func", action="store_true",
                   help="whole function via .pdata (x64)")
    s = add("scan", cmd_scan, "search memory")
    s.add_argument("pattern", nargs="?", help="'48 8B ?? 05'")
    s.add_argument("--str")
    s.add_argument("--wstr")
    s.add_argument("--u32", type=num)
    s.add_argument("--u64", type=num)
    s.add_argument("--ptr", help="address expression; finds pointers to it")
    s.add_argument("--in", dest="within", help="module or address")
    s.add_argument("--prot", default="", help="required letters, e.g. x")
    s.add_argument("--limit", type=num, default=200)
    s = add("strings", cmd_strings, "strings in a module or range")
    s.add_argument("range", help="module name, or address + size")
    s.add_argument("size", nargs="?", type=num)
    s.add_argument("--min", type=int, default=5)
    s.add_argument("--wide", action="store_true")
    s.add_argument("--grep")
    s = add("exports", cmd_exports, "module exports")
    s.add_argument("module")
    s.add_argument("filter", nargs="?")
    s = add("imports", cmd_imports, "module imports with live IAT values")
    s.add_argument("module")
    s.add_argument("filter", nargs="?")
    s = add("sections", cmd_sections, "module sections")
    s.add_argument("module")
    add("threads", cmd_threads, "threads with start addresses")
    s = add("sym", cmd_sym, "what is at this address")
    s.add_argument("addr")
    s = add("dump", cmd_dump, "dump module image to file")
    s.add_argument("module")
    s.add_argument("out")
    s.add_argument("--raw", action="store_true", help="do not fix section headers")
    s = add("watch", cmd_watch, "print memory when it changes")
    s.add_argument("addr")
    s.add_argument("size", nargs="?", type=num, default=0x40)
    s.add_argument("--interval", type=float, default=0.25)
    add("repl", cmd_repl, "interactive Python with p = Process")

    a = ap.parse_args()
    if a.cmd == "ps":
        return cmd_ps(a)
    if a.cmd == "verify-methods" and not a.live:
        if not a.dump:
            ap.error("verify-methods: give a dump file or --live N")
        return cmd_verify_methods(None, a)
    try:
        with Process(getattr(a, "pid", None) or a.proc) as p:
            if a.fn in (cmd_watch, cmd_repl, cmd_serve, cmd_patch, cmd_restore):
                a.fn(p, a)
            else:
                with p.snapshot():
                    a.fn(p, a)
    except (LookupError, ValueError, OSError, RuntimeError) as e:
        sys.exit(f"sz: {e}")


if __name__ == "__main__":
    main()
