"""Write browseable class-file skeletons from live HotSpot Klass metadata."""
from struct import pack
from zipfile import ZIP_DEFLATED, ZipFile

from szdeob.decoder.class_archive import ClassArchiveDecoder, simple_constant_pool_utf8
from .hotspot import _ARRAY_ELEMENT_KLASS, _KLASS_MIRROR, _MIRROR_NAME, _read_string

_KLASS_ACCESS_FLAGS = 0xF631
_KLASS_SUPER = 0xC0
_KLASS_FLAGS = 0x90
_KLASS_INTERFACES = 0x118
_KLASS_VERSION = 0x120


class _ConstantPool:
    def __init__(self):
        self.entries = [None]
        self.indices = {}

    def utf8(self, value):
        key = ("utf8", value)
        if key not in self.indices:
            encoded = bytearray()
            utf16 = value.encode("utf-16-be", "surrogatepass")
            for offset in range(0, len(utf16), 2):
                unit = int.from_bytes(utf16[offset:offset + 2], "big")
                if 0 < unit <= 0x7F:
                    encoded.append(unit)
                elif unit <= 0x7FF:
                    encoded.extend((0xC0 | (unit >> 6), 0x80 | (unit & 0x3F)))
                else:
                    encoded.extend((0xE0 | (unit >> 12),
                                    0x80 | ((unit >> 6) & 0x3F),
                                    0x80 | (unit & 0x3F)))
            if len(encoded) > 0xFFFF:
                raise ValueError("class name is too long for a class file")
            self.indices[key] = len(self.entries)
            self.entries.append(b"\x01" + pack(">H", len(encoded)) + encoded)
        return self.indices[key]

    def class_(self, name):
        key = ("class", name)
        if key not in self.indices:
            name_index = self.utf8(name)
            self.indices[key] = len(self.entries)
            self.entries.append(b"\x07" + pack(">H", name_index))
        return self.indices[key]

    def name_and_type(self, name, descriptor):
        name_index = self.utf8(name)
        descriptor_index = self.utf8(descriptor)
        key = ("name_and_type", name_index, descriptor_index)
        if key not in self.indices:
            self.indices[key] = len(self.entries)
            self.entries.append(b"\x0c" + pack(">HH", name_index,
                                                descriptor_index))
        return self.indices[key]

    def methodref(self, owner, name, descriptor):
        class_index = self.class_(owner)
        name_and_type_index = self.name_and_type(name, descriptor)
        key = ("methodref", class_index, name_and_type_index)
        if key not in self.indices:
            self.indices[key] = len(self.entries)
            self.entries.append(b"\x0a" + pack(">HH", class_index,
                                                name_and_type_index))
        return self.indices[key]

    def encode(self):
        return pack(">H", len(self.entries)) + b"".join(self.entries[1:])


_PRIMITIVE_ARRAYS = {4: "[Z", 5: "[C", 6: "[F", 7: "[D", 8: "[B", 9: "[S", 10: "[I", 11: "[J"}


def _class_name(process, klass):
    # Primitive array Klasses rarely cache a mirror name; layout_helper holds
    # tag 3 (type array) in bits 30..31 and the BasicType in bits 8..15.
    layout = process.u32(klass + 8)
    if layout >> 30 == 3:
        return _PRIMITIVE_ARRAYS[(layout >> 8) & 0xff]
    if layout >> 30 == 2:  # object array: "[" + element descriptor
        element = _class_name(process, process.ptr(klass + _ARRAY_ELEMENT_KLASS))
        if not element:
            return None
        return "[" + (element if element.startswith("[") else f"L{element};")
    mirror = process.ptr(klass + _KLASS_MIRROR)
    if not mirror:
        return None
    name_ref = process.u32(mirror + _MIRROR_NAME)
    if not name_ref:
        return None
    name, _ = _read_string(process, name_ref << 3)
    # Array classes ("[B", "[Ljava.lang.String;") are valid resolved pool entries.
    if not name:
        raise ValueError(f"unsupported class name {name!r} at {klass:#x}")
    return name.replace(".", "/")


