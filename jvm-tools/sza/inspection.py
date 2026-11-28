"""Structured, read-only field and object views for the desktop client."""
from .java_runtime import JavaObject
from .live_classfile import _klass_name

_ELEMENT_SIZE = {"Z": 1, "B": 1, "C": 2, "S": 2, "I": 4, "F": 4, "J": 8, "D": 8}


def _value(runtime, value):
    if isinstance(value, JavaObject):
        name = _klass_name(runtime, value.klass) or f"<Klass {value.klass:#x}>"
        return dict(display=f"{value.address:#x}  {name}", address=hex(value.address), class_name=name)
    return dict(display=repr(value))


def _row(runtime, name, descriptor, declaring_class, read):
    result = dict(name=name, descriptor=descriptor, declaring_class=declaring_class)
    try:
        result["value"] = _value(runtime, read())
    except Exception as error:  # A failed field must not hide the rest of the object.
        result["error"] = f"{type(error).__name__}: {error}"
    return result


def static_fields(runtime, class_name):
    """Read every declared static independently, keeping exact field descriptors."""
    klass = runtime.find_class(class_name)
    name = klass.name.replace(".", "/")
    fields = []
    for field in runtime.declared_fields(klass):
        if field.is_static:
            fields.append(_row(runtime, field.name, field.descriptor, name,
                               lambda f=field: runtime.read_static(name, f.name, f.descriptor)))
    return dict(name=name, fields=fields)


def inspect_object(runtime, address, limit=50):
    """Read an object and inherited fields, or a bounded prefix of an array."""
    if isinstance(address, str):
        try:
            address = int(address, 0)
        except ValueError:
            raise ValueError("object address must be an integer or hexadecimal address") from None
    if type(address) is not int or not 0x10000 <= address < 1 << 47 or address & 7:
        raise ValueError("object address must be a non-null, aligned user-mode address")
    if type(limit) is not int or not 1 <= limit <= 200:
        raise ValueError("object item limit must be between 1 and 200")

    obj = runtime.object(address)
    name = _klass_name(runtime, obj.klass)
    if not name:
        raise ValueError("object class name is unavailable")

    def read(offset, descriptor):
        if runtime.process.u32(address + 8) << runtime.layout.narrow_shift != obj.klass:
            raise ValueError("object header changed; read the static field again")
        return runtime._value(address + offset, descriptor)

    result = dict(name=name, address=hex(address), fields=[])
    fields = result["fields"]
    if name == "java/lang/String":
        fields.append(_row(runtime, "value", "Ljava/lang/String;", name,
                           lambda: runtime.read_string(obj)))
    elif name.startswith("["):
        element = name[1:]
        step = _ELEMENT_SIZE.get(element)
        if step is None:
            if not (element.startswith("[") or element.startswith("L") and element.endswith(";")):
                raise ValueError("invalid array element descriptor")
            step = 4
        length = runtime.process.u32(address + 12)
        if length > 0x7fffffff:
            raise ValueError("invalid array length")
        result.update(length=length, truncated=length > limit)
        for index in range(min(length, limit)):
            fields.append(_row(runtime, f"[{index}]", element, name,
                               lambda i=index: read(16 + i * step, element)))
    else:
        klass = runtime._loaded(obj.klass)
        seen = set()
        while klass.address:
            if klass.address in seen:
                raise ValueError("cycle in object superclass chain")
            seen.add(klass.address)
            for field in sorted(runtime.declared_fields(klass), key=lambda f: f.offset):
                if field.is_static:
                    continue
                if len(fields) == limit:
                    result["truncated"] = True
                    return result
                fields.append(_row(runtime, field.name, field.descriptor,
                                   klass.name.replace(".", "/"),
                                   lambda f=field: read(f.offset, f.descriptor)))
            parent = runtime.process.ptr(klass.address + runtime.layout.klass_super)
            if not parent:
                break
            klass = runtime._loaded(parent)
    return result
