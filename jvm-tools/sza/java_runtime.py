"""Read fields, methods and object references from the measured JVM layout."""
import re
from dataclasses import dataclass
from struct import pack

from unicorn import Uc, UcError, UC_ARCH_X86, UC_MODE_64, UC_HOOK_MEM_UNMAPPED, UC_HOOK_MEM_WRITE
from unicorn.x86_const import (
    UC_X86_REG_GS_BASE, UC_X86_REG_R8, UC_X86_REG_R9, UC_X86_REG_R10, UC_X86_REG_R11,
    UC_X86_REG_R12, UC_X86_REG_R13, UC_X86_REG_R14, UC_X86_REG_R15, UC_X86_REG_RAX,
    UC_X86_REG_RBP, UC_X86_REG_RBX, UC_X86_REG_RCX, UC_X86_REG_RDI, UC_X86_REG_RDX,
    UC_X86_REG_RFLAGS, UC_X86_REG_RIP, UC_X86_REG_RSI, UC_X86_REG_RSP,
)

_ARENA = 0x100000000000  # private stack page for the emulated helpers
# Each mapped game page is its own Unicorn region and mem_map slows down as they
# accumulate; past this many the machine is rebuilt (the page cache stays).
_MACHINE_PAGES = 512
_CLEARED = (UC_X86_REG_RAX, UC_X86_REG_RBX, UC_X86_REG_RDX, UC_X86_REG_RSI, UC_X86_REG_RDI,
            UC_X86_REG_RBP, UC_X86_REG_R8, UC_X86_REG_R9, UC_X86_REG_R10, UC_X86_REG_R11,
            UC_X86_REG_R12, UC_X86_REG_R13, UC_X86_REG_R14, UC_X86_REG_R15)

from .hotspot import LoadedClass, system_loader_classes
from .jvm_layout import _Emulator, _Memory, load as load_layout
from szdeob.runtime.process import MemError
from szdeob.decoder.restore_class import UnsupportedClass

_FIELD_TYPE = r"\[{0,255}(?:[BCDFIJSZ]|L[^.;\[\x00]+;)"
# Hints for the Klass vtable slot whose code passes the class's own name Symbol
# through a register (seen at 6, 8 and 32); every other slot is tried after them.
_NAME_SLOT_HINTS = (6, 8, 32)
_NAME_SLOT_LIMIT = 64
_SYMBOL_TEXT = re.compile(rb"[A-Za-z0-9_$/\[;\-]+")
_METHOD_DESCRIPTOR = re.compile(rf"\((?:{_FIELD_TYPE})*\)(?:V|{_FIELD_TYPE})")


@dataclass(frozen=True)
class JavaField:
    declaring_class: LoadedClass
    name: str
    descriptor: str
    flags: int
    offset: int
    constant_pool_index: int = 0

    @property
    def is_static(self):
        return bool(self.flags & 8)


@dataclass(frozen=True)
class JavaObject:
    address: int
    klass: int


@dataclass(frozen=True)
class JavaMethod:
    declaring_class: LoadedClass
    name: str
    descriptor: str
    flags: int
    runtime_code: bytes | None
    max_stack: int = 0
    max_locals: int = 0
    stack_map: bytes = b""
    handlers: tuple[tuple[int, int, int, int], ...] = ()
    address: int = 0
    const_method: int = 0


