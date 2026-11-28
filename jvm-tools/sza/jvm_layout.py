"""Derive the STALZONE HotSpot layout from the running process.

The protected JVM reorders Klass, ConstantPool and FieldInfo members and hides
its metadata accessors behind obfuscated code. A rebuilt jvm.dll moves all of
them. This module measures every value on each run from invariants instead of
from a table of RVAs:

- Klass objects start with a C++ vtable inside jvm.dll .rdata and live in the
  compressed class space.
- A Klass and its java.lang.Class mirror point at each other.
- The superclass chain of every class ends at one root, java.lang.Object.
- The constant pool and field array are obtained by emulating virtual methods
  of the Klass (found by vtable slot search) and stopping when a register
  holds a structure that passes validation. No checkpoint address is used.
- FieldInfo slots are identified on java.lang.Class, whose fields are known.

The result is cached in data/jvm_layout.json keyed by the SHA-256 of jvm.dll.
A cached layout is re-validated before use and rediscovered if it fails.
"""
from __future__ import annotations

import hashlib
import json
import re
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass, fields
from pathlib import Path
from struct import pack, unpack_from

from unicorn import Uc, UcError, UC_ARCH_X86, UC_MODE_64, UC_HOOK_CODE, UC_HOOK_MEM_UNMAPPED
from unicorn import x86_const as X

from szdeob.runtime.process import MemError
from szdeob.runtime.winapi import MEM_RESERVE

LAYOUT_VERSION = 2
DEFAULT_CACHE = Path(__file__).resolve().parent.parent / "data" / "jvm_layout.json"

_CLASS_SPACE_SIZE = 1 << 30
_NARROW_LIMIT = 1 << 35
_KLASS_SCAN = 0x200          # bytes of a Klass searched for members
_MAX_VTABLE_SLOTS = 64
# Slots measured on the first analysed build; tried first, never trusted.
_SLOT_HINTS = (9, 20)
_EMULATION_LIMIT = 60_000
_VALID_TAGS = frozenset((0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 15, 16, 17, 18, 19, 20,
                         100, 101, 102, 103, 104, 105, 106))
_FIELD_TYPE = re.compile(r"\[{0,255}(?:[BCDFIJSZ]|L[^.;\[\x00]+;)")
_IDENTIFIER = re.compile(r"[^.;\[/<>\x00]+")
_GPRS = (X.UC_X86_REG_RAX, X.UC_X86_REG_RCX, X.UC_X86_REG_RDX, X.UC_X86_REG_RBX,
         X.UC_X86_REG_RSI, X.UC_X86_REG_RDI, X.UC_X86_REG_RBP, X.UC_X86_REG_R8,
         X.UC_X86_REG_R9, X.UC_X86_REG_R10, X.UC_X86_REG_R11, X.UC_X86_REG_R12,
         X.UC_X86_REG_R13, X.UC_X86_REG_R14, X.UC_X86_REG_R15)

# java.lang.Class fields present in every JDK 9 build, with their declared flags.
_CLASS_FIELD_FLAGS = {"name": 0x0082, "classLoader": 0x0012}


class LayoutError(RuntimeError):
    """A layout member could not be derived or failed validation."""


@dataclass
class Layout:
    jvm_sha256: str
    narrow_shift: int
    klass_next: int
    klass_loader_data: int
    klass_mirror: int
    klass_super: int
    klass_array_element: int
    klass_field_count: int
    mirror_klass: int
    mirror_name: int
    mirror_class_loader: int
    string_value: int
    string_coder: int
    loader_data_classes: int
    class_loader_data: int
    class_loader_scl: int
    cp_tags: int
    cp_holder: int
    cp_symbols: int
    cp_utf8_tag: int
    symbol_header: int
    slot_constant_pool: int
    slot_field_array: int
    field_stride: int
    field_flags: int
    field_name: int
    field_signature: int
    field_offset: int
    field_initval: int
    version: int = LAYOUT_VERSION

    def to_json(self):
        return {k: (hex(v) if isinstance(v, int) and k not in
                    ("narrow_shift", "cp_utf8_tag", "slot_constant_pool", "slot_field_array",
                     "field_stride", "field_flags", "field_name", "field_signature",
                     "field_offset", "field_initval", "version", "symbol_header")
                    and k != "jvm_sha256" else v)
                for k, v in asdict(self).items()}

    @classmethod
    def from_json(cls, data):
        values = {}
        for item in fields(cls):
            value = data[item.name]
            values[item.name] = int(value, 16) if isinstance(value, str) and item.name != "jvm_sha256" else value
        return cls(**values)


