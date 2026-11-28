"""Decode every protected archive record into a standard class file."""
import os
from collections import Counter
from multiprocessing import Pool

from ..decoder.jimage import open_archive

from .. import config, jar

NAME = "restore"
TITLE = "archive records -> standard classes"
CODE = ("szdeob/tables.py", "szdeob/decoder/class_archive.py", "szdeob/decoder/restore_class.py",
        "szdeob/decoder/jimage.py")
OUTPUT = "01-restored"
USES_JAVA = True

_worker = {}


def is_record(entry):
    return len(entry) == 32 and all(char in "0123456789abcdef" for char in entry)


def libraries():
    """{name: archive} of the libraries the game ships, other than the input itself."""
    shipped = {"libs": config.GAME_LIBS, "jdk": config.GAME_JDK}
    return {name: path for name, path in shipped.items()
            if path.is_file() and path.resolve() != config.ARCHIVE.resolve()}


def library_jars(ctx):
    """Restored library jars: class hierarchy for narumi's frame computation."""
    return [ctx.jar(f"01-{name}") for name in libraries()]


def plan(ctx):
    runtime = [config.RUNTIME_JAR] if config.RUNTIME_JAR else []
    return dict(inputs=[*runtime, config.ARCHIVE, config.TABLES, *libraries().values()],
                outputs=[ctx.jar(OUTPUT), *library_jars(ctx)])


def _init(tables_json, archive):
    from ..tables import JvmTables
    tables = JvmTables.from_json(tables_json)
    _worker.update(tables=tables, decoder=tables.decoder(), archive=open_archive(archive))


def decode(entry, class_name=None):
    """Return (status, name, data, detail) for one record, in a worker process."""
    from ..decoder.restore_class import UnsupportedClass, restore_class
    tables, decoder = _worker["tables"], _worker["decoder"]
    try:
        record = decoder.read_record(_worker["archive"], entry, class_name=class_name)
        key = entry if class_name is None else decoder.entry_name(class_name)
        name, data = restore_class(record, decoder._stream_table, key, decoder.entry_name,
                                   tables.substitutions, tables.hierarchy)
        return "restored", name, data, None
    except UnsupportedClass as error:
        return error.args[0], None, None, str(error.args[1])[:300]
    except ValueError as error:
        # Records whose IV is not their own entry name (class variants) and
        # the non-class blob land here; s02 accounts for them.
        return "unreadable", None, None, str(error)[:300]


def _decode_entry(entry):
    return (entry, *decode(entry))


def pool(ctx, archive=None):
    # One core stays free so the machine keeps responding.
    return Pool(max(1, os.cpu_count() - 1), _init, (ctx.tables.to_json(), str(archive or config.ARCHIVE)))


def run(ctx):
    library_reports = {name: restore_cached(ctx, name, path) for name, path in libraries().items()}
    if config.RUNTIME_JAR:
        report = from_runtime(ctx, config.RUNTIME_JAR, ctx.jar(OUTPUT), library_jars(ctx))
    else:
        report = restore(ctx, config.ARCHIVE, ctx.jar(OUTPUT))
    libs = ", ".join(f"{name} {r['classes_out']}/{r['classes_in']}" for name, r in library_reports.items())
    report["headline"] += f"; libraries restored: {libs or 'none'}"
    report["libraries"] = {name: {k: v for k, v in r.items() if k != "headline"}
                           for name, r in library_reports.items()}
    report["cipher"] = ctx.tables.decoder().cipher  # rust (native/archive_cipher) or python
    return report