def _valid_method_descriptor(descriptor):
    if not descriptor.startswith("("):
        return False

    def read_type(offset, allow_void=False):
        array_type = False
        while offset < len(descriptor) and descriptor[offset] == "[":
            array_type = True
            offset += 1
        if offset >= len(descriptor):
            return None
        kind = descriptor[offset]
        if kind in "BCDFIJSZ" or (allow_void and not array_type and kind == "V"):
            return offset + 1
        if kind != "L":
            return None
        end = descriptor.find(";", offset + 1)
        if end == -1 or end == offset + 1:
            return None
        name = descriptor[offset + 1:end]
        if any(char in name for char in ".;[()"):
            return None
        return end + 1

    cursor = 1
    while cursor < len(descriptor) and descriptor[cursor] != ")":
        cursor = read_type(cursor)
        if cursor is None:
            return False
    if cursor >= len(descriptor) or descriptor[cursor] != ")":
        return False
    cursor = read_type(cursor + 1, allow_void=True)
    return cursor == len(descriptor)


def _class_file(process, loaded, name_by_address, methods=()):
    klass = loaded.address
    name = loaded.name.replace(".", "/")
    super_address = process.ptr(klass + _KLASS_SUPER)
    super_name = name_by_address.get(super_address)
    if super_address and super_name is None:
        super_name = _class_name(process, super_address) or "java/lang/Object"

    interfaces_address = process.ptr(klass + _KLASS_INTERFACES)
    interfaces = []
    if interfaces_address:
        count = process.u32(interfaces_address)
        if count > 0x1000:
            raise ValueError(f"invalid interface count on {name}: {count}")
        for index in range(count):
            interface = process.ptr(interfaces_address + 8 + index * 8)
            if not interface:
                raise ValueError(f"null interface on {name}")
            interface_name = (name_by_address.get(interface)
                              or _class_name(process, interface))
            if interface_name:
                interfaces.append(interface_name)

    flags = process.u16(klass + _KLASS_FLAGS) & _KLASS_ACCESS_FLAGS
    if flags & 0x0200:
        flags |= 0x0400
        flags &= ~0x0010
    elif not flags & 0x0400:
        flags |= 0x0020

    minor, major = process.unpack(klass + _KLASS_VERSION, "<HH")
    if not 45 <= major <= 70:
        minor, major = 0, 52

    cp = _ConstantPool()
    this_class = cp.class_(name)
    super_class = cp.class_(super_name) if super_name else 0
    interface_indices = [cp.class_(interface) for interface in interfaces]
    method_entries = []
    for method in methods:
        method_name, descriptor, access_flags = method[:3]
        attribute_index = 0
        attribute = b""
        if len(method) == 4:
            code = method[3]
            attribute_index = cp.utf8("Code")
            object_init = cp.methodref("java/lang/Object", "<init>", "()V")
            if code == "object_init":
                code = b"\x2a\xb7" + pack(">H", object_init) + b"\xb1"
            attribute = (pack(">HI", attribute_index, 12 + len(code))
                         + pack(">HHI", 1, 1, len(code)) + code
                         + pack(">HH", 0, 0))
        method_entries.append((access_flags, cp.utf8(method_name),
                               cp.utf8(descriptor), attribute))
    return (b"\xca\xfe\xba\xbe" + pack(">HH", minor, major) + cp.encode()
            + pack(">HHH", flags, this_class, super_class)
            + pack(">H", len(interface_indices))
            + b"".join(pack(">H", index) for index in interface_indices)
            + pack(">H", 0)
            + pack(">H", len(method_entries))
            + b"".join(pack(">HHHH", access, name, descriptor,
                            1 if attribute else 0) + attribute
                       for access, name, descriptor, attribute in method_entries)
            + pack(">H", 0))


def write_loaded_class_skeletons(process, path):
    """Write valid, empty class definitions for non-array system-loader classes.

    The resulting JAR preserves class names, superclass, interfaces, access flags,
    and class-file version. It deliberately does not claim to restore fields or
    methods; those require decoding the game's custom class-file stream.
    """
    from .hotspot import system_loader_classes

    loaded = [item for item in system_loader_classes(process)
              if not item.name.startswith("[")]
    name_by_address = {item.address: item.name.replace(".", "/")
                       for item in loaded}
    written = 0
    with ZipFile(path, "w", compression=ZIP_DEFLATED) as archive:
        for item in loaded:
            name = item.name
            if not name or name.startswith("/"):
                continue
            item_name = name.replace(".", "/")
            archive.writestr(item_name + ".class",
                             _class_file(process, item, name_by_address))
            written += 1
    return written


