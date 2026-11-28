"""Package ordinary classes as verified, name-keyed E629 archive entries."""
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import BadZipFile, ZipFile

from . import jar
from .decoder.restore_class import restore_class
from .encoder import encode_class_records


def encode_archive(source, output, tables):
    """Encode classes and JAR resources; publish only after every record restores."""
    source, output = Path(source), Path(output)
    if output.suffix.lower() != ".jar":
        raise ValueError("output must be a .jar archive")
    entries, inputs = {}, []
    if source.is_file() and source.suffix.lower() == ".jar":
        try:
            with ZipFile(source) as archive:
                for info in archive.infolist():
                    if info.is_dir():
                        continue
                    name = info.filename
                    if name in entries:
                        raise ValueError(f"duplicate archive entry: {name}")
                    upper = name.upper()
                    if upper == "META-INF/SZDEOB-RECORDS.JSON":
                        raise ValueError(f"reserved archive entry: {name}")
                    if upper.startswith("META-INF/VERSIONS/"):
                        raise ValueError("multi-release JAR requires target-version selection")
                    if upper.startswith("META-INF/") and "/" not in name[9:]:
                        if upper.endswith((".SF", ".RSA", ".DSA", ".EC")) or upper[9:].startswith("SIG-"):
                            raise ValueError(f"signed JAR must be unsigned before conversion: {name}")
                        if upper == "META-INF/INDEX.LIST":
                            raise ValueError("JAR index must be removed before conversion")
                    entries[name] = archive.read(info)
        except BadZipFile as error:
            raise ValueError(f"invalid JAR {source}: {error}") from error
        for name in sorted(entries):
            if name.endswith(".class"):
                inputs.append((f"{source}!/{name}", entries.pop(name)))
    elif source.is_dir():
        inputs = ((str(path), path.read_bytes()) for path in sorted(source.rglob("*.class")))
    elif source.is_file() and source.suffix.lower() == ".class":
        inputs = [(str(source), source.read_bytes())]
    else:
        raise ValueError(f"input must be a .class, .jar or class directory: {source}")
    classes, names = [], set()
    for path, data in inputs:
        try:
            records = encode_class_records(data, tables)
        except ValueError as error:
            raise ValueError(f"{path}: {error}") from error
        for name, entry, encrypted in records:
            if name in names or entry in entries:
                raise ValueError(f"duplicate class or archive entry: {name} ({path})")
            names.add(name)
            entries[entry] = encrypted
            classes.append(dict(name=name, entry=entry))

    if not classes:
        raise ValueError(f"no .class files in {source}")

    manifest = dict(format=1, jvm_sha256=tables.jvm_sha256, classes=classes)
    entries["META-INF/szdeob-records.json"] = json.dumps(
        manifest, ensure_ascii=True, indent=2
    ).encode("utf-8")
    output.parent.mkdir(parents=True, exist_ok=True)
    decoder = tables.decoder()
    with TemporaryDirectory(prefix="szdeob-encode-", dir=output.parent) as temporary:
        staged = jar.write(Path(temporary) / "classes.jar", entries)
        with ZipFile(staged) as archive:
            for item in classes:
                entry = item["entry"]
                record = decoder.read_record(archive, entry)
                name, _ = restore_class(
                    record, decoder._stream_table, entry, decoder.entry_name,
                    tables.substitutions, tables.hierarchy
                )
                if name != item["name"]:
                    raise ValueError(f"record name mismatch: {item['name']} -> {name}")
        os.replace(staged, output)
    return classes
