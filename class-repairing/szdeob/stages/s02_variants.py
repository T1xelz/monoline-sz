"""Find the class variant families, decode all variants, put one of each in the base jar.

A family is a class without a plain record whose archive holds `<name>_$$ext$0..9`.
The ZIP key of a variant uses the suffixed name, its CBC IV the plain name. The
game picks one variant at random per launch; config.DEFAULT_VARIANT picks it here.
"""
import hashlib
import re

from ..decoder.jimage import open_archive

from .. import config, jar
from ..classfile import parse
from ..errors import BuildError
from . import s01_restore

NAME = "variants"
TITLE = "class variant families"
CODE = s01_restore.CODE + ("szdeob/stages/s01_restore.py",)
USES_JAVA = True
OUTPUT = "02-with-variants"
_DESCRIPTOR = re.compile(rb"L([^;\x00<>]+);")


def plan(ctx):
    outputs = [ctx.jar(OUTPUT)] + [ctx.variant_jar(n, "raw") for n in range(config.VARIANT_COUNT)]
    return dict(inputs=[config.ARCHIVE, config.TABLES, ctx.jar(s01_restore.OUTPUT)], outputs=outputs,
                params=dict(default_variant=config.DEFAULT_VARIANT, count=config.VARIANT_COUNT))


def referenced_names(classes):
    names = set()
    for data in classes.values():
        info = parse(data)
        for index in info.classes.values():
            value = info.utf8[index].lstrip(b"[")
            if value.startswith(b"L") and value.endswith(b";"):
                value = value[1:-1]
            names.add(value)
        for value in info.utf8.values():
            names.update(_DESCRIPTOR.findall(value))
    return {name.decode("utf-8", "replace") for name in names if name}


def declarations(data):
    info = parse(data)
    return dict(super=info.super_name, interfaces=info.interfaces,
                fields=sorted(f"{n}:{d}" for n, d, _ in info.fields),
                methods=sorted(f"{n}{d}" for n, d, _ in info.methods))


def run(ctx):
    entries = jar.read(ctx.jar(s01_restore.OUTPUT))
    if config.RUNTIME_JAR:
        # A runtime dump already holds the one variant of each family the game loaded.
        jar.write(ctx.jar(OUTPUT), entries)
        classes = jar.classes(entries)
        return dict(headline=f"runtime dump: variants as loaded by the game, {len(classes)} classes",
                    classes_in=len(classes), classes_out=len(classes), changed=0, families=0,
                    variants_decoded=0, variants_total=0, rejected_count=0, chosen={},
                    distinct_declaration_sets={}, unreadable_not_variants=[], variants=[])
    classes = jar.classes(entries)
    defined = {jar.class_name(name) for name in classes}
    decoder = ctx.tables.decoder()
    with open_archive(config.ARCHIVE) as archive:
        records = {name for name in archive.namelist() if s01_restore.is_record(name)}

    families = {}
    for name in sorted(referenced_names(classes) | defined):
        keys = {n: decoder.entry_name(f"{name}_$$ext${n}") for n in range(config.VARIANT_COUNT)}
        present = {n: key for n, key in keys.items() if key in records}
        if present:
            if len(present) != config.VARIANT_COUNT:
                raise BuildError(f"family {name} has only variants {sorted(present)}")
            families[name] = present
    plain_with_variants = sorted(set(families) & defined)
    if plain_with_variants:
        raise BuildError(f"classes with both a plain record and variants: {plain_with_variants[:10]}")

    jobs = [(name, n, key) for name, keys in sorted(families.items()) for n, key in sorted(keys.items())]
    with s01_restore.pool(ctx) as workers:
        decoded = workers.starmap(_decode_variant, jobs)

    rows, by_variant, chosen, family_rows = [], {n: {} for n in range(config.VARIANT_COUNT)}, {}, {}
    for (name, number, key), (status, restored_name, data, detail) in zip(jobs, decoded):
        row = dict(family=name, variant=number, entry=key, status=status, detail=detail)
        if status == "restored":
            if restored_name != name:
                raise BuildError(f"variant {key} decodes as {restored_name}, expected {name}")
            row.update(sha256=hashlib.sha256(data).hexdigest(), **declarations(data))
            by_variant[number][name + ".class"] = data
        rows.append(row)
        family_rows.setdefault(name, []).append(row)

    for name, members in sorted(family_rows.items()):
        working = [row["variant"] for row in members if row["status"] == "restored"]
        if not working:
            raise BuildError(f"no variant of family {name} decodes")
        pick = config.DEFAULT_VARIANT if config.DEFAULT_VARIANT in working else min(working)
        chosen[name] = dict(variant=pick, reason="default" if pick == config.DEFAULT_VARIANT
                            else f"variant {config.DEFAULT_VARIANT} does not decode")

    # Every record s01 could not read must be a variant or be named here.
    variant_entries = {row["entry"] for row in rows}
    s01 = ctx.report("s01_restore")
    unexplained = [f for f in s01["failures"] if f["status"] == "unreadable" and f["entry"] not in variant_entries]

    strings = {key: value for key, value in entries.items() if key == "strings.dat"}
    for number, variant_classes in by_variant.items():
        jar.write(ctx.variant_jar(number, "raw"), {**strings, **variant_classes})
    # The fixes of s01 for the variants decoded here (one JVM for all of them); the
    # base jar takes its chosen variants from the fixed jars.
    from .. import java_tools
    java_tools.fix(*[ctx.variant_jar(n, "raw") for n in by_variant])
    by_variant = {n: jar.classes(jar.read(ctx.variant_jar(n, "raw"))) for n in by_variant}
    base = dict(entries)
    for name, choice in chosen.items():
        base[name + ".class"] = by_variant[choice["variant"]][name + ".class"]
    jar.write(ctx.jar(OUTPUT), base)

    differing = {}
    for name, members in family_rows.items():
        shapes = {(tuple(r.get("fields", ())), tuple(r.get("methods", ()))) for r in members
                  if r["status"] == "restored"}
        differing[name] = len(shapes)
    restored = sum(row["status"] == "restored" for row in rows)
    return dict(
        headline=f"{len(families)} families, {restored}/{len(rows)} variants decoded, "
                 f"base jar has {len(jar.classes(base))} classes",
        classes_in=len(classes), classes_out=len(jar.classes(base)), changed=0,
        families=len(families), variants_decoded=restored, variants_total=len(rows),
        rejected_count=len(rows) - restored,
        chosen=chosen,
        distinct_declaration_sets=differing,
        unreadable_not_variants=unexplained,
        variants=rows,
    )


def _decode_variant(name, number, key):
    return s01_restore.decode(key, class_name=name)
