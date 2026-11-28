"""Minimal reader for standard class files: names, hierarchy, nesting, members."""
from dataclasses import dataclass, field
from struct import unpack_from

_WIDTHS = {3: 4, 4: 4, 5: 8, 6: 8, 7: 2, 8: 2, 9: 4, 10: 4, 11: 4, 12: 4,
           15: 3, 16: 2, 17: 4, 18: 4, 19: 2, 20: 2}


class ClassFormatError(ValueError):
    pass


def valid_modified_utf8(data):
    """True when `data` is well-formed modified UTF-8 (JVMS 4.4.7)."""
    i, n = 0, len(data)
    while i < n:
        b = data[i]
        if 0 < b < 0x80:
            i += 1
        elif b & 0xE0 == 0xC0:
            if i + 1 >= n or data[i + 1] & 0xC0 != 0x80:
                return False
            i += 2
        elif b & 0xF0 == 0xE0:
            if i + 2 >= n or data[i + 1] & 0xC0 != 0x80 or data[i + 2] & 0xC0 != 0x80:
                return False
            i += 3
        else:
            return False  # 0x00, 4-byte forms and stray continuation bytes are not allowed
    return True


@dataclass
class ClassInfo:
    name: str
    super_name: str | None
    interfaces: list
    access: int
    outer: dict = field(default_factory=dict)     # inner name -> outer name (InnerClasses)
    enclosing: str | None = None                  # EnclosingMethod class
    fields: list = field(default_factory=list)    # (name, descriptor, access)
    methods: list = field(default_factory=list)   # (name, descriptor, access)
    bad_utf8: list = field(default_factory=list)  # CP indexes with malformed modified UTF-8
    utf8: dict = field(default_factory=dict)
    classes: dict = field(default_factory=dict)   # CP index -> name index

    def class_name(self, index):
        return self.utf8[self.classes[index]].decode("utf-8", "replace") if index else None


def parse(data):
    if data[:4] != b"\xca\xfe\xba\xbe":
        raise ClassFormatError("bad magic")
    try:
        count, = unpack_from(">H", data, 8)
        offset, index = 10, 1
        utf8, classes, bad = {}, {}, []
        while index < count:
            tag = data[offset]
            offset += 1
            if tag == 1:
                length, = unpack_from(">H", data, offset)
                value = data[offset + 2:offset + 2 + length]
                if len(value) != length:
                    raise ClassFormatError("truncated Utf8")
                utf8[index] = value
                if not valid_modified_utf8(value):
                    bad.append(index)
                offset += 2 + length
            elif tag in _WIDTHS:
                if tag == 7:
                    classes[index], = unpack_from(">H", data, offset)
                offset += _WIDTHS[tag]
            else:
                raise ClassFormatError(f"constant tag {tag}")
            index += 2 if tag in (5, 6) else 1
        access, this, parent, interface_count = unpack_from(">4H", data, offset)
        offset += 8
        info = ClassInfo("", None, [], access, utf8=utf8, classes=classes, bad_utf8=bad)
        info.name = info.class_name(this)
        info.super_name = info.class_name(parent)
        info.interfaces = [info.class_name(unpack_from(">H", data, offset + 2 * i)[0])
                           for i in range(interface_count)]
        offset += 2 * interface_count
        for members in (info.fields, info.methods):
            member_count, = unpack_from(">H", data, offset)
            offset += 2
            for _ in range(member_count):
                flags, name, descriptor, attributes = unpack_from(">4H", data, offset)
                offset += 8
                members.append((utf8[name].decode("utf-8", "replace"),
                                utf8[descriptor].decode("utf-8", "replace"), flags))
                for _ in range(attributes):
                    offset += 6 + unpack_from(">I", data, offset + 2)[0]
        attribute_count, = unpack_from(">H", data, offset)
        offset += 2
        for _ in range(attribute_count):
            name, length = unpack_from(">HI", data, offset)
            body = data[offset + 6:offset + 6 + length]
            offset += 6 + length
            kind = utf8.get(name)
            if kind == b"InnerClasses":
                for j in range(unpack_from(">H", body)[0]):
                    inner, outer, _, _ = unpack_from(">4H", body, 2 + 8 * j)
                    if outer:
                        info.outer[info.class_name(inner)] = info.class_name(outer)
            elif kind == b"EnclosingMethod":
                info.enclosing = info.class_name(unpack_from(">H", body)[0])
        if offset != len(data):
            raise ClassFormatError("trailing bytes")
        return info
    except (KeyError, IndexError) as error:
        raise ClassFormatError(f"bad constant reference: {error}") from error
    except Exception as error:
        if isinstance(error, ClassFormatError):
            raise
        raise ClassFormatError(str(error)) from error


def outer_relation(infos):
    """Class -> declared outer class. A class's own declaration wins."""
    relation = {}
    for info in infos:
        for inner, outer in info.outer.items():
            relation.setdefault(inner, outer)
    for info in infos:
        own = info.outer.get(info.name) or info.enclosing
        if own:
            relation[info.name] = own
    return relation


def cycles(relation):
    """Return the set of nodes that lie on a cycle of a functional graph."""
    on_cycle, done = set(), set()
    for start in relation:
        path, index, current = [], {}, start
        while current in relation and current not in done and current not in index:
            index[current] = len(path)
            path.append(current)
            current = relation[current]
        if current in index:
            on_cycle.update(path[index[current]:])
        done.update(path)
    return on_cycle


class Summary:
    """The parts of a class file the structure checks need; see summary()."""
    __slots__ = ("name", "super_name", "interfaces", "outer", "enclosing", "bad_utf8")

    def __init__(self, info):
        self.name = info.name
        self.super_name = info.super_name
        self.interfaces = tuple(info.interfaces)
        self.outer = info.outer
        self.enclosing = info.enclosing
        self.bad_utf8 = info.bad_utf8


_summaries = {}


def summary(data):
    """parse() reduced to hierarchy, nesting and UTF-8 findings, memoized by the class bytes.

    The base jar is checked once alone and once with each variant in place, so
    the same bytes are parsed many times per build; this parses them once.
    Raises ClassFormatError like parse().
    """
    found = _summaries.get(data)
    if found is None:
        try:
            found = Summary(parse(data))
        except ClassFormatError as error:
            found = error
        if len(_summaries) > 400_000:
            _summaries.clear()
        _summaries[data] = found
    if isinstance(found, ClassFormatError):
        raise found
    return found
