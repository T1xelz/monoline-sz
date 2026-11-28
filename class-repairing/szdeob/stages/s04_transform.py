"""strings.dat -> ldc and control-flow cleanup in one narumi run.

StringDatInlineTransformer then UniversalFlowTransformer (plus the nop and empty
try-catch cleanup szdeob.Run always appends): reading, analysing and writing the
classes once instead of once per transformer.
"""
from .. import config
from . import _narumi, s02_variants

NAME = "transform"
TITLE = "strings.dat -> ldc, UniversalFlow"
USES_JAVA = True
CODE = ("szdeob/stages/_narumi.py",)
OUTPUT = "04-transformed"
TRANSFORMERS = ["strings", "flow"]


def plan(ctx):
    variants = [ctx.variant_jar(n, "raw") for n in range(config.VARIANT_COUNT)]
    outputs = [ctx.jar(OUTPUT)] + [ctx.variant_jar(n, OUTPUT) for n in range(config.VARIANT_COUNT)]
    from . import s01_restore
    libs = s01_restore.library_jars(ctx)
    return dict(inputs=[ctx.jar(s02_variants.OUTPUT), *variants, *libs], outputs=outputs,
                params=dict(transformers=TRANSFORMERS))


def run(ctx):
    from .. import jar
    from ..checks import CheckCache, string_field, string_reads

    def reads(path, cache):
        results, _ = cache.run(jar.classes(jar.read(path)))
        return string_reads(results)

    # s03 already checked the input, so these counts come from its cache.
    field = string_field(jar.classes(jar.read(ctx.jar(s02_variants.OUTPUT))))
    before = reads(ctx.jar(s02_variants.OUTPUT), CheckCache(ctx.out, field))
    stats = _narumi.run_on_all(ctx, TRANSFORMERS, s02_variants.OUTPUT, "raw", OUTPUT, "s04-transform")
    cache = CheckCache(ctx.out, field, full=False)
    after = reads(ctx.jar(OUTPUT), cache)
    variants_left = {n: _narumi.constant_reads(reads(ctx.variant_jar(n, OUTPUT), cache))
                     for n in range(config.VARIANT_COUNT)}
    cache.save()
    base = stats["base"]
    return dict(
        headline=f"{base['changed']} of {base['classes']} classes changed ({base['mode']}, "
                 f"{base['transformed']} run through narumi); constant-index "
                 f"string-table reads {_narumi.constant_reads(before)} -> {_narumi.constant_reads(after)} "
                 f"({_narumi.all_reads(after)} non-constant reads remain)",
        classes_in=base["classes"], classes_out=base["classes"], changed=base["changed"],
        string_field=field,
        constant_reads_before=_narumi.constant_reads(before),
        constant_reads_after=_narumi.constant_reads(after),
        all_reads_before=_narumi.all_reads(before), all_reads_after=_narumi.all_reads(after),
        reads_left={name: dict(constant=c, all=a) for name, (c, a) in sorted(after.items())},
        variant_constant_reads_left=variants_left,
        rejected_count=_narumi.constant_reads(after),
        transform=stats,
    )
