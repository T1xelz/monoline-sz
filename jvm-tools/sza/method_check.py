"""Compare a dump of live methods with a deobfuscated jar.

The dump has one method per line, tab-separated, as written by the native probe
(methods.txt) or by `sz verify-methods --live`:

    class/Name<TAB>methodName<TAB>(descriptor)<TAB>flags-hex
"""
from __future__ import annotations

import struct
import zipfile
from collections import defaultdict
from pathlib import Path

FLAG_MASK = 0x1dff  # Java method modifiers; HotSpot keeps internal bits elsewhere


def normalize(name: str, flags: int) -> int:
    # HotSpot keeps only ACC_STATIC (and strictfp) on <clinit>.
    return flags & (0x808 if name == "<clinit>" else FLAG_MASK)


def jar_methods(data: bytes) -> set[tuple[str, str, int]]:
    """(name, descriptor, flags) of every method in a class file."""
    pos = 8
    count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    utf8: dict[int, str] = {}
    index = 1
    while index < count:
        tag = data[pos]
        pos += 1
        if tag == 1:
            length = struct.unpack_from(">H", data, pos)[0]
            utf8[index] = data[pos + 2:pos + 2 + length].decode("utf-8", "replace")
            pos += 2 + length
        elif tag in (3, 4, 9, 10, 11, 12, 17, 18):
            pos += 4
        elif tag in (5, 6):
            pos += 8
            index += 1
        elif tag in (7, 8, 16, 19, 20):
            pos += 2
        elif tag == 15:
            pos += 3
        else:
            raise ValueError(f"unknown constant tag {tag}")
        index += 1
    pos += 6
    interfaces = struct.unpack_from(">H", data, pos)[0]
    pos += 2 + 2 * interfaces

    def members():
        nonlocal pos
        out = []
        n = struct.unpack_from(">H", data, pos)[0]
        pos += 2
        for _ in range(n):
            flags, name, desc, attrs = struct.unpack_from(">HHHH", data, pos)
            pos += 8
            for _ in range(attrs):
                pos += 6 + struct.unpack_from(">I", data, pos + 2)[0]
            out.append((utf8[name], utf8[desc], flags))
        return out

    members()  # fields
    return {(n, d, normalize(n, f)) for n, d, f in members()}


def read_dump(path: Path) -> dict[str, set[tuple[str, str, int]]]:
    result: dict[str, set] = defaultdict(set)
    for line in path.read_text("utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        klass, name, desc, flags = line.split("\t")
        result[klass.replace(".", "/")].add((name, desc, normalize(name, int(flags, 16))))
    return result


def dump_lines(runtime, limit):
    """Dump lines for about `limit` classes spread over the system loader."""
    step = max(1, len(runtime.classes) // limit)
    for klass in runtime.classes[::step]:
        try:
            methods = runtime.declared_methods(klass, include_code=False)
        except Exception as error:  # noqa: BLE001 - report and keep going
            yield None, f"skip {klass.name}: {error}"
            continue
        for m in methods:
            yield "\t".join((klass.name, m.name, m.descriptor, f"{m.flags:x}")), None


def compare(dump: Path, jar_path: Path, report=print) -> int:
    """Report classes whose methods differ from the jar; return the mismatch count."""
    live = read_dump(dump)
    checked = skipped = bad = 0
    with zipfile.ZipFile(jar_path) as jar:
        names = set(jar.namelist())
        for klass, methods in sorted(live.items()):
            entry = klass + ".class"
            if entry not in names:
                skipped += 1
                continue
            expected = jar_methods(jar.read(entry))
            checked += 1
            if methods != expected:
                bad += 1
                if bad <= 20:
                    report(f"MISMATCH {klass}")
                    for item in sorted(methods - expected)[:5]:
                        report(f"  live only {item}")
                    for item in sorted(expected - methods)[:5]:
                        report(f"  jar only  {item}")
    report(f"classes checked {checked}, mismatched {bad}, not in jar {skipped}")
    return bad
