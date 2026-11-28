"""Read-only view of a running process: modules, regions, memory, symbols."""
import bisect
from contextlib import contextmanager
import ctypes as C
import os
import re
import struct
from dataclasses import dataclass

from . import winapi as w
from .pe import PE

PAGE = 0x1000
TYPES = {"u8": "B", "i8": "b", "u16": "H", "i16": "h", "u32": "I", "i32": "i",
         "u64": "Q", "i64": "q", "f32": "f", "f64": "d"}


class MemError(OSError):
    def __init__(self, addr, size, code):
        super().__init__(f"cannot read {size:#x} bytes at {addr:#x} (winerr {code})")
        self.addr, self.size, self.code = addr, size, code


@dataclass
class Module:
    name: str
    base: int
    size: int
    path: str

    @property
    def end(self):
        return self.base + self.size


@dataclass
class Region:
    base: int
    size: int
    state: int
    protect: int
    type: int
    alloc_base: int

    @property
    def end(self):
        return self.base + self.size

    @property
    def readable(self):
        return (self.state == w.MEM_COMMIT and self.protect
                and not self.protect & (w.PAGE_NOACCESS | w.PAGE_GUARD))

    @property
    def prot(self):
        return w.prot_str(self.protect) if self.state == w.MEM_COMMIT else "   "

    @property
    def kind(self):
        return {w.MEM_IMAGE: "image", w.MEM_MAPPED: "mapped",
                w.MEM_PRIVATE: "private"}.get(self.type, "")


def list_processes():
    """[(pid, ppid, threads, exe_name)]"""
    return list(w.iter_processes())


def find_pid(target):
    """pid from an int, a numeric string, or an exe name (case-insensitive)."""
    if isinstance(target, int) or str(target).isdigit():
        return int(target)
    t = str(target).lower()
    hits = [(pid, name) for pid, _, _, name in w.iter_processes()
            if name.lower() in (t, t + ".exe")]
    if not hits:
        raise LookupError(f"no process named {target!r}")
    if len(hits) > 1:
        raise LookupError(f"{target!r} is ambiguous: "
                          + ", ".join(f"{p}" for p, _ in hits) + " (use a pid)")
    return hits[0][0]


def compile_pattern(pat):
    """'48 8B ?? 05' or '488B??05' -> (compiled bytes regex, length)."""
    toks = pat.split()
    if len(toks) == 1 and len(pat) > 2:
        toks = [pat[i:i + 2] for i in range(0, len(pat), 2)]
    parts = [b"." if t in ("?", "??") else re.escape(bytes([int(t, 16)]))
             for t in toks]
    return re.compile(b"".join(parts), re.S), len(toks)


