"""Reference for the new record decoder: SHA-256 of every class the old decoder restores.

Run from SZ/class-repairing:
    $env:PYTHONPATH = "."; .venv\\Scripts\\python.exe <this file> <reference.tsv>

Output lines: archive, entry, IV class name (empty for the entry's own name), class name, sha256.
"""
import hashlib
import sys

sys.path.insert(0, ".")
from szdeob import config
from szdeob.decoder import restore_class as rc
from szdeob.decoder.jimage import open_archive
from szdeob.stages.s02_variants import referenced_names
from szdeob.tables import load

tables = load()
decoder = tables.decoder()
rows = []


def restore(archive, entry, class_name=None):
    record = decoder.read_record(archive, entry, class_name=class_name)
    key = entry if class_name is None else decoder.entry_name(class_name)
    return rc.restore_class(record, decoder._stream_table, key, decoder.entry_name,
                            tables.substitutions, tables.hierarchy)


for label, path in (("classes.jar", config.ARCHIVE), ("libs.jar", config.GAME_LIBS),
                    ("win64/java/lib/modules", config.GAME_JDK)):
    classes = {}
    with open_archive(path) as archive:
        records = sorted(n for n in archive.namelist() if len(n) == 32)
        for entry in records:
            try:
                name, data = restore(archive, entry)
            except (ValueError, rc.UnsupportedClass):
                continue
            classes[name + ".class"] = data
            rows.append((label, entry, "", name, hashlib.sha256(data).hexdigest()))

        if label == "classes.jar":
            present = set(records)
            defined = {name[:-6] for name in classes}
            for family in sorted(referenced_names(classes) | defined):
                for number in range(10):
                    entry = decoder.entry_name(f"{family}_$$ext${number}")
                    if entry in present:
                        name, data = restore(archive, entry, family)
                        rows.append((label, entry, family, name, hashlib.sha256(data).hexdigest()))
    print(label, sum(1 for row in rows if row[0] == label), file=sys.stderr, flush=True)

with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as out:
    for row in rows:
        out.write("\t".join(row) + "\n")