class _Memory:
    """Page-cached reads of the target process."""

    def __init__(self, process):
        self.process = process
        self.pages = {}

    def page(self, address):
        base = address & ~0xfff
        data = self.pages.get(base)
        if data is None:
            data = self.process.read(base, 0x1000)
            self.pages[base] = data
        return data

    def read(self, address, size):
        out = bytearray()
        while size:
            data = self.page(address)
            start = address & 0xfff
            take = min(size, 0x1000 - start)
            out += data[start:start + take]
            address += take
            size -= take
        return bytes(out)

    def try_read(self, address, size):
        if address < 0x10000 or address >= 1 << 47:
            return None
        try:
            return self.read(address, size)
        except MemError:
            return None

    def u16(self, a): return unpack_from("<H", self.read(a, 2))[0]
    def u32(self, a): return unpack_from("<I", self.read(a, 4))[0]
    def i32(self, a): return unpack_from("<i", self.read(a, 4))[0]
    def ptr(self, a): return unpack_from("<Q", self.read(a, 8))[0]


def jvm_sha256(process):
    module = process.module("jvm")
    path = Path(module.path) if getattr(module, "path", None) else None
    if path is None or not path.is_file():
        exe = Path(process.path)
        candidates = list(exe.parent.glob("**/jvm.dll")) + list(exe.parent.parent.glob("**/jvm.dll"))
        path = next((c for c in candidates if c.is_file()), None)
    if path is None:
        raise LayoutError("jvm.dll path is unknown")
    return hashlib.sha256(path.read_bytes()).hexdigest()


class _Emulator:
    """Run jvm.dll code in Unicorn with pages copied from the target on demand."""

    ARENA = 0x100000000000

    def __init__(self, memory, checkpoints=None):
        self.memory = memory
        self.teb = None
        # entry -> address where stop first matched. With it, later runs of the same
        # code go there without a per-instruction hook; the result is checked again.
        self.checkpoints = checkpoints

    def _tebs(self):
        if self.teb:
            yield self.teb
        yield from self.memory.process.tebs()

    def _run(self, entry, rcx, teb, stop, hooked=False):
        machine = Uc(UC_ARCH_X86, UC_MODE_64)
        machine.mem_map(self.ARENA, 0x10000)
        stack, ret = self.ARENA + 0x8008, self.ARENA + 0xf000
        machine.mem_write(stack, pack("<Q", ret))
        machine.reg_write(X.UC_X86_REG_RSP, stack)
        machine.reg_write(X.UC_X86_REG_RCX, rcx)
        machine.reg_write(X.UC_X86_REG_GS_BASE, teb)
        memory = self.memory

        def populate(uc, access, address, size, value, context):
            for page in range(address & ~0xfff, ((address + size - 1) & ~0xfff) + 1, 0x1000):
                data = memory.try_read(page, 0x1000)
                if data is None:
                    return False
                uc.mem_map(page, 0x1000)
                uc.mem_write(page, data)
            return True

        machine.hook_add(UC_HOOK_MEM_UNMAPPED, populate)
        checkpoint = None if hooked or self.checkpoints is None else self.checkpoints.get(entry)
        if checkpoint is not None:
            try:
                machine.emu_start(entry, checkpoint, count=_EMULATION_LIMIT)
                if machine.reg_read(X.UC_X86_REG_RIP) == checkpoint:
                    value = stop([machine.reg_read(r) for r in _GPRS])
                    if value is not None:
                        return value
            except UcError:
                pass
            return self._run(entry, rcx, teb, stop, hooked=True)
        return self._hooked(machine, entry, ret, stop)

    def _hooked(self, machine, entry, ret, stop):
        found = []

        def code(uc, address, size, context):
            value = stop([uc.reg_read(r) for r in _GPRS])
            if value is not None:
                found.append((value, address))
                uc.emu_stop()

        machine.hook_add(UC_HOOK_CODE, code)
        try:
            machine.emu_start(entry, ret, count=_EMULATION_LIMIT)
        except UcError:
            pass
        if not found:
            return None
        if self.checkpoints is not None:
            self.checkpoints[entry] = found[0][1]
        return found[0][0]

    def run(self, entry, rcx, stop):
        """Return stop's first non-None value, trying thread environments in turn."""
        for count, teb in enumerate(self._tebs()):
            if count > 48:
                break
            value = self._run(entry, rcx, teb, stop)
            if value is not None:
                self.teb = teb
                return value
        return None