class Process:
    def __init__(self, target):
        self.pid = find_pid(target)
        w.enable_debug_privilege()
        self.h = w.k32.OpenProcess(
            w.PROCESS_VM_READ | w.PROCESS_QUERY_INFORMATION, False, self.pid)
        if not self.h:
            raise C.WinError(C.get_last_error())
        wow = w.W.BOOL()
        w.k32.IsWow64Process(self.h, C.byref(wow))
        self.is64 = not wow.value and struct.calcsize("P") == 8
        self.psize = 8 if self.is64 else 4
        self._modules = None
        self._pe = {}
        self._syms = {}
        self._pages = None  # page -> bytes or None (unreadable) while in snapshot()

    def close(self):
        if self.h:
            w.k32.CloseHandle(self.h)
            self.h = None

    def __enter__(self):
        return self

    def __exit__(self, *a):
        self.close()

    def __repr__(self):
        return f"<Process pid={self.pid} {'x64' if self.is64 else 'x86'}>"

    @property
    def path(self):
        buf = C.create_unicode_buffer(1024)
        n = w.W.DWORD(1024)
        ok = w.k32.QueryFullProcessImageNameW(self.h, 0, buf, C.byref(n))
        return buf.value if ok else ""

    # ---- memory -----------------------------------------------------------
    @contextmanager
    def snapshot(self):
        """Serve reads smaller than a page from a per-snapshot page cache.

        For commands that walk many small structures; the cached memory does
        not change until the snapshot ends, so live watchers must not use it.
        """
        outer, self._pages = self._pages, ({} if self._pages is None else self._pages)
        try:
            yield self
        finally:
            self._pages = outer

    def _page(self, page):
        if page not in self._pages:
            try:
                self._pages[page] = self._read_direct(page, PAGE)
            except MemError:
                self._pages[page] = None
        return self._pages[page]

    def read(self, addr, size):
        """Exact read; raises MemError if any byte is unreadable."""
        if self._pages is None or size >= PAGE:
            return self._read_direct(addr, size)
        start = addr - addr % PAGE
        first = self._page(start)
        offset = addr - start
        if offset + size <= PAGE:
            if first is None:
                raise MemError(addr, size, 299)  # ERROR_PARTIAL_COPY, as ReadProcessMemory reports
            return first[offset:offset + size]
        second = self._page(start + PAGE)
        if first is None or second is None:
            raise MemError(addr, size, 299)
        return (first + second)[offset:offset + size]

    def _read_direct(self, addr, size):
        buf = C.create_string_buffer(size)
        n = C.c_size_t()
        if not w.k32.ReadProcessMemory(self.h, addr, buf, size, C.byref(n)) \
                or n.value != size:
            raise MemError(addr, size, C.get_last_error())
        return buf.raw

    def read_safe(self, addr, size):
        """Read that zero-fills unreadable pages instead of raising."""
        return self.read_masked(addr, size)[0]

    def read_masked(self, addr, size):
        """(data, mask): mask[i] is 1 where byte i was readable, 0 where the
        page could not be read (that byte is 0 in data)."""
        try:
            return self.read(addr, size), None
        except MemError:
            pass
        out, mask = bytearray(size), bytearray(size)
        pos = addr
        while pos < addr + size:
            n = min(PAGE - pos % PAGE, addr + size - pos)
            try:
                out[pos - addr:pos - addr + n] = self.read(pos, n)
                mask[pos - addr:pos - addr + n] = b"\1" * n
            except MemError:
                pass
            pos += n
        return bytes(out), bytes(mask)

    def unpack(self, addr, fmt):
        """struct.unpack at addr, e.g. p.unpack(a, '<IIQ')."""
        return struct.unpack(fmt, self.read(addr, struct.calcsize(fmt)))

    def val(self, addr, typ, count=1):
        """Typed read: u8..u64, i8..i64, f32, f64, ptr. List if count > 1."""
        ch = ("Q" if self.is64 else "I") if typ == "ptr" else TYPES[typ]
        r = self.unpack(addr, f"<{count}{ch}")
        return r[0] if count == 1 else list(r)

    def u8(self, a): return self.val(a, "u8")
    def u16(self, a): return self.val(a, "u16")
    def u32(self, a): return self.val(a, "u32")
    def u64(self, a): return self.val(a, "u64")
    def i32(self, a): return self.val(a, "i32")
    def i64(self, a): return self.val(a, "i64")
    def f32(self, a): return self.val(a, "f32")
    def f64(self, a): return self.val(a, "f64")
    def ptr(self, a): return self.val(a, "ptr")

    def cstr(self, addr, limit=1024, enc="utf-8"):
        d = self.read_safe(addr, limit)
        return d.split(b"\0", 1)[0].decode(enc, "replace")

    def wstr(self, addr, limit=1024):
        d = self.read_safe(addr, limit * 2)
        m = re.search(rb"(?:..)*?(?=\0\0)", d, re.S)
        return (m.group() if m else d).decode("utf-16-le", "replace")

    def chain(self, base, *offsets):
        """Follow a pointer chain: [[base+o0]+o1]+o2 ... Returns final address."""
        addr = self.resolve(base)
        for o in offsets[:-1]:
            addr = self.ptr(addr + o)
        return addr + offsets[-1] if offsets else addr

    def peek_string(self, addr, minlen=4):
        """Printable ASCII / UTF-16 string at addr, or None."""
        try:
            d = self.read(addr, 64)
        except MemError:
            return None
        m = re.match(rb"[\x20-\x7e]{%d,}" % minlen, d)
        if m:
            return m.group().decode()
        m = re.match(rb"(?:[\x20-\x7e]\x00){%d,}" % minlen, d)
        return "L" + m.group().decode("utf-16-le") if m else None

    # ---- modules / regions / threads --------------------------------------
    @property
    def modules(self):
        if self._modules is None:
            self._modules = sorted(
                (Module(n, b, s, p) for n, b, s, p in w.iter_modules(self.pid)),
                key=lambda m: m.base)
        return self._modules

    def refresh(self):
        self._modules, self._pe, self._syms = None, {}, {}

    def module(self, name):
        n = name.lower()
        for m in self.modules:
            ml = m.name.lower()
            if ml == n or os.path.splitext(ml)[0] == n:
                return m
        return None

    def module_at(self, addr):
        mods = self.modules
        i = bisect.bisect_right([m.base for m in mods], addr) - 1
        return mods[i] if i >= 0 and addr < mods[i].end else None

    def pe(self, mod):
        """PE view of a module (name, Module, or base address)."""
        if isinstance(mod, str):
            m = self.module(mod)
            if not m:
                raise LookupError(f"no module {mod!r}")
            mod = m
        base = mod.base if isinstance(mod, Module) else mod
        if base not in self._pe:
            self._pe[base] = PE(self, base)
        return self._pe[base]

    def regions(self, start=0, end=None):
        end = end or (0x7FFFFFFF0000 if self.is64 else 0xFFFF0000)
        mbi = w.MEMORY_BASIC_INFORMATION()
        addr = start
        while addr < end:
            if not w.k32.VirtualQueryEx(self.h, addr, C.byref(mbi), C.sizeof(mbi)):
                break
            base = mbi.BaseAddress or 0
            if mbi.State != w.MEM_FREE:
                yield Region(base, mbi.RegionSize, mbi.State, mbi.Protect,
                             mbi.Type, mbi.AllocationBase or 0)
            addr = base + mbi.RegionSize

    def region_at(self, addr):
        mbi = w.MEMORY_BASIC_INFORMATION()
        if not w.k32.VirtualQueryEx(self.h, addr, C.byref(mbi), C.sizeof(mbi)):
            return None
        return Region(mbi.BaseAddress or 0, mbi.RegionSize, mbi.State,
                      mbi.Protect, mbi.Type, mbi.AllocationBase or 0)

    def mapped_name(self, addr):
        buf = C.create_unicode_buffer(1024)
        n = w.k32.K32GetMappedFileNameW(self.h, addr, buf, 1024)
        return os.path.basename(buf.value) if n else ""

    def threads(self):
        """[(tid, base_priority, start_address)]"""
        out = []
        for tid, pri in w.iter_threads(self.pid):
            start = 0
            h = w.k32.OpenThread(w.THREAD_QUERY_INFORMATION, False, tid)
            if h:
                v = C.c_void_p()
                if w.ntdll.NtQueryInformationThread(
                        h, 9, C.byref(v), C.sizeof(v), None) == 0:
                    start = v.value or 0
                w.k32.CloseHandle(h)
            out.append((tid, pri, start))
        return out

    def tebs(self):
        """TEB base addresses of the target's threads."""
        for tid, _, _ in self.threads():
            handle = w.k32.OpenThread(w.THREAD_QUERY_INFORMATION, False, tid)
            if not handle:
                continue
            try:
                info = (C.c_size_t * 6)()
                if w.ntdll.NtQueryInformationThread(handle, 0, C.byref(info), C.sizeof(info), None) == 0                         and info[1]:
                    yield info[1]
            finally:
                w.k32.CloseHandle(handle)

    # ---- symbols / address expressions ------------------------------------
    def _symtab(self, mod):
        if mod.base not in self._syms:
            try:
                ex = sorted((e.addr, e.name) for e in self.pe(mod).exports()
                            if not e.forwarder)
            except (ValueError, struct.error):
                ex = []
            self._syms[mod.base] = ([a for a, _ in ex], ex)
        return self._syms[mod.base]

    def sym(self, addr, exports=True):
        """'module!Export+0x10', 'module+0x1234', or None outside modules."""
        m = self.module_at(addr)
        if not m:
            return None
        if exports:
            addrs, ex = self._symtab(m)
            i = bisect.bisect_right(addrs, addr) - 1
            if i >= 0 and addr - addrs[i] < 0x1000:
                off = addr - addrs[i]
                # an export in a different .pdata function is the wrong name
                fb = self.pe(m).func_bounds(addr) if off else None
                if fb and addrs[i] < fb[0]:
                    return f"{m.name}+{addr - m.base:#x}"
                return f"{m.name}!{ex[i][1]}" + (f"+{off:#x}" if off else "")
        return f"{m.name}+{addr - m.base:#x}"

    def export(self, mod, name):
        ex = self.pe(mod).exports()
        for e in ex:
            if e.name == name:
                return e
        for e in ex:
            if e.name.lower() == name.lower():
                return e
        raise LookupError(f"no export {name!r} in {mod}")

    def _atom(self, tok):
        if "!" in tok:
            mod, name = tok.split("!", 1)
            return self.export(mod, name).addr
        if not tok.lower().startswith("0x"):
            m = self.module(tok)
            if m:
                return m.base
        return int(tok, 16)

    def resolve(self, expr):
        """Address expression -> int.

        Terms joined by + and -: hex number, module name (its base),
        module!Export. [expr] dereferences a pointer.
        e.g. 'game.exe+0x1A2B', 'ntdll!NtClose+4', '[[game.exe+0x5000]+0x18]+8'
        """
        if isinstance(expr, int):
            return expr
        s = expr.replace(" ", "")
        pos = 0
        tok_re = re.compile(r"[^+\-\[\]]+")

        def atom():
            nonlocal pos
            if pos < len(s) and s[pos] == "[":
                pos += 1
                v = parse()
                if pos >= len(s) or s[pos] != "]":
                    raise ValueError(f"missing ] in {expr!r}")
                pos += 1
                return self.ptr(v)
            m = tok_re.match(s, pos)
            if not m:
                raise ValueError(f"bad address expression {expr!r}")
            pos = m.end()
            return self._atom(m.group())

        def parse():
            nonlocal pos
            v = atom()
            while pos < len(s) and s[pos] in "+-":
                op = s[pos]
                pos += 1
                t = atom()
                v = v + t if op == "+" else v - t
            return v

        v = parse()
        if pos != len(s):
            raise ValueError(f"bad address expression {expr!r}")
        return v

    def span(self, expr, size=None):
        """(addr, size). A bare module name means the whole module."""
        if isinstance(expr, str):
            m = self.module(expr)
            if m and size is None:
                return m.base, m.size
        addr = self.resolve(expr)
        return addr, size if size is not None else 0x100

    # ---- scanning ---------------------------------------------------------
    def scan(self, pattern, start=0, end=None, prot="", limit=1000, overlap=None):
        """Yield addresses matching a byte pattern.

        pattern: IDA-style string ('48 8B ?? 05'), bytes, or a compiled bytes
        regex. prot: require these letters in the page protection ('x', 'w').
        """
        if isinstance(pattern, str):
            rx, n = compile_pattern(pattern)
        elif isinstance(pattern, (bytes, bytearray)):
            rx, n = re.compile(re.escape(bytes(pattern))), len(pattern)
        else:
            rx, n = pattern, 256
        ov = overlap if overlap is not None else max(n - 1, 0)
        chunk = 8 << 20
        found = 0
        for r in self.regions(start, end):
            if not r.readable or any(c not in r.prot for c in prot):
                continue
            lo, hi = max(r.base, start), min(r.end, end or r.end)
            pos = lo
            while pos < hi:
                n_read = min(chunk + ov, hi - pos)
                data = self.read_safe(pos, n_read)
                last = pos + chunk >= hi
                for m in rx.finditer(data):
                    if m.start() >= chunk and not last:
                        break
                    yield pos + m.start()
                    found += 1
                    if found >= limit:
                        return
                pos += chunk

    def strings(self, start, size, minlen=5, wide=False):
        """Yield (addr, text) for printable strings in [start, start+size)."""
        rx = re.compile((rb"(?:[\x20-\x7e]\x00){%d,}" if wide
                         else rb"[\x20-\x7e]{%d,}") % minlen)
        chunk = 4 << 20
        pos = start
        while pos < start + size:
            data = self.read_safe(pos, min(chunk, start + size - pos))
            for m in rx.finditer(data):
                yield pos + m.start(), m.group().decode(
                    "utf-16-le" if wide else "ascii")
            pos += chunk

    # ---- dumping ----------------------------------------------------------
    def dump_module(self, mod, out_path, fix=True):
        """Dump a module image to disk. fix=True rewrites section headers so
        the memory layout loads directly in IDA (raw offsets = RVAs)."""
        pe = self.pe(mod)
        data = bytearray(self.read_safe(pe.base, pe.size_of_image))
        if fix:
            for i, s in enumerate(pe.sections):
                o = pe.sec_off + 40 * i
                vsize = (max(s.vsize, s.raw_size) + PAGE - 1) & ~(PAGE - 1)
                struct.pack_into("<II", data, o + 16, vsize, s.rva)
            fmt, off = ("<Q", 24) if pe.is64 else ("<I", 28)
            struct.pack_into(fmt, data, pe.opt_off + off, pe.base)
        with open(out_path, "wb") as f:
            f.write(data)
        return len(data)