def _simple_interface_methods(process, loaded, record):
    internal_name = loaded.name.replace(".", "/")
    if not process.u16(loaded.address + _KLASS_FLAGS) & 0x0200:
        raise ValueError("the initial preview decoder supports interfaces only")

    strings = simple_constant_pool_utf8(record)
    if "Code" in strings:
        raise ValueError("interface contains Code metadata and is outside the supported subset")

    method_count = process.u32(loaded.address + 0x130)
    excluded = {internal_name, "java/lang/Object", "java.lang.Object"}
    members = [value for value in strings if value not in excluded]
    descriptors = [value for value in members if value.startswith("(")]
    names = [value for value in members if not value.startswith("(")]
    if any(not _valid_method_descriptor(value) for value in descriptors):
        raise ValueError("constant pool contains an invalid method descriptor")
    if len(names) != method_count or len(set(names)) != method_count:
        raise ValueError("constant-pool names do not match the declared method count")
    if method_count and len(set(descriptors)) == 1:
        methods = [(name, descriptors[0], 0x0401) for name in names]
    elif len(descriptors) == method_count:
        ordered = []
        for value in members:
            if value.startswith("("):
                if not ordered or ordered[-1][1] is not None:
                    raise ValueError("cannot pair interface method names and descriptors")
                ordered[-1] = (ordered[-1][0], value)
            else:
                ordered.append((value, None))
        if (len(ordered) != method_count
                or any(descriptor is None for _, descriptor in ordered)):
            raise ValueError("cannot pair interface method names and descriptors")
        methods = [(name, descriptor, 0x0401)
                   for name, descriptor in ordered]
    elif method_count == 0 and not members:
        methods = []
    else:
        raise ValueError("interface signatures do not match the declared method count")
    return methods


def write_simple_interface_preview(process, class_name, archive_path, output_path):
    """Write one supported abstract interface with signatures from its pool."""
    from .hotspot import system_loader_classes

    internal_name = class_name.replace(".", "/")
    loaded_classes = system_loader_classes(process)
    loaded = next((item for item in loaded_classes
                   if item.name.replace(".", "/") == internal_name), None)
    if loaded is None:
        raise LookupError(f"class {class_name!r} is not loaded by the system class loader")
    decoder = ClassArchiveDecoder(process)
    with ZipFile(archive_path) as archive:
        record = decoder.read_class_record(archive, internal_name)
    methods = _simple_interface_methods(process, loaded, record)

    name_by_address = {item.address: item.name.replace(".", "/")
                       for item in loaded_classes
                       if not item.name.startswith("[")}
    class_bytes = _class_file(process, loaded, name_by_address, methods)
    with ZipFile(output_path, "w", compression=ZIP_DEFLATED) as output:
        output.writestr(internal_name + ".class", class_bytes)
    return len(methods)


def write_simple_interface_previews(process, archive_path, output_path):
    """Write all loaded interfaces accepted by the simple ASCII decoder."""
    from .hotspot import system_loader_classes

    loaded_classes = system_loader_classes(process)
    name_by_address = {item.address: item.name.replace(".", "/")
                       for item in loaded_classes
                       if not item.name.startswith("[")}
    decoder = ClassArchiveDecoder(process)
    written = 0
    method_total = 0
    skipped = 0
    with ZipFile(archive_path) as source, ZipFile(
            output_path, "w", compression=ZIP_DEFLATED) as output:
        for loaded in loaded_classes:
            if (loaded.name.startswith("[")
                    or not process.u16(loaded.address + _KLASS_FLAGS) & 0x0200):
                continue
            internal_name = loaded.name.replace(".", "/")
            try:
                record = decoder.read_class_record(source, internal_name)
                methods = _simple_interface_methods(process, loaded, record)
                class_bytes = _class_file(process, loaded, name_by_address,
                                          methods)
            except (KeyError, OSError, ValueError):
                skipped += 1
                continue
            output.writestr(internal_name + ".class", class_bytes)
            written += 1
            method_total += len(methods)
    return written, method_total, skipped


