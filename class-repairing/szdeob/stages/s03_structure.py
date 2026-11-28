"""Structure checks. Nothing is repaired here: any failure stops the build with a list."""
from .. import config, jar
from ..classfile import ClassFormatError, cycles, outer_relation, summary
from ..errors import BuildError
from . import s02_variants

NAME = "structure"
TITLE = "structure checks (cycles, modified UTF-8, ASM, CAFED00D, javap)"
USES_JAVA = True


def plan(ctx):
    variants = [ctx.variant_jar(n, "raw") for n in range(config.VARIANT_COUNT)]
    return dict(inputs=[ctx.jar(s02_variants.OUTPUT), *variants], outputs=[])


def check_classes(classes, label):
    """Python-side checks; return {kind: [messages]}."""
    problems = {}
    infos = []
    for entry, data in sorted(classes.items()):
        try:
            info = summary(data)
        except ClassFormatError as error:
            problems.setdefault("unparseable", []).append(f"{entry}: {error}")
            continue
        if info.name + ".class" != entry:
            problems.setdefault("entry_name", []).append(f"{entry} declares {info.name}")
        if info.bad_utf8:
            problems.setdefault("modified_utf8", []).append(f"{info.name}: CP {info.bad_utf8[:5]}")
        infos.append(info)
    supers = {i.name: i.super_name for i in infos if i.super_name}
    for name in sorted(cycles(supers)):
        problems.setdefault("inheritance_cycle", []).append(f"{name} -> {supers[name]}")
    relation = outer_relation(infos)
    for name in sorted(cycles(relation)):
        problems.setdefault("nesting_cycle", []).append(f"{name} -> {relation[name]}")
    return {f"{label}:{kind}": items for kind, items in problems.items()}


def run(ctx):
    from ..checks import CheckCache, problems as java_problems, string_field
    base = jar.classes(jar.read(ctx.jar(s02_variants.OUTPUT)))
    variants = {n: jar.classes(jar.read(ctx.variant_jar(n, "raw"))) for n in range(config.VARIANT_COUNT)}
    problems = check_classes(base, "base")
    for number, variant in variants.items():
        # Hierarchy and nesting are checked with the variant in place of the chosen one.
        problems.update(check_classes({**base, **variant}, f"variant{number}"))
    cache = CheckCache(ctx.out, string_field(base, required=False))
    labels = ["base"] + [f"variant{n}" for n in variants]
    outcomes = cache.run_many([base, *variants.values()])
    cache.save()
    for label, (results, _) in zip(labels, outcomes):
        problems.update(java_problems(results, label))
    cached = sum(hits for _, hits in outcomes)
    total = len(base) + sum(map(len, variants.values()))
    report = dict(
        headline=f"{len(base)} base classes and {total - len(base)} variant classes checked "
                 f"({cached} from cache), {sum(map(len, problems.values()))} problems",
        classes_in=len(base), classes_out=len(base), changed=0,
        java_checked=total, java_cached=cached,
        variant_classes={n: len(v) for n, v in variants.items()},
        checks=["parse", "entry name", "modified UTF-8", "inheritance cycles", "nesting cycles",
                "ASM ClassReader", "CAFED00D ClassFileReader", "ASM BasicVerifier", "javap -c -p"],
        rejected_count=sum(map(len, problems.values())),
        problems=problems,
    )
    if problems:
        path = ctx.reports / "s03_structure.failed.json"
        import json
        path.write_text(json.dumps(report, indent=1, ensure_ascii=False), encoding="utf-8")
        listing = "\n".join(f"  {kind}: {len(items)}, e.g. {items[0]}" for kind, items in sorted(problems.items()))
        raise BuildError(f"structure checks failed ({path}):\n{listing}")
    return report
