"""Final checks, comparison with the previous build, out/final.jar."""
from .. import config, jar, java_tools
from ..classfile import parse
from ..errors import BuildError
from . import _narumi, s02_variants, s03_structure, s05_cleanup

NAME = "verify"
TITLE = "final checks and comparison"
USES_JAVA = True
CODE = ("szdeob/stages/_narumi.py", "szdeob/stages/s03_structure.py", "szdeob/stages/s05_cleanup.py",
        "szdeob/stages/s01_restore.py")


def plan(ctx):
    stem = s05_cleanup.output_stem()
    from . import s01_restore
    inputs = [ctx.jar(stem)] + [ctx.variant_jar(n, stem) for n in range(config.VARIANT_COUNT)]
    inputs += s01_restore.library_jars(ctx)  # class path of the HotSpot check
    if config.PREVIOUS_FINAL.is_file():
        inputs.append(config.PREVIOUS_FINAL)
    outputs = [ctx.out / "final.jar"] + [ctx.variant_jar(n, "final") for n in range(config.VARIANT_COUNT)]
    return dict(inputs=inputs, outputs=outputs, params=dict(stem=stem, procyon=config.PROCYON_SAMPLE))


def procyon_sample(classes, count):
    """The `count` largest classes, by name without `.class`: the most code for the decompiler."""
    largest = sorted(classes, key=lambda name: (-len(classes[name]), name))[:count]
    return [name[:-len(".class")] for name in largest]


def _declarations(data):
    try:
        info = parse(data)
    except ValueError:
        return None
    return (info.super_name, tuple(info.interfaces),
            tuple(sorted((n, d) for n, d, _ in info.fields)), tuple(sorted((n, d) for n, d, _ in info.methods)))


def compare(previous_path, current, ctx):
    """Explain every difference in the class set against the previous final jar."""
    previous = jar.classes(jar.read(previous_path))
    s01 = ctx.report("s01_restore")
    s02 = ctx.report("s02_variants")
    families = {name + ".class": choice for name, choice in s02["chosen"].items()}
    lost = sorted(set(previous) - set(current))
    added = sorted(set(current) - set(previous))
    added_reasons = {}
    for name in added:
        if name in families:
            added_reasons[name] = f"variant {families[name]['variant']} of a family"
        else:
            added_reasons[name] = "decoded from the archive; the previous decoder rejected it"
    family_versions = {}
    for name, choice in families.items():
        if name in previous and name in current:
            same = _declarations(previous[name]) == _declarations(current[name])
            family_versions[name[:-6]] = dict(variant=choice["variant"], same_declarations_as_previous=same)
    shared = set(previous) & set(current)
    declaration_changes = sorted(n[:-6] for n in shared if n not in families
                                 and _declarations(previous[n]) != _declarations(current[n]))
    # Each client build renames its obfuscated classes. When most previous names are
    # gone, the previous jar is another client build and its names cannot be matched.
    same_client = len(shared) >= len(previous) / 2
    return dict(previous=str(previous_path), previous_classes=len(previous), current_classes=len(current),
                same_client=same_client, shared_names=len(shared),
                lost=lost if same_client else [], lost_names_other_build=0 if same_client else len(lost),
                added=len(added), added_by_reason=_count(added_reasons.values()),
                added_sample=dict(list(added_reasons.items())[:50]),
                families=family_versions,
                declaration_changes=len(declaration_changes),
                declaration_changes_sample=declaration_changes[:50],
                archive_failures_total=s01["rejected_count"])


