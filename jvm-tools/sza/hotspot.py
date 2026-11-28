"""Read loaded Java classes from the live Windows x64 STALZONE JVM."""
from dataclasses import dataclass
from struct import unpack_from

from szdeob.runtime.process import MemError
from szdeob.runtime.winapi import MEM_RESERVE


_CLASS_SPACE_SIZE = 1 << 30
_NARROW_ADDRESS_LIMIT = 1 << 35
# Layout of the first analysed build. The readers below take their offsets from
# sza.jvm_layout, which measures them on the running process; these names stay
# only for older callers.
_KLASS_NEXT_LINK = 0x10
_KLASS_LOADER_DATA = 0x30
_KLASS_MIRROR = 0x98
_ARRAY_ELEMENT_KLASS = 0xE8
_MIRROR_NAME = 0x14
_MIRROR_CLASS_LOADER = 0x1C
_MIRROR_KLASS = 0x50
_CLASS_LOADER_SCL = 0x74
_CLASS_LOADER_DATA = 0x40
_LOADER_DATA_KLASSES = 0x30


@dataclass(frozen=True)
class LoadedClass:
    address: int
    name: str


def _read_string(process, address, L=None):
    value_offset, coder_offset = (L.string_value, L.string_coder) if L else (12, 20)
    string_type = process.u32(address + 8)
    value = process.u32(address + value_offset)
    coder = process.u8(address + coder_offset)
    if not value or coder not in (0, 1):
        raise ValueError("invalid java.lang.String in class mirror")
    array = value << 3
    array_type, length = process.unpack(array + 8, "<II")
    if not 0 < length <= 0x20000:
        raise ValueError("invalid class name length")
    encoding = "utf-16-le" if coder else "latin-1"
    return process.read(array + 16, length).decode(encoding), (string_type, array_type)


def _find_class_loader(process, jvm, L):
    # Bootstrap metadata begins in the committed prefix of the reserved
    # compressed class space. Match the ClassLoader mirror by its Java name.
    mirror_span = max(L.mirror_klass, L.mirror_name) + 8
    for region in process.regions(end=_NARROW_ADDRESS_LIMIT):
        if (region.kind != "private" or region.state != MEM_RESERVE
                or region.end - region.alloc_base != _CLASS_SPACE_SIZE):
            continue
        base = region.alloc_base
        committed = process.region_at(base)
        if not committed or not committed.readable:
            continue
        data = process.read(base, min(committed.size, 1 << 20))
        words = memoryview(data).cast("Q")
        for index, vtable in enumerate(words[:-(L.klass_mirror // 8) - 1]):
            if not jvm.base <= vtable < jvm.end:
                continue
            offset = index * 8
            if unpack_from("<i", data, offset + 8)[0] <= 0:
                continue
            mirror = words[index + L.klass_mirror // 8]
            if not 0 < mirror < _NARROW_ADDRESS_LIMIT or mirror % 8:
                continue
            try:
                header = process.read(mirror, mirror_span)
                if unpack_from("<Q", header, L.mirror_klass)[0] != base + offset:
                    continue
                name = unpack_from("<I", header, L.mirror_name)[0]
                if not name:
                    continue
                name, string_types = _read_string(process, name << L.narrow_shift, L)
                if name == "java.lang.ClassLoader":
                    loader_data = words[index + L.klass_loader_data // 8]
                    if loader_data and process.ptr(loader_data) == 0:
                        return base + offset, unpack_from("<I", header, 8)[0], string_types
            except (MemError, ValueError):
                continue
    raise ValueError("java.lang.ClassLoader was not found in the STALZONE class space")


def _array_name(address, names, elements):
    dimensions = 0
    while address in elements:
        address = elements[address]
        dimensions += 1
        if dimensions > 255:
            raise ValueError("invalid array class hierarchy")
    if address not in names:
        raise ValueError(f"array component has no loaded class at {address:#x}")
    return "[" * dimensions + "L" + names[address] + ";"


def _read_classes(process, jvm, L):
    class_loader, mirror_type, string_types = _find_class_loader(process, jvm, L)
    mirror = process.ptr(class_loader + L.klass_mirror)
    loader_ref = process.u32(mirror + L.class_loader_scl)
    if not loader_ref:
        raise ValueError("the system class loader has not been initialized")
    loader = loader_ref << L.narrow_shift
    loader_data = process.ptr(loader + L.class_loader_data)
    if not loader_data or process.ptr(loader_data) != loader:
        raise ValueError("system class loader and ClassLoaderData do not agree")

    head = process.ptr(loader_data + L.loader_data_classes)
    klass_span = max(L.klass_mirror, L.klass_loader_data, L.klass_next) + 8
    mirror_span = max(L.mirror_klass, L.mirror_name, L.mirror_class_loader) + 8
    address = head
    seen = set()
    names, elements = {}, {}
    while address:
        if address in seen:
            raise ValueError(f"cycle in the loaded class list at {address:#x}")
        seen.add(address)
        klass = process.read(address, klass_span)
        vtable, layout = unpack_from("<Qi", klass)
        owner = unpack_from("<Q", klass, L.klass_loader_data)[0]
        if not jvm.base <= vtable < jvm.end or owner != loader_data:
            raise ValueError(f"invalid Klass in the system class list at {address:#x}")
        mirror = unpack_from("<Q", klass, L.klass_mirror)[0]
        if mirror:
            header = process.read(mirror, mirror_span)
            if (unpack_from("<I", header, 8)[0] != mirror_type
                    or unpack_from("<I", header, L.mirror_class_loader)[0] != loader_ref
                    or unpack_from("<Q", header, L.mirror_klass)[0] != address):
                raise ValueError(f"invalid class mirror at {mirror:#x}")
            if layout < 0:
                elements[address] = process.ptr(address + L.klass_array_element)
            else:
                name_ref = unpack_from("<I", header, L.mirror_name)[0]
                if not name_ref:
                    raise ValueError(f"no cached Java name for Klass at {address:#x}")
                name, types = _read_string(process, name_ref << L.narrow_shift, L)
                if types != string_types:
                    raise ValueError(f"invalid class name reference for Klass at {address:#x}")
                names[address] = name
        address = unpack_from("<Q", klass, L.klass_next)[0]

    mirror = process.ptr(class_loader + L.klass_mirror)
    if (process.u32(mirror + L.class_loader_scl) != loader_ref
            or process.ptr(loader_data + L.loader_data_classes) != head):
        raise ValueError("the system class loader or class list changed during the read")

    classes = [LoadedClass(address, name) for address, name in names.items()]
    classes.extend(LoadedClass(address, _array_name(address, names, elements))
                   for address in elements)
    return sorted(classes, key=lambda klass: (klass.name, klass.address))


def system_loader_classes(process, layout=None):
    """Return the classes defined by the running target's system class loader.

    layout: a sza.jvm_layout.Layout; measured (or loaded from cache) when omitted.
    """
    if not process.is64:
        raise ValueError("system loader enumeration requires the Windows x64 STALZONE JVM")
    jvm = process.module("jvm")
    if jvm is None:
        raise LookupError("jvm.dll is not loaded in the target process")
    if layout is None:
        from .jvm_layout import load
        layout = load(process)

    # GC and class loading may change the structures between memory reads.
    for _ in range(3):
        try:
            return _read_classes(process, jvm, layout)
        except (MemError, ValueError) as error:
            last_error = error
    raise ValueError(f"could not read a consistent system class list: {last_error}") from last_error
