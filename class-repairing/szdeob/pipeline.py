"""Stage runner with content-addressed skipping."""
import hashlib
import importlib
import json
import shutil
import time
from pathlib import Path

from . import config, jar
from .errors import BuildError

STAGES = ("s01_restore", "s02_variants", "s03_structure",
          "s04_transform", "s05_cleanup", "s06_verify")
_COMMON = ("__init__.py", "config.py", "jar.py", "classfile.py", "pipeline.py", "errors.py", "java_tools.py", "checks.py")


def stage_modules():
    return [importlib.import_module(f"szdeob.stages.{name}") for name in STAGES]


def find_stage(token):
    for index, module in enumerate(stage_modules()):
        if token in (module.NAME, str(index + 1), f"{index + 1:02d}", STAGES[index]):
            return index
    raise BuildError(f"unknown stage {token!r}; run `python -m szdeob stages`")


class Context:
    def __init__(self, out):
        self.out = Path(out)
        self.stages = self.out / "stages"
        self.reports = self.out / "reports"
        self.logs = self.out / "logs"
        self.variants = self.out / "variants"
        self._tables = None

    def jar(self, stem):
        return self.stages / f"{stem}.jar"

    def variant_jar(self, number, stem):
        return self.variants / str(number) / f"{stem}.jar"

    def report(self, module_name):
        path = self.reports / f"{module_name}.json"
        if not path.is_file():
            raise BuildError(f"report {path} is missing; run the earlier stages first")
        return json.loads(path.read_text(encoding="utf-8"))

    @property
    def tables(self):
        if self._tables is None:
            from . import tables
            self._tables = tables.load()
        return self._tables


def _code_digest(module):
    root = Path(__file__).resolve().parent
    digest = hashlib.sha256()
    files = [root / name for name in _COMMON] + [Path(module.__file__)]
    files += [config.ROOT / name for name in getattr(module, "CODE", ())]
    for path in files:
        digest.update(path.relative_to(config.ROOT).as_posix().encode())
        digest.update(path.read_bytes())
    if getattr(module, "USES_JAVA", False):
        from . import java_tools
        digest.update(java_tools.sources_digest().encode())
    return digest.hexdigest()


def _file_digest(path, memo):
    path = Path(path)
    if not path.exists():
        return None
    if path.is_dir():
        return {p.relative_to(path).as_posix(): _file_digest(p, memo)
                for p in sorted(path.rglob("*")) if p.is_file()}
    key = (str(path), path.stat().st_mtime_ns, path.stat().st_size)
    if key not in memo:
        memo[key] = jar.sha256(path)
    return memo[key]


def build(out=None, start=None, stop=None, force=False, clean=False, log=print):
    out = Path(out or config.OUT)
    if clean:
        for name in ("stages", "reports", "logs", "variants", "final.jar"):
            target = out / name
            if target.is_dir():
                shutil.rmtree(target)
            elif target.exists():
                target.unlink()
        # Stage stamps go; per-class caches (out/cache/checks, out/cache/narumi) stay,
        # their keys already cover everything their results depend on.
        for stamp in (out / "cache").glob("*.json"):
            stamp.unlink()
    ctx = Context(out)
    for directory in (ctx.stages, ctx.reports, ctx.logs, out / "cache"):
        directory.mkdir(parents=True, exist_ok=True)
    modules = stage_modules()
    first = find_stage(start) if start else 0
    last = find_stage(stop) if stop else len(modules) - 1
    memo = {}
    results = []
    for index in range(first, last + 1):
        module, name = modules[index], STAGES[index]
        plan = module.plan(ctx)
        key = hashlib.sha256(json.dumps(dict(
            code=_code_digest(module),
            inputs={str(p): _file_digest(p, memo) for p in plan["inputs"]},
            params=plan.get("params", {}),
        ), sort_keys=True).encode()).hexdigest()
        stamp = out / "cache" / f"{name}.json"
        report_path = ctx.reports / f"{name}.json"
        cached = json.loads(stamp.read_text()) if stamp.is_file() else None
        outputs_ok = cached and all(_file_digest(p, memo) == cached["outputs"].get(str(p))
                                    for p in plan["outputs"]) and report_path.is_file()
        forced = force or (start is not None and index == first)
        if cached and cached["key"] == key and outputs_ok and not forced:
            log(f"[{index + 1:02d}] {module.NAME}: up to date")
            results.append(json.loads(report_path.read_text(encoding="utf-8")))
            continue
        log(f"[{index + 1:02d}] {module.NAME}: running")
        began = time.time()
        report = module.run(ctx)
        report = dict(stage=name, title=module.TITLE, seconds=round(time.time() - began, 1), **report)
        report_path.write_text(json.dumps(report, indent=1, ensure_ascii=False, sort_keys=False) + "\n",
                               encoding="utf-8")
        memo.clear()
        stamp.write_text(json.dumps(dict(key=key, outputs={str(p): _file_digest(p, memo)
                                                           for p in plan["outputs"]}), indent=1))
        results.append(report)
        log(f"[{index + 1:02d}] {module.NAME}: {report.get('headline', 'done')} ({report['seconds']} s)")
    _summary(ctx, modules)
    return results


def _summary(ctx, modules):
    stages = {}
    for name in STAGES:
        path = ctx.reports / f"{name}.json"
        if path.is_file():
            report = json.loads(path.read_text(encoding="utf-8"))
            stages[name] = {key: report.get(key) for key in
                            ("title", "headline", "classes_in", "classes_out", "changed", "rejected_count",
                             "skipped", "seconds") if key in report}
    final = ctx.out / "final.jar"
    summary = dict(final=str(final) if final.is_file() else None,
                   final_sha256=jar.sha256(final) if final.is_file() else None,
                   stages=stages)
    (ctx.reports / "summary.json").write_text(json.dumps(summary, indent=1, ensure_ascii=False) + "\n",
                                              encoding="utf-8")
