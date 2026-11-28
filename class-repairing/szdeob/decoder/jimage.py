"""Read a JDK 9 jimage (lib/modules) with the ZipFile calls the restore stage uses.

The game's lib/modules keeps the JDK classes like classes.jar keeps the game's:
each class is a protected record named md5(name + salt) in hex (17332 of them),
next to plain module-info classes, empty stubs and other resources. `jimage
list` hides the records because their location has no package path.
"""
import struct
from dataclasses import dataclass

MAGIC = 0xCAFEDADA
_HEADER = struct.Struct("<IIIIIII")  # magic, version, flags, resources, table length, locations, strings


@dataclass(frozen=True)
class Entry:
    filename: str
    offset: int
    size: int

    def is_dir(self):
        return False


def open_archive(path):
    """A jimage (lib/modules) or a zip archive, both read with ZipFile's calls."""
    from zipfile import ZipFile
    with open(path, "rb") as stream:
        head = stream.read(4)
    return JImage(path) if int.from_bytes(head, "little") == MAGIC else ZipFile(path)


class JImage:
    def __init__(self, path):
        with open(path, "rb") as stream:
            self._data = stream.read()
        magic, version, _, _, length, locations, strings = _HEADER.unpack_from(self._data)
        if magic != MAGIC or version >> 16 != 1:
            raise ValueError(f"{path}: not a version 1 jimage")
        offsets = _HEADER.size + 4 * length
        self._locations = offsets + 4 * length
        self._strings = self._locations + locations
        self._resources = self._strings + strings
        self._entries = {}
        for index in range(length):
            entry = self._location(struct.unpack_from("<I", self._data, offsets + 4 * index)[0])
            if entry:
                self._entries[entry.filename] = entry

    def _string(self, offset):
        start = self._strings + offset
        return self._data[start:self._data.index(b"\0", start)].decode("utf-8")

    def _location(self, offset):
        # Attributes: kind in the high 5 bits, (low 3 bits + 1) big-endian value bytes.
        values = [0] * 8
        cursor = self._locations + offset
        while kind := self._data[cursor] >> 3:
            width = (self._data[cursor] & 7) + 1
            values[kind] = int.from_bytes(self._data[cursor + 1:cursor + 1 + width], "big")
            cursor += 1 + width
        _, module, parent, base, extension, start, compressed, size = values
        if compressed:
            raise ValueError("compressed jimage resources are not supported")
        module, parent, base, extension = map(self._string, (module, parent, base, extension))
        if module in ("modules", "packages"):
            return None  # the image's own directory index, not a resource
        if extension == "class":
            # Every JDK class is a protected record. The .class entries beside them
            # are empty stubs, 16 encrypted copies of record classes and one plain
            # module-info per module (a flat class path cannot hold those).
            return None
        if not parent and not extension and len(base) == 32 and all(c in "0123456789abcdef" for c in base):
            name = base  # protected record: md5(name + salt) in hex
        else:
            # Other resources keep their module, as in the image: module-info.class
            # exists once per module.
            name = "/".join(part for part in (module, parent, base + ("." + extension if extension else "")) if part)
        return Entry(name, self._resources + start, size)

    def infolist(self):
        return list(self._entries.values())

    def namelist(self):
        return list(self._entries)

    def read(self, entry):
        if isinstance(entry, str):
            entry = self._entries[entry]
        return self._data[entry.offset:entry.offset + entry.size]

    def close(self):
        pass

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()