def write_browseable_class_jar(process, archive_path, output_path):
    """Write all loaded class skeletons and upgrade supported interfaces."""
    from .hotspot import system_loader_classes

    loaded_classes = [item for item in system_loader_classes(process)
                      if not item.name.startswith("[")]
    name_by_address = {item.address: item.name.replace(".", "/")
                       for item in loaded_classes}
    entries = {}
    for loaded in loaded_classes:
        internal_name = loaded.name.replace(".", "/")
        entries[internal_name + ".class"] = _class_file(
            process, loaded, name_by_address)

    decoder = ClassArchiveDecoder(process)
    upgraded = 0
    method_total = 0
    skipped = 0
    with ZipFile(archive_path) as source:
        for loaded in loaded_classes:
            if not process.u16(loaded.address + _KLASS_FLAGS) & 0x0200:
                continue
            internal_name = loaded.name.replace(".", "/")
            try:
                record = decoder.read_class_record(source, internal_name)
                methods = _simple_interface_methods(process, loaded, record)
                class_bytes = _class_file(process, loaded, name_by_address,
                                          methods)
            except (KeyError, OSError, ValueError):
                skipped += 1
                continue
            entries[internal_name + ".class"] = class_bytes
            upgraded += 1
            method_total += len(methods)

    with ZipFile(output_path, "w", compression=ZIP_DEFLATED) as output:
        for entry_name, class_bytes in entries.items():
            output.writestr(entry_name, class_bytes)
    return len(entries), upgraded, method_total, skipped


def write_simple_constructor_preview(process, class_name, archive_path,
                                     output_path):
    """Write a class whose sole method is the trivial Object constructor."""
    from .hotspot import system_loader_classes

    internal_name = class_name.replace(".", "/")
    loaded = next((item for item in system_loader_classes(process)
                   if item.name.replace(".", "/") == internal_name), None)
    if loaded is None:
        raise LookupError(f"class {class_name!r} is not loaded by the system class loader")
    if process.u32(loaded.address + 0x130) != 1:
        raise ValueError("the constructor preview supports classes with one declared method")

    decoder = ClassArchiveDecoder(process)
    with ZipFile(archive_path) as archive:
        record = decoder.read_class_record(archive, internal_name)
    required = (internal_name.encode("ascii"), b"java/lang/Object",
                b"<init>", b"()V", b"Code")
    if any(value not in record.scalar_bytes for value in required):
        raise ValueError("class record does not match the supported Object constructor")
    if b"\x79" not in record.scalar_bytes:
        raise ValueError("class record has no supported invokespecial constructor call")

    jvm = process.module("jvm")
    anchor = process.ptr(loaded.address + 0xB8)
    anchor_region = process.region_at(anchor)
    if jvm is None or anchor_region is None:
        raise ValueError("could not locate live class metadata")
    method = None
    for region in process.regions():
        if (region.alloc_base != anchor_region.alloc_base
                or not region.readable):
            continue
        data = process.read(region.base, region.size)
        for offset in range(0, len(data) - 0x48, 8):
            vtable = int.from_bytes(data[offset:offset + 8], "little")
            if not jvm.base <= vtable < jvm.end:
                continue
            candidate = region.base + offset
            try:
                const_method = process.ptr(candidate + 0x28)
                constant_pool = process.ptr(const_method + 0x40)
                if process.ptr(constant_pool + 0x28) != loaded.address:
                    continue
                code = process.read(const_method + 0x48, 6)
                supported_bodies = {
                    b"\x44\xe8\x79\x00\x00\x7c",
                    b"\x05\x38\x79\x00\x0a\x7c",
                }
                if code not in supported_bodies:
                    continue
                if process.u32(candidate + 0x10) != 1:
                    continue
                method = candidate
                break
            except OSError:
                continue
        if method is not None:
            break
    if method is None:
        raise ValueError("live method is not the supported trivial Object constructor")

    name_by_address = {item.address: item.name.replace(".", "/")
                       for item in system_loader_classes(process)
                       if not item.name.startswith("[")}
    methods = [("<init>", "()V", 0x0001, "object_init")]
    class_bytes = _class_file(process, loaded, name_by_address, methods)
    with ZipFile(output_path, "w", compression=ZIP_DEFLATED) as output:
        output.writestr(internal_name + ".class", class_bytes)
    return len(methods)