class JavaRuntime:
    """Read-only access using the current build's zero-based compressed oops.

    The process must stay open. References are snapshots and can move during GC.
    Metadata helpers run only in local Unicorn instances.
    """

    def __init__(self, process):
        self.process = process
        self.base = process.module("jvm").base
        self.layout = load_layout(process)
        self.classes = system_loader_classes(process, self.layout)
        self.by_name = {item.name.replace(".", "/"): item for item in self.classes}
        self.by_address = {item.address: item for item in self.classes}
        if not self.classes:
            raise ValueError("system loader contains no classes")
        sample = next(item for item in self.classes if not item.name.startswith("["))
        L = self.layout
        loader_data = process.ptr(sample.address + L.klass_loader_data)
        self.system_loader = self.object(process.ptr(loader_data))
        mirror = process.ptr(sample.address + L.klass_mirror)
        cached_name = process.u32(mirror + L.mirror_name) << L.narrow_shift
        self._string_klass = process.u32(cached_name + 8) << L.narrow_shift
        name_array = process.u32(cached_name + L.string_value) << L.narrow_shift
        self._string_array_klass = process.u32(name_array + 8) << L.narrow_shift
        self._fields = {}
        self._teb = None
        self._uc = None
        self._names = {}
        self._field_high = None
        self._checkpoints = {}
        self._name_slot = None

    def find_class(self, name):
        try:
            return self.by_name[name.replace(".", "/")]
        except KeyError:
            raise LookupError(f"class {name!r} is absent from the system loader") from None

    def _machine(self):
        """One Unicorn for every helper call: game pages are mapped once, on first use."""
        if self._uc is None:
            process = self.process
            machine = Uc(UC_ARCH_X86, UC_MODE_64)
            machine.mem_map(_ARENA, 0x10000)
            dirty = set()
            self._uc_pages = 0

            def populate(uc, access, address, size, value, context):
                try:
                    for page in range(address & ~4095, ((address + size - 1) & ~4095) + 1, 4096):
                        data = process.read(page, 4096)
                        uc.mem_map(page, 4096)
                        uc.mem_write(page, data)
                        self._uc_pages += 1
                    return True
                except MemError:
                    return False

            def written(uc, access, address, size, value, context):
                if not _ARENA <= address < _ARENA + 0x10000:
                    dirty.add(address & ~4095)

            machine.hook_add(UC_HOOK_MEM_UNMAPPED, populate)
            machine.hook_add(UC_HOOK_MEM_WRITE, written)
            self._uc, self._uc_dirty = machine, dirty
        return self._uc

    def _emulate(self, klass, entry, checkpoint=None, fields=False, teb=0):
        machine = self._machine()
        stack = _ARENA + 0x8008
        return_address = _ARENA + 0xf000
        machine.mem_write(_ARENA, bytes(0x10000))
        machine.mem_write(stack, pack("<Q", return_address))
        result_register = UC_X86_REG_R8 if fields else UC_X86_REG_RCX
        if checkpoint is None:
            checkpoint = return_address
            result_register = UC_X86_REG_RAX
        for register in _CLEARED:  # as on a fresh machine, so earlier calls leave no trace
            machine.reg_write(register, 0)
        machine.reg_write(UC_X86_REG_RFLAGS, 2)
        machine.reg_write(UC_X86_REG_RSP, stack)
        machine.reg_write(UC_X86_REG_RCX, _ARENA + 0x1000 if fields else klass)
        machine.reg_write(UC_X86_REG_RDX, klass if fields else 0)
        machine.reg_write(UC_X86_REG_GS_BASE, teb)
        try:
            machine.emu_start(entry, checkpoint, count=100_000)  # a timeout would start a watchdog thread per call
            stopped = machine.reg_read(UC_X86_REG_RIP)
            result = machine.reg_read(result_register)
        finally:
            for page in self._uc_dirty:  # pages the helper wrote are reread from the game next time
                machine.mem_unmap(page, 4096)
                self._uc_pages -= 1
            self._uc_dirty.clear()
            if self._uc_pages > _MACHINE_PAGES:
                self._uc = None
        if stopped != checkpoint:
            raise ValueError("metadata helper did not reach its measured checkpoint")
        return result

    def declared_fields(self, klass):
        if isinstance(klass, str):
            klass = self.find_class(klass)
        if self.process.i32(klass.address + 8) < 0:
            return ()
        if klass.address in self._fields:
            return self._fields[klass.address]
        process = self.process
        L = self.layout
        count = process.u16(klass.address + L.klass_field_count)
        if count == 0:
            return ()
        pool = self.constant_pool(klass)
        tags = process.ptr(pool + L.cp_tags)
        tag_count = process.u32(tags)

        def is_symbol(index):
            return 0 < index < tag_count and process.u8(tags + 4 + index) == L.cp_utf8_tag

        def stop(registers):
            for value in registers:
                if not value or value & 1 or value < 0x10000:
                    continue
                try:
                    length = process.u32(value)
                    words = process.unpack(value + 4, f"<{L.field_stride}H")
                except MemError:
                    continue
                packed = words[L.field_offset]
                if (count * L.field_stride <= length <= 0x40000 and packed & 3 == 1
                        and packed >> 2 >= 12 and is_symbol(words[L.field_name])
                        and is_symbol(words[L.field_signature])):
                    return value
            return None

        entry = process.ptr(process.ptr(klass.address) + L.slot_field_array * 8)
        array = self._emulator().run(entry, klass.address, stop)
        if not array:
            raise ValueError("could not decode the field array with available thread contexts")
        result = []
        stride = 2 * L.field_stride
        rows = [process.unpack(array + 4 + index * stride, f"<{L.field_stride}H") for index in range(count)]
        high = self._field_offset_high(klass, rows)
        for words in rows:
            packed = words[L.field_offset] | (words[high] << 16 if high is not None else 0)
            offset = packed >> 2
            if packed & 3 != 1 or offset < 12:
                raise ValueError("unsupported field offset representation")
            result.append(JavaField(klass, self._pool_symbol(pool, words[L.field_name]),
                                    self._pool_symbol(pool, words[L.field_signature]),
                                    words[L.field_flags], offset, words[L.field_initval]))
        self._fields[klass.address] = tuple(result)
        return self._fields[klass.address]

    def _field_offset_high(self, klass, rows):
        """Record word holding the high half of field offsets, or None when not needed.

        HotSpot packs an offset as (offset << 2) | 1 into a low and a high u16; the
        protector moved the high one. Only fields at 16 KB or more use it, so it is
        found on such a class: the one spare word that makes every offset unique
        and keeps instance fields inside the object.
        """
        L = self.layout
        instance_size = self.process.i32(klass.address + 8)

        def offsets(high):
            static, instance = [], []
            for words in rows:
                packed = words[L.field_offset] | (words[high] << 16 if high is not None else 0)
                (static if words[L.field_flags] & 8 else instance).append(packed >> 2)
            return static, instance

        def consistent(high):
            static, instance = offsets(high)
            return (len(set(static)) == len(static) and len(set(instance)) == len(instance)
                    and all(12 <= offset < instance_size for offset in instance))

        # shortcut: statics alone past 16 KB are caught only when they collide; measure
        # the high word in jvm_layout once such a class turns up.
        if instance_size <= 0x4000 and consistent(None):
            return None
        if self._field_high is None:
            taken = {L.field_flags, L.field_name, L.field_signature, L.field_offset, L.field_initval}
            fits = [word for word in range(L.field_stride) if word not in taken and consistent(word)]
            if len(fits) != 1:
                raise ValueError(f"cannot find the high field-offset word of {klass.name}: candidates {fits}")
            self._field_high = fits[0]
        if not consistent(self._field_high):
            raise ValueError(f"field offsets of {klass.name} disagree with the high offset word")
        return self._field_high

    def declared_methods(self, klass, *, include_code=True):
        """Read method metadata and optionally the JVM's protected code bytes."""
        if isinstance(klass, str):
            klass = self.find_class(klass)
        process = self.process
        address = klass.address
        if process.i32(address + 8) < 0:
            return ()
        count = process.u32(address + 0x130)
        if not count:
            return ()
        if count > 0xffff:
            raise ValueError("method count exceeds classfile limit")
        vtable = process.ptr(address)
        array = self._emulate(address, process.ptr(vtable + 21 * 8), self.base + 0x1cd3a7d)
        if not array or process.u32(array) != count:
            raise ValueError("method array disagrees with Klass method count")

        key = (process.u32(0x7ffe0270) * 0xffff8679) & 0xffffffff
        name_mask = ((key + 0x6702) & 0xffffffff) ^ 0x58f7
        result = []
        seen = set()
        for method in process.unpack(array + 8, f"<{count}Q"):
            const_method = process.ptr(method + 0x28)
            pool = process.ptr(const_method + 0x40)
            if process.ptr(pool + 0x28) != address:
                raise ValueError("method constant-pool holder disagrees with Klass")
            encoded_name = process.u16(const_method + 0x38)
            decoded_name = ((key + 0x11b1) & 0xffff) ^ encoded_name
            decoded_name = (decoded_name + key + 0xffffd6f5) & 0xffffffff
            name_index = ((((key + 0xffffda9b) & 0xffffffff) ^ decoded_name) - name_mask) & 0xffff
            descriptor_index = self._emulate(method, self.base + 0xefd9c0) & 0xffff
            name = self._pool_symbol(pool, name_index)
            descriptor = self._pool_symbol(pool, descriptor_index)
            if (not name or not _METHOD_DESCRIPTOR.fullmatch(descriptor)
                    or (name, descriptor) in seen):
                raise ValueError(f"invalid or duplicate method in {klass.name}: {name}{descriptor}")
            seen.add((name, descriptor))
            if process.u16(const_method + 0x10) & 0x40:
                continue  # overpass: generated by the VM (DefaultMethods), not in the class file

            flags = process.u16(method + 0x10)
            code = None
            max_stack = max_locals = 0
            stack_map = b""
            handlers = ()
            if include_code and not flags & 0x0500:  # native or abstract
                length = self._emulate(method, self.base + 0xcc42a0) & 0xffff
                size = process.u32(const_method + 0xc) * 8
                if not length or length + 0x48 > size:
                    raise ValueError(f"invalid code size for {klass.name}.{name}{descriptor}")
                code = process.read(const_method + 0x48, length)
                max_stack = process.u16(const_method + 0xa)
                max_locals = process.u16(const_method + 0x36)
                table = process.ptr(const_method + 0x18)
                if table:
                    stack_map = process.read(table + 4, process.u32(table))
                metadata_flags = process.u16(const_method + 0x10)
                if metadata_flags & 8:
                    if metadata_flags & ~0x7ff:
                        raise ValueError(f"unsupported exception-table layout for {klass.name}.{name}{descriptor}")
                    # Walk the ConstMethod tail back from its end as HotSpot 9 does:
                    # annotation pointers, generic signature index, method
                    # parameters (4-byte elements), checked exceptions (2-byte).
                    annotations = bin(metadata_flags & 0x780).count("1")
                    end = const_method + size - 8 * annotations - 2
                    if metadata_flags & 0x10:
                        end -= 2
                    if metadata_flags & 0x20:
                        end -= 4 * process.u16(end) + 2
                    if metadata_flags & 0x02:
                        end -= 2 * process.u16(end) + 2
                    count = process.u16(end)
                    start = end - count * 8
                    if start < const_method + 0x48 + length:
                        raise ValueError(f"invalid exception table for {klass.name}.{name}{descriptor}")
                    handlers = tuple(process.unpack(offset, "<4H")
                                     for offset in range(start, end, 8))
            result.append(JavaMethod(klass, name, descriptor, flags, code,
                                     max_stack, max_locals, stack_map, handlers,
                                     method, const_method))
        return tuple(result)

    def code_reference_index(self, klass):
        """Return the operand decoder for ordinary live field and invoke instructions."""
        process = self.process
        pool = self.constant_pool(klass)
        cache = process.ptr(pool + 0x40)
        if cache and process.ptr(cache + 8) != pool:
            raise ValueError("constant-pool cache belongs to a different pool")
        count = process.u32(cache) if cache else 0
        if count > 0x10000:
            raise ValueError("constant-pool cache exceeds the supported index range")
        entries = process.read(cache + 0x10, count * 32) if count else b""
        reference_map = process.ptr(pool + 0x30)
        reference_count = process.u32(reference_map) if reference_map else 0
        if reference_count > 0x10000:
            raise ValueError("resolved reference map exceeds the supported index range")
        references = (process.unpack(reference_map + 4, f"<{reference_count}H")
                      if reference_count else ())

        def reference_index(opcode, operand):
            if not cache:
                # Loaded but not linked yet: the Rewriter has not run, so operands
                # are still big-endian constant-pool indices.
                return int.from_bytes(operand, "big")
            if opcode == 0x12:
                index = int.from_bytes(operand, "little")
                if index >= len(references) or not references[index]:
                    raise UnsupportedClass("runtime_cache", f"missing resolved reference {index}")
                return references[index]
            if not 0xb2 <= opcode <= 0xb9:
                return int.from_bytes(operand, "big")
            index = int.from_bytes(operand, "little")
            if index >= count:
                raise UnsupportedClass("runtime_cache", f"missing cache entry {index}")
            start = index * 32 + 0x10
            cp_index = int.from_bytes(entries[start:start + 2], "little")
            if not cp_index:
                raise UnsupportedClass("runtime_cache", f"invalid cache entry {index}")
            return cp_index

        return reference_index

    def constant_pool(self, klass):
        if isinstance(klass, str):
            klass = self.find_class(klass)
        process = self.process
        address = klass.address
        L = self.layout
        vtable = process.ptr(address)

        def stop(registers):
            for value in registers:
                if value >= 1 << 35 and not value & 7 and value != address:
                    try:
                        if process.ptr(value + L.cp_holder) == address:
                            return value
                    except MemError:
                        continue
            return None

        pool = self._emulator().run(process.ptr(vtable + L.slot_constant_pool * 8), address, stop)
        if not pool:
            raise ValueError("constant-pool accessor yielded no pool for this Klass")
        return pool

    def _symbol_text(self, value):
        """Text of a Symbol at value if it looks like a class name, else None."""
        if not 0x10000 < value < 1 << 47:
            return None
        try:
            length = self.process.u16(value)
            if not 1 <= length <= 512:
                return None
            text = self.process.read(value + self.layout.symbol_header, length)
        except MemError:
            return None
        return text.decode() if _SYMBOL_TEXT.fullmatch(text) else None

    def _first_symbol(self, address, slot):
        def stop(registers):
            for value in registers:
                text = self._symbol_text(value)
                if text:
                    return text
            return None
        entry = self.process.ptr(self.process.ptr(address) + slot * 8)
        return self._emulator().run(entry, address, stop)

    def _klass_name_slot(self):
        """The vtable slot whose code yields the Klass name, proven on loaded classes."""
        if self._name_slot is None:
            known = [c for c in self.classes if not c.name.startswith("[")][:3]
            order = list(_NAME_SLOT_HINTS) + [s for s in range(_NAME_SLOT_LIMIT) if s not in _NAME_SLOT_HINTS]
            for slot in order:
                if all(self._first_symbol(c.address, slot) == c.name.replace(".", "/") for c in known):
                    self._name_slot = slot
                    break
            else:
                raise ValueError("no Klass vtable slot yields the class name")
        return self._name_slot

    def klass_name(self, address):
        """Internal name of any instance Klass, bootstrap (JDK) ones included.

        The protector hides Klass::_name; the JVM's own code decodes it, so it is
        run in the emulator until the name Symbol reaches a register.
        """
        loaded = self.by_address.get(address)
        if loaded:
            return loaded.name.replace(".", "/")
        if address not in self._names:
            self._names[address] = self._first_symbol(address, self._klass_name_slot())
        return self._names[address]

    def _loaded(self, address):
        return self.by_address.get(address) or LoadedClass(address, self.klass_name(address) or f"<Klass {address:#x}>")

    def _emulator(self):
        # Fresh page cache per call: heap and metadata change between reads.
        emulator = _Emulator(_Memory(self.process), self._checkpoints)
        emulator.teb = self._teb
        return _TebKeeper(self, emulator)

    def _pool_symbol(self, pool, index):
        process = self.process
        L = self.layout
        tags = process.ptr(pool + L.cp_tags)
        if not 0 < index < process.u32(tags) or process.u8(tags + 4 + index) != L.cp_utf8_tag:
            raise ValueError(f"invalid constant-pool symbol index {index}")
        pointer = process.ptr(pool + L.cp_symbols + index * 8) & ~1
        return process.read(pointer + L.symbol_header, process.u16(pointer)).decode("utf-8")

    def object(self, address):
        if not address:
            return None
        return JavaObject(address, self.process.u32(address + 8) << 3)

    def _field(self, klass, name, descriptor, static):
        seen = set()
        while klass.address not in seen:
            seen.add(klass.address)
            matches = [field for field in self.declared_fields(klass)
                       if field.name == name and (descriptor is None or field.descriptor == descriptor)]
            if matches:
                if len(matches) != 1:
                    raise ValueError("ambiguous field, supply its descriptor")
                field = matches[0]
                if field.is_static != static:
                    raise ValueError("field static modifier disagrees with the requested access")
                return field
            parent = self.process.ptr(klass.address + 0xc0)
            if not parent:
                break
            klass = self._loaded(parent)
        raise LookupError(f"field {name!r} was not found")

    def read_static(self, class_name, name, descriptor=None):
        field = self._field(self.find_class(class_name), name, descriptor, True)
        mirror = self.process.ptr(field.declaring_class.address + 0x98)
        if not mirror:
            raise ValueError("declaring class has no mirror")
        return self._value(mirror + field.offset, field.descriptor)

    def read_field(self, obj, name, descriptor=None):
        if isinstance(obj, int):
            obj = self.object(obj)
        if obj is None:
            raise ValueError("cannot read a field of null")
        if self.process.u32(obj.address + 8) << 3 != obj.klass:
            raise ValueError("object header changed, obtain a fresh reference")
        klass = self._loaded(obj.klass)
        field = self._field(klass, name, descriptor, False)
        return self._value(obj.address + field.offset, field.descriptor)

    def _value(self, address, descriptor):
        primitives = {"Z": "B", "B": "b", "C": "H", "S": "h",
                      "I": "i", "J": "q", "F": "f", "D": "d"}
        if descriptor in primitives:
            value, = self.process.unpack(address, "<" + primitives[descriptor])
            if descriptor == "Z":
                return bool(value)
            if descriptor == "C":
                return chr(value)
            return value
        if descriptor.startswith(("L", "[")):
            obj = self.object(self.process.u32(address) << 3)
            if obj is not None and descriptor == "Ljava/lang/String;":
                return self.read_string(obj)
            return obj
        raise ValueError(f"unsupported field descriptor {descriptor!r}")

    def read_string(self, obj):
        if isinstance(obj, int):
            obj = self.object(obj)
        if obj is None:
            return None
        if obj.klass != self._string_klass or self.process.u32(obj.address + 8) << 3 != obj.klass:
            raise ValueError("reference is not a live java.lang.String")
        value = self.process.u32(obj.address + 12) << 3
        coder = self.process.u8(obj.address + 20)
        if not value or coder not in (0, 1):
            raise ValueError("invalid String layout")
        if self.process.u32(value + 8) << 3 != self._string_array_klass:
            raise ValueError("String value is not a byte array")
        length = self.process.u32(value + 12)
        if length > 16 * 1024 * 1024 or (coder and length % 2):
            raise ValueError("invalid String byte-array length")
        return self.process.read(value + 16, length).decode("utf-16-le" if coder else "latin-1")


class _TebKeeper:
    """Run an emulation and remember the thread environment that worked."""

    def __init__(self, runtime, emulator):
        self.runtime, self.emulator = runtime, emulator

    def run(self, entry, rcx, stop):
        value = self.emulator.run(entry, rcx, stop)
        if value:
            self.runtime._teb = self.emulator.teb
        return value
