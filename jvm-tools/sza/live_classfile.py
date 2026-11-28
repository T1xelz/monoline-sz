"""Serialize a loaded class using its live declarations, pool and method bodies."""
from struct import pack, unpack_from

from .class_skeleton import _class_name
from .hotspot import _ARRAY_ELEMENT_KLASS
from szdeob.decoder.restore_class import (
    UnsupportedClass, attribute, cp_value, relocate_stack_map, translate_code, validate_pool,
)

_CLASSFILE_FIELD_FLAGS = 0x50df


def _klass_name(runtime, pointer):
    """Internal name of a Klass: a known loaded class, an array built from its
    element (layout_helper tag 2), the mirror's cached name or the decoded Klass name."""
    loaded = runtime.by_address.get(pointer)
    if loaded:
        return loaded.name.replace(".", "/")
    process = runtime.process
    if process.u32(pointer + 8) >> 30 == 2:
        element = _klass_name(runtime, process.ptr(pointer + _ARRAY_ELEMENT_KLASS))
        return element and "[" + (element if element.startswith("[") else f"L{element};")
    return _class_name(process, pointer) or runtime.klass_name(pointer)


class _LivePool:
    def __init__(self, runtime, address):
        process = self.process = runtime.process
        tags = process.ptr(address + 0x10)
        self.entries = [(0, None)] * process.u32(tags)
        if not 1 <= len(self.entries) <= 0xffff:
            raise ValueError("invalid live constant-pool size")
        tags = process.read(tags + 4, len(self.entries))
        slots = process.read(address + 0x50, 8 * len(tags))
        self.indices = {}
        for index, tag in enumerate(tags[1:], 1):
            if tag == 10:
                value = self._symbol(unpack_from("<Q", slots, 8 * index)[0])
                self.entries[index] = (1, value)
                self.indices.setdefault((1, value), index)

        for index, tag in enumerate(tags[1:], 1):
            offset = index * 8
            pointer, = unpack_from("<Q", slots, offset)
            if tag in (0, 10):
                continue
            if tag == 15:
                name = _klass_name(runtime, pointer)
                if name:
                    entry = (7, self.utf8(name.encode()))
                else:
                    # Resolved entries in this pool layout follow their source name.
                    cp_value(self.entries, index - 1, 1)
                    entry = (7, index - 1)
            elif tag in (100, 101):
                entry = (7, self.utf8(self._symbol(pointer)))
            elif tag == 18:
                entry = (8, self.utf8(self._symbol(pointer)))
            elif tag in (3, 4, 6, 7):
                entry = ({3: 11, 4: 9, 6: 10, 7: 12}[tag], unpack_from("<HH", slots, offset))
            elif tag in (5, 8, 9, 11, 16):
                width = 4 if tag in (9, 11) else 8
                entry = ({5: 6, 8: 5, 9: 4, 11: 3, 16: 5}[tag],
                         slots[offset:offset + width][::-1])
            else:
                raise UnsupportedClass("live_constant_pool_tag", f"CP #{index}: {tag}")
            self.entries[index] = entry
            self.indices.setdefault(entry, index)
        validate_pool(self.entries)

    def _symbol(self, address):
        address &= ~1
        return self.process.read(address + 6, self.process.u16(address))

    def _index(self, tag, value):
        key = (tag, value)
        if key not in self.indices:
            self.indices[key] = len(self.entries)
            self.entries.append(key)
        return self.indices[key]

    def utf8(self, value):
        return self._index(1, value)

    def class_index(self, name):
        return self._index(7, self.utf8(name.encode()))

    def encode(self):
        result = bytearray(pack(">H", len(self.entries)))
        for index, (tag, value) in enumerate(self.entries[1:], 1):
            if tag == 0:
                if self.entries[index - 1][0] not in (5, 6):
                    raise UnsupportedClass("live_constant_pool_gap", str(index))
                continue
            result.append(tag)
            if tag == 1:
                result.extend(pack(">H", len(value)) + value)
            elif tag in (7, 8):
                result.extend(pack(">H", value))
            elif tag in (9, 10, 11, 12):
                result.extend(pack(">HH", *value))
            else:
                result.extend(value)
        return bytes(result)