def _slot_order():
    return list(_SLOT_HINTS) + [s for s in range(_MAX_VTABLE_SLOTS) if s not in _SLOT_HINTS]


class _Discovery:
    def __init__(self, process):
        self.process = process
        self.memory = _Memory(process)
        module = process.module("jvm")
        if module is None:
            raise LayoutError("jvm.dll is not loaded")
        self.jvm = module
        pe = process.pe(module)
        sections = {s.name: s for s in pe.sections}
        rdata = sections.get(".rdata")
        if rdata is None:
            raise LayoutError("jvm.dll has no .rdata section")
        self.vtable_range = (module.base + rdata.rva, module.base + rdata.rva + rdata.vsize)
        self.code_range = (module.base, module.base + module.size)
        self.emulator = _Emulator(self.memory)

    # -- class space ---------------------------------------------------------
    def klass_candidates(self):
        process = self.process
        lo, hi = self.vtable_range
        found = {}
        for region in process.regions(end=_NARROW_LIMIT):
            if (region.kind != "private" or region.state != MEM_RESERVE
                    or region.end - region.alloc_base != _CLASS_SPACE_SIZE):
                continue
            address = region.alloc_base
            while True:
                committed = process.region_at(address)
                if not committed or not committed.readable or committed.base >= region.end:
                    break
                data = process.read(committed.base, committed.size)
                words = memoryview(data).cast("Q")
                limit = len(words) - _KLASS_SCAN // 8
                for index in range(limit):
                    if lo <= words[index] < hi:
                        offset = index * 8
                        layout = unpack_from("<i", data, offset + 8)[0]
                        if layout and -(1 << 31) < layout < (1 << 20):
                            found[committed.base + offset] = data[offset:offset + _KLASS_SCAN]
                address = committed.end
            self.class_space = region.alloc_base
        if not found:
            raise LayoutError("no Klass candidates in the compressed class space")
        return found

    # -- Klass members -------------------------------------------------------
    def derive_mirror(self, raw):
        votes = Counter()
        sample = list(raw)[:: max(1, len(raw) // 400)]
        cs_lo, cs_hi = self.class_space, self.class_space + _CLASS_SPACE_SIZE
        for k in sample:
            data = raw[k]
            for o in range(0x10, _KLASS_SCAN, 8):
                m = unpack_from("<Q", data, o)[0]
                if not m or m & 7 or m >= _NARROW_LIMIT or cs_lo <= m < cs_hi:
                    continue
                mirror = self.memory.try_read(m, 0x100)
                if mirror is None:
                    continue
                for mo in range(8, 0x100, 8):
                    if unpack_from("<Q", mirror, mo)[0] == k:
                        votes[(o, mo)] += 1
        if not votes:
            raise LayoutError("Klass/mirror back-pointer pair not found")
        (o, mo), count = votes.most_common(1)[0]
        if count < 0.95 * len(sample):
            raise LayoutError(f"Klass/mirror pair is ambiguous: {votes.most_common(3)}")
        return o, mo

    def derive_narrow_shift(self, klasses, mirror_of):
        for shift in (3, 0, 4):
            sample = list(klasses)[:200]
            narrow = {self.memory.u32(mirror_of[k] + 8) << shift for k in sample}
            if len(narrow) <= 4 and all(v in klasses for v in narrow):
                return shift, Counter(self.memory.u32(mirror_of[k] + 8) << shift
                                      for k in sample).most_common(1)[0][0]
        raise LayoutError("compressed klass encoding is not zero-based with a known shift")

    @staticmethod
    def _chains(values, start_set):
        """Follow values[] from every key; return root counts, or None on a cycle."""
        root = {}
        for k in start_set:
            path, current = [], k
            on_path = set()
            while current not in root:
                if current in on_path:
                    return None
                on_path.add(current)
                path.append(current)
                nxt = values.get(current, 0)
                if not nxt:
                    root[current] = current
                    break
                current = nxt
            end = root[current]
            for node in path:
                root[node] = end
        return Counter(root[k] for k in start_set)

    def derive_super(self, raw, klasses):
        found = []
        for o in range(0x10, _KLASS_SCAN, 8):
            values = {k: unpack_from("<Q", raw[k], o)[0] for k in klasses}
            if any(v == k or (v and v not in klasses) for k, v in values.items()):
                continue
            roots = self._chains(values, klasses)
            if roots and len(roots) == 1:
                found.append((o, next(iter(roots))))
        if len(found) != 1:
            raise LayoutError(f"superclass offset is ambiguous: {[hex(o) for o, _ in found]}")
        return found[0]

    def derive_loader_lists(self, raw, klasses):
        """Return (klass_loader_data, klass_next, loader_data_classes)."""
        cs_lo, cs_hi = self.class_space, self.class_space + _CLASS_SPACE_SIZE
        loader_offsets = []
        for o in range(0x10, _KLASS_SCAN, 8):
            values = Counter(unpack_from("<Q", raw[k], o)[0] for k in klasses)
            if 0 in values or len(values) > 2000 or len(values) == len(klasses):
                continue
            if any(v & 7 or cs_lo <= v < cs_hi or v in klasses for v in values):
                continue
            loader_offsets.append((o, values))
        link_offsets = []
        for o in range(0x08, _KLASS_SCAN, 8):
            values = {k: unpack_from("<Q", raw[k], o)[0] for k in klasses}
            if any(v == k or (v and v not in klasses) for k, v in values.items()):
                continue
            if len(set(v for v in values.values() if v)) < 0.9 * (len(klasses) - 50):
                continue  # a list link is injective
            link_offsets.append((o, values))
        results = []
        for lo, groups in loader_offsets:
            members = defaultdict(set)
            for k in klasses:
                members[unpack_from("<Q", raw[k], lo)[0]].add(k)
            largest = max(members, key=lambda v: len(members[v]))
            head_area = self.memory.try_read(largest, 0x100)
            if head_area is None:
                continue
            for no, links in link_offsets:
                for co in range(0, 0x100, 8):
                    head = unpack_from("<Q", head_area, co)[0]
                    if head not in members[largest]:
                        continue
                    chain, current = set(), head
                    while current and current not in chain and current in links:
                        chain.add(current)
                        current = links[current]
                    if chain == members[largest]:
                        results.append((lo, no, co))
        if len(results) != 1:
            raise LayoutError(f"class list layout is ambiguous: {results}")
        return results[0]

    def derive_array_element(self, raw, klasses, excluded):
        arrays = [k for k in klasses if (unpack_from("<i", raw[k], 8)[0] >> 30) & 3 == 2]
        if not arrays:
            raise LayoutError("no object-array Klass is loaded")
        array_set = set(arrays)
        candidates = []
        for o in range(0x10, _KLASS_SCAN, 8):
            if o in excluded:
                continue
            values = [unpack_from("<Q", raw[k], o)[0] for k in arrays]
            if all(v in klasses and v != k for v, k in zip(values, arrays)):
                candidates.append((o, sum(v in array_set for v in values)))
        # ObjArrayKlass keeps the element and the bottom class; only the element
        # can itself be an array.
        nested = [o for o, n in candidates if n]
        if len(nested) == 1:
            return nested[0]
        if len(candidates) >= 1 and not nested:
            return min(o for o, _ in candidates)
        raise LayoutError(f"array element offset is ambiguous: {candidates}")

    # -- constant pool -------------------------------------------------------
    def cp_layout(self, pool, holder):
        """Return (tags, symbols, symbol_header, utf8_tag) when pool is a ConstantPool."""
        data = self.memory.try_read(pool, 0x100)
        if data is None:
            return None
        for t in range(0, 0x100, 8):
            tags = unpack_from("<Q", data, t)[0]
            if not tags or tags & 7:
                continue
            header = self.memory.try_read(tags, 4)
            if header is None:
                continue
            length = unpack_from("<I", header)[0]
            if not 2 <= length <= 0x10000:
                continue
            body = self.memory.try_read(tags + 4, length)
            if body is None or body[0] != 0 or any(b not in _VALID_TAGS for b in body):
                continue
            # The protector permutes tag values, so the Utf8 tag is the one
            # whose entries are Symbols.
            for tag, _ in Counter(body[1:]).most_common(4):
                utf8 = [i for i, value in enumerate(body) if value == tag][:16]
                for s in range(0x28, 0x100, 8):
                    for hs in (6, 8, 4):
                        if self._symbols_ok(pool, s, hs, utf8):
                            return t, s, hs, tag
        return None

    def _symbols_ok(self, pool, base, header, indexes):
        for index in indexes:
            raw = self.memory.try_read(pool + base + 8 * index, 8)
            if raw is None:
                return False
            symbol = unpack_from("<Q", raw)[0] & ~1
            head = self.memory.try_read(symbol, 2)
            if head is None:
                return False
            length = unpack_from("<H", head)[0]
            body = self.memory.try_read(symbol + header, length) if length else b""
            if body is None:
                return False
            try:
                text = body.decode("utf-8")
            except UnicodeDecodeError:
                return False
            if any(ord(c) < 0x20 for c in text):
                return False
        return True

    def find_constant_pool(self, klass):
        cs_lo, cs_hi = self.class_space, self.class_space + _CLASS_SPACE_SIZE
        vtable = self.memory.ptr(klass)
        memory = self

        def stop_for(klass):
            def stop(registers):
                for value in registers:
                    if (not value or value == klass or value & 7 or value < _NARROW_LIMIT
                            or cs_lo <= value < cs_hi):
                        continue
                    data = memory.memory.try_read(value, 0x60)
                    if data is None:
                        continue
                    for h in range(0, 0x60, 8):
                        if unpack_from("<Q", data, h)[0] == klass:
                            layout = memory.cp_layout(value, h)
                            if layout:
                                return value, h, layout
                return None
            return stop

        lo, hi = self.code_range
        for slot in _slot_order():
            entry = self.memory.ptr(vtable + slot * 8)
            if not lo <= entry < hi:
                continue
            found = self.emulator.run(entry, klass, stop_for(klass))
            if found:
                return slot, found
        raise LayoutError("no Klass virtual method yields a constant pool")

    def symbol(self, pool, index, cp):
        tags, symbols, header, utf8_tag = cp
        tag_base = self.memory.ptr(pool + tags)
        if not 0 < index < self.memory.u32(tag_base):
            return None
        if self.memory.read(tag_base + 4 + index, 1)[0] != utf8_tag:
            return None
        address = self.memory.ptr(pool + symbols + 8 * index) & ~1
        length = self.memory.u16(address)
        return self.memory.read(address + header, length).decode("utf-8", "replace")

    # -- field array ---------------------------------------------------------
    def find_field_array(self, klass, pool, cp, slots):
        """Emulate Klass virtuals until a register holds this class's FieldInfo array."""
        memory = self.memory
        cs_lo, cs_hi = self.class_space, self.class_space + _CLASS_SPACE_SIZE

        def utf8(index):
            try:
                return self.symbol(pool, index, cp)
            except MemError:
                return None

        def stop(registers):
            for value in registers:
                if not value or value & 1 or value < 0x10000 or cs_lo <= value < cs_hi:
                    continue
                head = memory.try_read(value, 4 + 2 * 12)
                if head is None:
                    continue
                length = unpack_from("<I", head)[0]
                if not 6 <= length <= 0x40000:
                    continue
                words = unpack_from("<12H", head, 4)
                window = words[:min(10, length)]
                symbols = {i: utf8(w) for i, w in enumerate(window) if w}
                names = [i for i, s in symbols.items() if s and _IDENTIFIER.fullmatch(s)
                         and not _FIELD_TYPE.fullmatch(s)]
                types = [i for i, s in symbols.items() if s and _FIELD_TYPE.fullmatch(s)]
                offsets = [i for i, w in enumerate(window) if w & 3 == 1 and w >> 2 >= 12]
                if names and types and offsets:
                    return value
            return None

        vtable = memory.ptr(klass)
        lo, hi = self.code_range
        for slot in slots:
            entry = memory.ptr(vtable + slot * 8)
            if not lo <= entry < hi:
                continue
            array = self.emulator.run(entry, klass, stop)
            if array:
                return slot, array
        raise LayoutError("no Klass virtual method yields a field array")

    def derive_field_record(self, array, pool, cp):
        """Identify FieldInfo word positions on java.lang.Class."""
        memory = self.memory
        length = memory.u32(array)
        words = unpack_from(f"<{length}H", memory.read(array + 4, 2 * length))
        for stride in range(6, 13):
            for name_pos in range(stride):
                for sig_pos in range(stride):
                    if sig_pos == name_pos:
                        continue
                    records = []
                    for start in range(0, length - stride + 1, stride):
                        name = self.symbol(pool, words[start + name_pos], cp)
                        sig = self.symbol(pool, words[start + sig_pos], cp)
                        if not name or not sig or not _IDENTIFIER.fullmatch(name) \
                                or not _FIELD_TYPE.fullmatch(sig):
                            break
                        records.append((start, name, sig))
                    count = len(records)
                    # Java fields come first; VM-injected fields and generic
                    # signature indexes follow them in the same array.
                    if count < len(_CLASS_FIELD_FLAGS) or count * stride > length:
                        continue
                    names = {r[1]: r[0] for r in records}
                    if not all(n in names for n in _CLASS_FIELD_FLAGS):
                        continue
                    flag_pos = [p for p in range(stride) if all(
                        words[names[n] + p] & 0xff == f & 0xff for n, f in _CLASS_FIELD_FLAGS.items())]
                    offset_pos = [p for p in range(stride) if all(
                        words[s + p] & 3 == 1 and words[s + p] >> 2 >= 12 for s, _, _ in records)]
                    if len(flag_pos) != 1 or len(offset_pos) != 1:
                        continue
                    rest = [p for p in range(stride)
                            if p not in (name_pos, sig_pos, flag_pos[0], offset_pos[0])]
                    initval = self._initval_position(words, records, rest, flag_pos[0])
                    return dict(stride=stride, name=name_pos, signature=sig_pos,
                                flags=flag_pos[0], offset=offset_pos[0], initval=initval,
                                count=count, records=records, words=words)
        raise LayoutError("FieldInfo layout of java.lang.Class not recognised")

    def _initval_position(self, words, records, positions, flag_pos):
        """ConstantValue indexes are set only on static final fields."""
        best = []
        for p in positions:
            values = [(words[s + p], words[s + flag_pos]) for s, _, _ in records]
            if any(v for v, _ in values) and all(not v or f & 0x18 == 0x18 for v, f in values):
                best.append(p)
        if len(best) != 1:
            raise LayoutError(f"FieldInfo initial-value slot is ambiguous: {best}")
        return best[0]

    # -- driver ----------------------------------------------------------------
    def run(self, sha):
        raw = self.klass_candidates()
        k_mirror, m_klass = self.derive_mirror(raw)
        mirror_of = {}
        for k, data in raw.items():
            m = unpack_from("<Q", data, k_mirror)[0]
            if m and not m & 7 and m < _NARROW_LIMIT:
                back = self.memory.try_read(m + m_klass, 8)
                if back and unpack_from("<Q", back)[0] == k:
                    mirror_of[k] = m
        klasses = set(mirror_of)
        raw = {k: raw[k] for k in klasses}
        shift, class_klass = self.derive_narrow_shift(klasses, mirror_of)
        k_super, _ = self.derive_super(raw, klasses)
        k_loader, k_next, cld_classes = self.derive_loader_lists(raw, klasses)
        k_element = self.derive_array_element(raw, klasses, {k_super, k_next})

        slot_cp, (pool, holder, cp) = self.find_constant_pool(class_klass)
        slots = [s for s in _slot_order() if s != slot_cp]
        slot_fields, array = self.find_field_array(class_klass, pool, cp, slots)
        record = self.derive_field_record(array, pool, cp)

        count_votes = [o for o in range(0, _KLASS_SCAN, 2)
                       if unpack_from("<H", raw[class_klass], o)[0] == record["count"]]
        field_count = self._confirm_field_count(raw, klasses, count_votes, slot_cp,
                                                slot_fields, record, cp)

        def field_offset(name):
            start = next(s for s, n, _ in record["records"] if n == name)
            return record["words"][start + record["offset"]] >> 2

        mirror_name = field_offset("name")
        mirror_loader = field_offset("classLoader")
        self.shift = shift
        string_klass = self._string_klass(mirror_of, mirror_name)
        string_fields = self._fields_of(string_klass, slot_cp, slot_fields, record, cp) or {}
        if "value" not in string_fields or "coder" not in string_fields:
            raise LayoutError("java.lang.String value/coder fields not found")
        self.string_value = string_fields["value"][0]
        self.string_coder = string_fields["coder"][0]
        loader_klass, loader_fields = self._class_loader(raw, klasses, mirror_of, mirror_name,
                                                         slot_cp, slot_fields, record, cp)
        scl = loader_fields.get("scl")
        if scl is None:
            raise LayoutError("java.lang.ClassLoader.scl was not found")
        loader_data = self._loader_data_field(mirror_of, mirror_loader, k_loader, raw, shift)

        return Layout(
            jvm_sha256=sha, narrow_shift=shift,
            klass_next=k_next, klass_loader_data=k_loader, klass_mirror=k_mirror,
            klass_super=k_super, klass_array_element=k_element, klass_field_count=field_count,
            mirror_klass=m_klass, mirror_name=mirror_name, mirror_class_loader=mirror_loader,
            string_value=self.string_value, string_coder=self.string_coder,
            loader_data_classes=cld_classes, class_loader_data=loader_data,
            class_loader_scl=scl, cp_tags=cp[0], cp_holder=holder, cp_symbols=cp[1], cp_utf8_tag=cp[3],
            symbol_header=cp[2], slot_constant_pool=slot_cp, slot_field_array=slot_fields,
            field_stride=record["stride"], field_flags=record["flags"],
            field_name=record["name"], field_signature=record["signature"],
            field_offset=record["offset"], field_initval=record["initval"])

    def _fields_of(self, klass, slot_cp, slot_fields, record, cp, count=None):
        found = self.find_constant_pool_at(klass, slot_cp)
        if not found:
            return None
        pool, _, _ = found
        got = self.find_field_array(klass, pool, cp, [slot_fields])
        _, array = got
        memory = self.memory
        length = memory.u32(array)
        words = unpack_from(f"<{length}H", memory.read(array + 4, 2 * length))
        out = {}
        stride = record["stride"]
        for start in range(0, length - stride + 1, stride):
            if count is not None and start // stride >= count:
                break
            name = self.symbol(pool, words[start + record["name"]], cp)
            sig = self.symbol(pool, words[start + record["signature"]], cp)
            if not name or not sig or not _FIELD_TYPE.fullmatch(sig):
                break
            out[name] = (words[start + record["offset"]] >> 2, words[start + record["flags"]], sig)
        return out

    def find_constant_pool_at(self, klass, slot):
        entry = self.memory.ptr(self.memory.ptr(klass) + slot * 8)
        cs_lo, cs_hi = self.class_space, self.class_space + _CLASS_SPACE_SIZE

        def stop(registers):
            for value in registers:
                if (not value or value == klass or value & 7 or value < _NARROW_LIMIT
                        or cs_lo <= value < cs_hi):
                    continue
                data = self.memory.try_read(value, 0x60)
                if data is None:
                    continue
                for h in range(0, 0x60, 8):
                    if unpack_from("<Q", data, h)[0] == klass:
                        layout = self.cp_layout(value, h)
                        if layout:
                            return value, h, layout
            return None

        return self.emulator.run(entry, klass, stop)

    def _confirm_field_count(self, raw, klasses, offsets, slot_cp, slot_fields, record, cp):
        sample = [k for k in list(klasses)[::max(1, len(klasses) // 60)]
                  if unpack_from("<i", raw[k], 8)[0] > 0][:25]
        alive = set(offsets)
        checked = 0
        for k in sample:
            if not alive or len(alive) == 1 and checked >= 4:
                break
            try:
                fields_ = self._fields_of(k, slot_cp, slot_fields, record, cp)
            except (LayoutError, MemError, TypeError):
                continue
            if fields_ is None:
                continue
            checked += 1
            alive = {o for o in alive if unpack_from("<H", raw[k], o)[0] == len(fields_)}
        if len(alive) != 1:
            raise LayoutError(f"field count offset is ambiguous: {sorted(map(hex, alive))}")
        return alive.pop()

    def _class_loader(self, raw, klasses, mirror_of, mirror_name, slot_cp, slot_fields,
                      record, cp):
        for k in klasses:
            if unpack_from("<i", raw[k], 8)[0] <= 0:
                continue
            name = self._mirror_name(mirror_of[k], mirror_name)
            if name == "java.lang.ClassLoader":
                return k, {n: v[0] for n, v in
                           (self._fields_of(k, slot_cp, slot_fields, record, cp) or {}).items()}
        raise LayoutError("java.lang.ClassLoader has no cached mirror name")

    def _string_klass(self, mirror_of, mirror_name):
        votes = Counter()
        mirrors = list(mirror_of.values())
        for m in mirrors[::max(1, len(mirrors) // 300)]:
            raw = self.memory.try_read(m + mirror_name, 4)
            ref = unpack_from("<I", raw)[0] << self.shift if raw else 0
            head = self.memory.try_read(ref + 8, 4) if ref else None
            if head:
                votes[unpack_from("<I", head)[0] << self.shift] += 1
        if not votes:
            raise LayoutError("no class mirror has a cached name")
        klass = votes.most_common(1)[0][0]
        if klass not in mirror_of:
            raise LayoutError("class names are not java.lang.String objects")
        return klass

    def _mirror_name(self, mirror, offset):
        raw = self.memory.try_read(mirror + offset, 4)
        if not raw:
            return None
        ref = unpack_from("<I", raw)[0] << self.shift
        if not ref:
            return None
        value_raw = self.memory.try_read(ref + self.string_value, 4)
        coder_raw = self.memory.try_read(ref + self.string_coder, 1)
        if not value_raw or not coder_raw:
            return None
        value, coder = unpack_from("<I", value_raw)[0] << self.shift, coder_raw[0]
        array = self.memory.try_read(value + 12, 4)
        if not array or coder > 1:
            return None
        length = unpack_from("<I", array)[0]
        if length > 0x1000:
            return None
        body = self.memory.try_read(value + 16, length)
        if body is None:
            return None
        return body.decode("utf-16-le" if coder else "latin-1", "replace")

    def _loader_data_field(self, mirror_of, mirror_loader, k_loader, raw, shift):
        votes = Counter()
        for k, m in list(mirror_of.items())[::50]:
            ref = self.memory.u32(m + mirror_loader) << shift
            if not ref:
                continue
            cld = unpack_from("<Q", raw[k], k_loader)[0]
            obj = self.memory.try_read(ref, 0x100)
            if obj is None:
                continue
            for o in range(8, 0x100, 8):
                if unpack_from("<Q", obj, o)[0] == cld:
                    votes[o] += 1
        if not votes:
            raise LayoutError("ClassLoader.loader_data field not found")
        return votes.most_common(1)[0][0]


def discover(process):
    """Measure the layout of the running JVM from scratch."""
    return _Discovery(process).run(jvm_sha256(process))


def load(process, cache=DEFAULT_CACHE, rediscover=True):
    """Return the cached layout for this jvm.dll, discovering and saving it if needed."""
    sha = jvm_sha256(process)
    stored = {}
    if cache and Path(cache).is_file():
        stored = json.loads(Path(cache).read_text(encoding="utf-8"))
    entry = stored.get(sha)
    if entry and entry.get("version") == LAYOUT_VERSION:
        layout = Layout.from_json(entry)
        if validate(process, layout):
            return layout
    if not rediscover:
        raise LayoutError(f"no valid cached layout for jvm.dll {sha}")
    layout = _Discovery(process).run(sha)
    if cache:
        stored[sha] = layout.to_json()
        Path(cache).parent.mkdir(parents=True, exist_ok=True)
        Path(cache).write_text(json.dumps(stored, indent=2, sort_keys=True) + "\n",
                               encoding="utf-8")
    return layout


def validate(process, layout):
    """Cheap consistency check of a cached layout against the live process."""
    try:
        from .hotspot import system_loader_classes
        classes = system_loader_classes(process, layout)
        return len(classes) > 100
    except (LayoutError, MemError, ValueError, LookupError):
        return False
