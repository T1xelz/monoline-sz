"""Per-class Java checks with a cache keyed by the SHA-256 of the class bytes.

ASM, CAFED00D, BasicVerifier, `javap -c -p` and the count of string-table
reads all look at one class at a time, so their result depends only on the
class bytes and the checking code. Results are kept in
out/cache/checks/<code digest>.json; only classes missing there are checked.
Disable with `--no-cache` (config.CLASS_CACHE = False).
"""
import hashlib
import json
import os
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from . import config, jar, java_tools

FORMAT = 2
_lock = threading.Lock()


class Result:
    __slots__ = ("check", "javap", "reads")

    def __init__(self, check, javap, reads):
        self.check = check      # None, or [stage, detail] from szdeob.Check
        self.javap = javap      # None, or the javap error text
        self.reads = reads      # [constant-index reads, all reads] of the string table


def string_field(classes, required=True):
    """`name:descriptor` of the string-table field, found from the decryptor class.

    The decryptor loads strings.dat with AES/ECB/PKCS5Padding and keeps the
    strings in its only static String[] field. Its class and field names differ
    between builds and realms (1713808187.byte global, 390573341.finally RU).
    """
    from .classfile import parse
    from .errors import BuildError
    found = []
    for entry, data in classes.items():
        if b"strings.dat" in data and b"AES/ECB/PKCS5Padding" in data:
            fields = [name for name, descriptor, flags in parse(data).fields
                      if descriptor == "[Ljava/lang/String;" and flags & 0x0008]
            if len(fields) == 1:
                found.append((entry, fields[0]))
    if not found and not required:
        return None  # an archive without the decryptor, e.g. libs.jar
    if len(found) != 1:
        raise BuildError(f"expected one strings.dat decryptor class, found {found}")
    return f"{found[0][1]}:[Ljava/lang/String;"


def _digest(field):
    text = f"{FORMAT}|{java_tools.sources_digest()}|{config.JDK}|{field}"
    return hashlib.sha256(text.encode()).hexdigest()[:24]


class CheckCache:
    """full=True: every check; full=False: only the string-table read counts (cheap, no javap)."""

    def __init__(self, out, field, full=True):
        self.full = full
        self.field = field
        kind = "" if full else "reads-"
        self.path = Path(out) / "cache" / "checks" / f"{kind}{_digest(field)}.json"
        self.entries = {}
        self.path.parent.mkdir(parents=True, exist_ok=True)
        if config.CLASS_CACHE and self.path.is_file():
            self.entries = json.loads(self.path.read_text(encoding="utf-8"))
        self.dirty = False

    def save(self):
        if config.CLASS_CACHE and self.dirty:
            with _lock:
                self.path.parent.mkdir(parents=True, exist_ok=True)
                temporary = self.path.with_suffix(".tmp")
                temporary.write_text(json.dumps(self.entries, separators=(",", ":")), encoding="utf-8")
                os.replace(temporary, self.path)
                self.dirty = False

    def run(self, classes):
        """Check {entry: bytes}; return ({class name: Result}, number taken from the cache)."""
        keys = {entry: hashlib.sha256(data).hexdigest() for entry, data in classes.items()}
        missing = {entry: data for entry, data in classes.items() if keys[entry] not in self.entries}
        if missing:
            with tempfile.TemporaryDirectory(dir=self.path.parent.parent) as tmp:
                path = Path(tmp) / "classes.jar"
                jar.write(path, missing)
                if self.field:
                    verdict, counts = java_tools.check(path, analyze=self.full, getstatic=self.field)
                else:
                    verdict, counts = java_tools.check(path, analyze=self.full), {}
                errors = java_tools.javap(path, [jar.class_name(e) for e in missing]) if self.full else {}
            with _lock:
                for entry in missing:
                    name = jar.class_name(entry)
                    failure = verdict.get(name, ("missing", "Check did not report this class"))
                    self.entries[keys[entry]] = [list(failure) if failure else None, errors.get(name),
                                                 list(counts.get(name, (0, 0)))]
                self.dirty = True
        results = {jar.class_name(entry): Result(*self.entries[keys[entry]]) for entry in classes}
        return results, len(classes) - len(missing)


    def run_many(self, sets):
        """Check several {entry: bytes} sets (class names may repeat between sets) in parallel."""
        with ThreadPoolExecutor(max(1, min(len(sets), 4))) as pool:
            return list(pool.map(self.run, sets))


def problems(results, label):
    found = {}
    for name, result in sorted(results.items()):
        if result.check:
            found.setdefault(f"{label}:{result.check[0]}", []).append(f"{name}: {result.check[1][:200]}")
        if result.javap:
            found.setdefault(f"{label}:javap", []).append(f"{name}: {result.javap}")
    return found


def string_reads(results):
    """{class: (constant-index reads, all reads)} for classes that read the string table."""
    return {name: tuple(r.reads) for name, r in results.items() if r.reads[1]}