def _method_code(method, pool, reference_index):
    code, positions, extra_stack = translate_code(
        method.runtime_code, pool.entries, reference_index=reference_index)
    handlers = bytearray(pack(">H", len(method.handlers)))
    for start, stop, target, catch in method.handlers:
        if (start not in positions or stop not in positions or target not in positions
                or start >= stop or target == len(method.runtime_code)):
            raise UnsupportedClass("live_exception_table", f"{start}:{stop} -> {target}")
        if catch:
            cp_value(pool.entries, catch, 7)
        handlers.extend(pack(">4H", positions[start], positions[stop], positions[target], catch))
    nested = b""
    if method.stack_map:
        nested = attribute(pool.utf8(b"StackMapTable"),
                           relocate_stack_map(method.stack_map, positions, pool.entries))
    payload = (pack(">HHI", method.max_stack + extra_stack, method.max_locals, len(code))
               + code + handlers + pack(">H", bool(nested)) + nested)
    return attribute(pool.utf8(b"Code"), payload)


def dump_live_class(runtime, class_name):
    """Return a classfile for a loaded class; unsupported encodings raise an error."""
    klass = runtime.find_class(class_name)
    process = runtime.process
    address = klass.address
    flags = process.u16(address + 0x90) & 0xf631
    minor, major = process.unpack(address + 0x120, "<HH")
    if not 45 <= major <= 53:
        raise UnsupportedClass("live_class_version", f"{major}.{minor}")
    pool = _LivePool(runtime, runtime.constant_pool(klass))
    # Class names the stored pool itself mentions, before anything is added to it.
    own_classes = {pool.entries[value][1] for tag, value in pool.entries if tag == 7}

    def class_index(pointer):
        if not pointer:
            return 0
        name = _klass_name(runtime, pointer)
        if not name:
            raise UnsupportedClass("live_class_name", hex(pointer))
        return pool.class_index(name)

    this_class = pool.class_index(class_name.replace(".", "/"))
    super_class = class_index(process.ptr(address + 0xc0))
    interfaces = process.ptr(address + 0x118)
    interface_count = process.u32(interfaces) if interfaces else 0
    if interface_count > 0xffff:
        raise UnsupportedClass("live_interfaces", str(interface_count))
    # This build keeps only the transitive interface list (+0xb8 points at the same
    # array). Declared here: named by a Class entry of the class's own pool (javac
    # adds each) and not already inherited from the superclass. Listing those again
    # makes ASM frame computation (narumi) merge types wrongly. One that also comes
    # through another declared interface stays, and so does an inherited one the
    # class calls through an InterfaceMethodref: `I.super.m()` needs I direct.
    # shortcut: a redundant declaration of the source (Serializable also on the
    # superclass) is dropped; the class implements the same set, getInterfaces()
    # lists fewer. Refit if a local-interfaces array turns up in a later build.
    def transitive(pointer):
        table = process.ptr(pointer + 0x118) if pointer else 0
        return {process.ptr(table + 8 + i * 8) for i in range(process.u32(table))} if table else set()

    pointers = [process.ptr(interfaces + 8 + index * 8) for index in range(interface_count)]
    named = [pointer for pointer in pointers if (_klass_name(runtime, pointer) or "").encode() in own_classes]
    # Owners of InterfaceMethodrefs: `I.super.m()` (invokespecial) needs I direct.
    interface_owners = {pool.entries[pool.entries[value[0]][1]][1]
                        for tag, value in pool.entries if tag == 11}
    inherited = transitive(process.ptr(address + 0xc0))
    declared = [class_index(pointer) for pointer in named
                if pointer not in inherited or (_klass_name(runtime, pointer) or "").encode() in interface_owners]
    header = pack(">4H", flags, this_class, super_class, len(declared))
    for index in declared:
        header += pack(">H", index)

    fields = runtime.declared_fields(klass)
    members = bytearray(pack(">H", len(fields)))
    for field in fields:
        constant = field.constant_pool_index
        members.extend(pack(">4H", field.flags & _CLASSFILE_FIELD_FLAGS, pool.utf8(field.name.encode()),
                            pool.utf8(field.descriptor.encode()), bool(constant)))
        if constant:
            tag = {"J": 5, "F": 4, "D": 6, "Ljava/lang/String;": 8}.get(field.descriptor, 3)
            cp_value(pool.entries, constant, tag)
            members.extend(attribute(pool.utf8(b"ConstantValue"), pack(">H", constant)))
    methods = runtime.declared_methods(klass)
    reference_index = runtime.code_reference_index(klass)
    members.extend(pack(">H", len(methods)))
    for method in methods:
        code = _method_code(method, pool, reference_index) if method.runtime_code else b""
        members.extend(pack(">4H", method.flags, pool.utf8(method.name.encode()),
                            pool.utf8(method.descriptor.encode()), bool(code)))
        members.extend(code)
    return b"\xca\xfe\xba\xbe" + pack(">HH", minor, major) + pool.encode() + header + members + b"\0\0"
