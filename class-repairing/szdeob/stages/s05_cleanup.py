"""Optional STALZONE cleanups: number strategies, field accessors, dead strategy fields.

Off by default; enable with SZDEOB_CLEANUP=1. When off, s08 takes s06's output.
"""
from .. import config
from . import _narumi, s04_transform

NAME = "cleanup"
TITLE = "NumberStrategy / FieldAccessor / DeadStrategy (optional)"
USES_JAVA = True
CODE = ("szdeob/stages/_narumi.py",)
OUTPUT = "05-cleanup"
TRANSFORMERS = ["number-strategy", "field-accessor", "universal-number", "dead-strategy"]


def output_stem():
    return OUTPUT if config.CLEANUP else s04_transform.OUTPUT


def plan(ctx):
    if not config.CLEANUP:
        return dict(inputs=[], outputs=[], params=dict(enabled=False))
    variants = [ctx.variant_jar(n, s04_transform.OUTPUT) for n in range(config.VARIANT_COUNT)]
    outputs = [ctx.jar(OUTPUT)] + [ctx.variant_jar(n, OUTPUT) for n in range(config.VARIANT_COUNT)]
    return dict(inputs=[ctx.jar(s04_transform.OUTPUT), *variants], outputs=outputs,
                params=dict(enabled=True, transformers=TRANSFORMERS))


def run(ctx):
    if not config.CLEANUP:
        return dict(headline="skipped (SZDEOB_CLEANUP is not 1)", skipped=True, rejected_count=0)
    stats = _narumi.run_on_all(ctx, TRANSFORMERS, s04_transform.OUTPUT, s04_transform.OUTPUT, OUTPUT, "s05-cleanup")
    return dict(
        headline=f"{stats['base']['changed']} of {stats['base']['classes']} classes changed",
        classes_in=stats["base"]["classes"], classes_out=stats["base"]["classes"],
        changed=stats["base"]["changed"], rejected_count=0, transform=stats,
    )