def from_runtime(ctx, runtime_jar, output, libraries_jars):
    """Runtime mode: the game's classes from a live dump, its resources from the archive.

    Classes of the shipped libraries (they load through the same class loader) are
    left out, so the output holds the game classes like a static restore does.
    """
    library_names = set()
    for path in libraries_jars:
        library_names.update(jar.classes(jar.read(path)))
    dumped = jar.classes(jar.read(runtime_jar))
    classes = {name: data for name, data in dumped.items() if name not in library_names}
    with open_archive(config.ARCHIVE) as archive:
        infos = [info for info in archive.infolist() if not info.is_dir() and not is_record(info.filename)]
        resources = {info.filename: archive.read(info) for info in infos}
    resources = {name: data for name, data in resources.items() if not name.endswith(".class")}
    jar.write(output, {**resources, **classes})
    from .. import java_tools
    fixed = java_tools.fix(output)[str(output)]
    return dict(
        headline=(f"runtime dump: {len(classes)} game classes ({len(dumped) - len(classes)} library classes "
                  f"left out), {len(resources)} resources, {fixed['nops']} nops removed"),
        runtime_jar=str(runtime_jar), runtime_sha256=jar.sha256(runtime_jar),
        archive=str(config.ARCHIVE), jvm_sha256=ctx.tables.jvm_sha256,
        classes_in=len(dumped), classes_out=len(classes), resources=len(resources),
        rejected_count=0, failures=[], array_stores=fixed["stores"], nops_removed=fixed["nops"],
    )


def restore_cached(ctx, name, path):
    """restore() for a library, reused while its archive and the decoder code are unchanged
    (a client update often changes classes.jar but not the JDK)."""
    import hashlib
    import json
    from .. import java_tools
    output = ctx.jar(f"01-{name}")
    key = hashlib.sha256(jar.sha256(path).encode())
    for code in CODE + ("szdeob/stages/s01_restore.py",):
        key.update((config.ROOT / code).read_bytes())
    key.update(java_tools.sources_digest().encode())
    stamp = ctx.out / "cache" / f"restore-{name}.json"
    if output.is_file() and stamp.is_file():
        cached = json.loads(stamp.read_text(encoding="utf-8"))
        if cached["key"] == key.hexdigest() and cached["output_sha256"] == jar.sha256(output):
            return cached["report"]
    report = restore(ctx, path, output)
    stamp.parent.mkdir(parents=True, exist_ok=True)
    stamp.write_text(json.dumps(dict(key=key.hexdigest(), output_sha256=jar.sha256(output), report=report)),
                     encoding="utf-8")
    return report


def restore(ctx, archive_path, output):
    """Decode every record of an archive into output; return the stage report."""
    with open_archive(archive_path) as archive:
        infos = [info for info in archive.infolist() if not info.is_dir()]
        records = sorted(info.filename for info in infos if is_record(info.filename))
        resources = {info.filename: archive.read(info) for info in infos if not is_record(info.filename)}
    with pool(ctx, archive_path) as workers:
        results = workers.map(_decode_entry, records, chunksize=200)

    classes, failures, statuses = {}, [], Counter()
    for entry, status, name, data, detail in results:
        if status == "restored" and name + ".class" in classes:
            status, detail = "duplicate_class", name
        statuses[status] += 1
        if status == "restored":
            classes[name + ".class"] = data
        else:
            failures.append(dict(entry=entry, status=status, detail=detail))
    # Archives keep empty placeholders (package-info.class, 0 bytes), most of them
    # without any record behind; loading one is a ClassFormatError, so drop them.
    resources = {name: data for name, data in resources.items() if data or not name.endswith(".class")}
    collisions = sorted(set(classes) & set(resources))
    if collisions:
        from ..errors import BuildError
        raise BuildError(f"archive resources collide with restored classes: {collisions[:10]}")
    jar.write(output, {**resources, **classes})
    # castore and sastore share one archive encoding, so the array type decides; and
    # the protection pads every method with nops, which carry nothing.
    from .. import java_tools
    fixed = java_tools.fix(output)[str(output)]
    return dict(
        headline=(f"{len(classes)} of {len(records)} records restored, {len(resources)} resources, "
                  f"{fixed['stores']} char/short stores retyped, {fixed['nops']} nops removed"),
        archive=str(archive_path), archive_sha256=jar.sha256(archive_path),
        jvm_sha256=ctx.tables.jvm_sha256,
        classes_in=len(records), classes_out=len(classes), resources=len(resources),
        statuses=dict(statuses.most_common()),
        rejected_count=len(failures),
        failures=failures,
        array_stores=fixed["stores"],
        nops_removed=fixed["nops"],
    )