def hotspot_verify(ctx, source, classes, variants, stem, problems):
    """Link every final class in HotSpot with the restored libraries on the class path.

    Any verify or format error is a problem. A missing class is allowed only when no
    jar has it (the client references server classes it does not ship).
    """
    from . import s01_restore
    libraries = [str(path) for path in s01_restore.library_jars(ctx) if path.is_file()]
    known = set(classes)
    for path in libraries:
        known |= set(jar.classes(jar.read(path)))
    runs = {"final": java_tools.verify(source, *libraries)}
    for number, variant in variants.items():
        known |= set(variant)
        runs[f"variant{number}"] = java_tools.verify(ctx.variant_jar(number, stem), source, *libraries)
    missing = {}
    for label, results in runs.items():
        for name, failure in sorted(results.items()):
            if failure is None:
                continue
            error, message = (failure + ("",))[:2]
            if error == "NoClassDefFoundError" and message + ".class" not in known:
                missing[message] = missing.get(message, 0) + 1
            else:
                problems.setdefault(f"{label}:hotspot", []).append(f"{name}: {error}: {message[:200]}")
    final = runs["final"]
    return dict(linked=sum(r is None for r in final.values()), classes=len(final),
                needing_absent_classes=sum(missing.values()), absent_classes=len(missing),
                absent_sample=sorted(missing, key=missing.get, reverse=True)[:20])


def _count(values):
    counts = {}
    for value in values:
        counts[value] = counts.get(value, 0) + 1
    return counts


def run(ctx):
    stem = s05_cleanup.output_stem()
    source = ctx.jar(stem)
    entries = jar.read(source)
    classes = jar.classes(entries)

    from ..checks import CheckCache, problems as java_problems, string_field, string_reads
    variants = {n: jar.classes(jar.read(ctx.variant_jar(n, stem))) for n in range(config.VARIANT_COUNT)}
    problems = s03_structure.check_classes(classes, "final")
    for number, variant in variants.items():
        problems.update(s03_structure.check_classes({**classes, **variant}, f"variant{number}"))
    cache = CheckCache(ctx.out, string_field(classes))
    labels = ["final"] + [f"variant{n}" for n in variants]
    outcomes = cache.run_many([classes, *variants.values()])
    cache.save()
    remaining = {}
    for label, (results, _) in zip(labels, outcomes):
        problems.update(java_problems(results, label))
        reads = string_reads(results)
        if label == "final":
            remaining = {name: dict(constant=c, all=a) for name, (c, a) in sorted(reads.items())}
        if _narumi.constant_reads(reads):
            problems[f"{label}:string_table_reads"] = [f"{n}: {c}" for n, (c, _) in sorted(reads.items()) if c]
    cached = sum(hits for _, hits in outcomes)

    procyon = java_tools.procyon(source, procyon_sample(classes, config.PROCYON_SAMPLE))
    if procyon:
        for name, error in procyon.items():
            if error:
                problems.setdefault("final:procyon", []).append(f"{name}: {error}")

    hotspot = hotspot_verify(ctx, source, classes, variants, stem, problems)

    comparison = compare(config.PREVIOUS_FINAL, classes, ctx) if config.PREVIOUS_FINAL.is_file() else None
    if comparison and comparison["lost"]:
        problems["final:lost_classes"] = comparison["lost"]

    if problems:
        summary = "\n".join(f"  {kind}: {len(items)}, e.g. {items[0]}" for kind, items in sorted(problems.items()))
        raise BuildError(f"final checks failed:\n{summary}")

    # Kept outputs are compressed; stage jars are stored uncompressed.
    jar.write(ctx.out / "final.jar", entries, compress=True)
    for number in range(config.VARIANT_COUNT):
        variant_entries = jar.read(ctx.variant_jar(number, stem))
        jar.write(ctx.variant_jar(number, "final"), variant_entries, compress=True)
    s02 = ctx.report("s02_variants")
    return dict(
        headline=(f"{ctx.out.name}/final.jar: {len(classes)} classes, {len(jar.resources(entries))} resources, "
                  f"all checks pass; HotSpot linked {hotspot['linked']}, "
                  f"{hotspot['needing_absent_classes']} need classes the client does not ship"),
        classes_in=len(classes), classes_out=len(classes), changed=0, rejected_count=0,
        java_checked=len(classes) + sum(map(len, variants.values())), java_cached=cached,
        final_sha256=jar.sha256(ctx.out / "final.jar"),
        resources=sorted(jar.resources(entries)),
        constant_index_string_reads=0,
        other_string_field_reads=remaining,
        procyon=procyon if procyon is not None else "skipped: Procyon (Recaf) not found",
        hotspot=hotspot,
        variants_chosen={name: choice["variant"] for name, choice in s02["chosen"].items()},
        comparison=comparison,
    )
