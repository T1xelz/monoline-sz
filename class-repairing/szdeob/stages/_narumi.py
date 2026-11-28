"""Shared step: run narumi transformers on the base jar and on every variant jar.

The base jar runs in one JVM (narumi already uses every core inside it), then the
variant jars run config.NARUMI_JOBS at a time. The base
jar is transformed incrementally: narumi's output for a class depends on that
class, the transformer code, the class hierarchy (frame computation) and
strings.dat, so it is cached under out/cache/narumi/ by those keys and only
classes without a cached output are run again, with the rest as a library.
"""
import hashlib
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from zipfile import ZipFile

from .. import config, jar, java_tools
from ..classfile import summary
from ..errors import BuildError

def libraries(ctx, *extra):
    from . import s01_restore
    return [str(path) for path in (*extra, *s01_restore.library_jars(ctx)) if path and path.is_file()]


def _run_narumi(ctx, entries, transformers, libs, log_name, memory):
    """Transform {entry: bytes}; return the transformed classes."""
    with tempfile.TemporaryDirectory(dir=ctx.out / "cache") as tmp:
        source, target = Path(tmp) / "in.jar", Path(tmp) / "out.jar"
        jar.write(source, entries)
        java_tools.narumi(source, target, transformers, libs, log=ctx.logs / f"{log_name}.log", memory=memory)
        after = jar.classes(jar.read(target))
    before = jar.classes(entries)
    if set(before) != set(after):
        lost = sorted(set(before) - set(after))
        added = sorted(set(after) - set(before))
        raise BuildError(f"narumi changed the class set ({log_name}): lost {lost[:10]}, added {added[:10]}")
    return after


def _hierarchy_digest(classes):
    digest = hashlib.sha256()
    for entry in sorted(classes):
        info = summary(classes[entry])
        digest.update(f"{info.name}:{info.super_name}:{','.join(info.interfaces)};".encode())
    return digest.hexdigest()


def _cache_prefix(classes, resources, transformers, libs):
    parts = [",".join(transformers), java_tools.sources_digest(), _hierarchy_digest(classes),
             hashlib.sha256(resources.get("strings.dat", b"")).hexdigest()]
    parts += [jar.sha256(path) for path in libs]
    return hashlib.sha256("|".join(parts).encode()).hexdigest()[:24]


def _reachable(roots, classes):
    """Entries of `classes` that the `roots` reference, with their supertypes, transitively.

    Frame computation asks for common superclasses of the types a method uses,
    so every referenced class and its whole supertype chain must be present.
    """
    from .s02_variants import referenced_names
    pending = [name + ".class" for name in referenced_names(roots)]
    seen = set()
    while pending:
        entry = pending.pop()
        if entry in seen or entry not in classes:
            continue
        seen.add(entry)
        info = summary(classes[entry])
        pending.extend(f"{name}.class" for name in (info.super_name, *info.interfaces) if name)
    return seen


def transform(ctx, source, target, transformers, libs, log_name, memory=None, incremental=False):
    """Run narumi on a jar and write the result deterministically; return statistics."""
    entries = jar.read(source)
    classes, resources = jar.classes(entries), jar.resources(entries)
    keys = {entry: hashlib.sha256(data).hexdigest() for entry, data in classes.items()}
    store_path, store = None, {}
    if incremental and config.CLASS_CACHE:
        store_path = ctx.out / "cache" / "narumi" / f"{_cache_prefix(classes, resources, transformers, libs)}.jar"
        if store_path.is_file():
            store = jar.read(store_path)
    misses = {entry: data for entry, data in classes.items() if keys[entry] not in store}
    memory = memory or config.NARUMI_HEAP
    mode = "full"
    if store and len(misses) <= config.INCREMENTAL_LIMIT * len(classes):
        mode = "incremental"
        after = {entry: store[keys[entry]] for entry in classes if entry not in misses}
        if misses:
            # Unchanged classes the rerun ones can reach stay visible to narumi for
            # hierarchy and frames; loading all 62k would cost more than the run.
            with tempfile.TemporaryDirectory(dir=ctx.out / "cache") as tmp:
                library = Path(tmp) / "unchanged.jar"
                jar.write(library, {entry: classes[entry] for entry in _reachable(misses, classes)
                                    if entry in after})
                after.update(_run_narumi(ctx, {**resources, **misses}, transformers,
                                         [str(library), *libs], log_name, memory))
    else:
        after = _run_narumi(ctx, entries, transformers, libs, log_name, memory)
    if store_path is not None:
        jar.write(store_path, {keys[entry]: after[entry] for entry in classes})
    # Resources always come from the input; narumi may drop or rewrite them.
    jar.write(target, {**resources, **after})
    changed = sum(classes[name] != after[name] for name in classes)
    return dict(classes=len(classes), changed=changed, mode=mode,
                transformed=len(misses) if mode == "incremental" else len(classes))


def constant_reads(counts):
    return sum(constant for constant, _ in counts.values())


def all_reads(counts):
    return sum(total for _, total in counts.values())


def run_on_all(ctx, transformers, source_stem, source_variant_stem, target_stem, log_prefix):
    base_source = ctx.jar(source_stem)
    base_classes = jar.classes(jar.read(base_source))
    # Variants get only the classes they can reach (game, libs, JDK) in one small jar:
    # the full libraries in every variant JVM cost gigabytes of heap.
    hierarchy = {}
    for path in libraries(ctx):
        hierarchy.update(jar.classes(jar.read(path)))
    hierarchy.update(base_classes)
    # The base jar first, then the variants: one big JVM at a time bounds memory.
    stats = dict(base=transform(ctx, base_source, ctx.jar(target_stem), transformers, libraries(ctx),
                                f"{log_prefix}-base", incremental=True))
    with tempfile.TemporaryDirectory(dir=ctx.out / "cache") as tmp, \
            ThreadPoolExecutor(max(1, config.NARUMI_JOBS)) as pool:
        variants = {}
        for number in range(config.VARIANT_COUNT):
            source = ctx.variant_jar(number, source_variant_stem)
            variant_classes = jar.classes(jar.read(source))
            # The classes a variant can reach, minus its own family classes.
            library = Path(tmp) / f"base-for-variant{number}.jar"
            jar.write(library, {entry: hierarchy[entry]
                                for entry in _reachable(variant_classes, hierarchy)
                                if entry not in variant_classes})
            variants[number] = pool.submit(
                transform, ctx, source, ctx.variant_jar(number, target_stem), transformers,
                [str(library)], f"{log_prefix}-variant{number}", config.VARIANT_HEAP)
        for number, future in variants.items():
            stats[f"variant{number}"] = future.result()
    return stats
