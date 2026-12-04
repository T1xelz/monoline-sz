"""Verified patch plans owned by a persistent runtime, never by client-supplied addresses."""
import hashlib
import json
from pathlib import Path
from uuid import uuid4

from .class_patch import execute_report, plan_patch, preview_class, verify_source


def prepare_plan(rt, name, source, method=None, descriptor=None, loader=None, classpath=()):
    source = Path(source).resolve()
    if source.suffix.lower() != ".class":
        raise ValueError("choose a standard .class file")
    data = source.read_bytes()
    with rt.process.snapshot():
        rt._uc = None
        report = plan_patch(rt, name, data, method, descriptor, loader)
        report["source"] = str(source)
        if report["ready"]:
            preview = preview_class(rt, report)
    if report["ready"]:
        try:
            report["verification"] = verify_source(rt, report["class_name"], preview, classpath)
        except (ValueError, OSError, RuntimeError) as error:
            report.update(ready=False, verification_error=str(error))
    return report


def restore_backup(rt, path):
    try:
        report = json.loads(Path(path).read_text(encoding="utf-8"))
        if not isinstance(report, dict) or not isinstance(report.get("writes"), list):
            raise ValueError("expected a class-patch backup")
        return execute_report(rt, report, restoring=True, backup=path)
    except (KeyError, TypeError) as error:
        raise ValueError(f"invalid class-patch backup: {error}") from error


class PatchSession:
    def __init__(self, runtime):
        self.runtime = runtime
        self.pending = None

    def plan(self, name, source, method=None, descriptor=None, loader=None, classpath=()):
        self.pending = None
        report = prepare_plan(self.runtime, name, source, method, descriptor, loader, classpath)
        token = None
        if report["ready"] and report["writes"]:
            token = uuid4().hex
            self.pending = (token, report)
        return dict(token=token, class_name=report["class_name"], source=report["source"],
                    ready=report["ready"], changed=len(report["writes"]), methods=report["methods"],
                    verification=report.get("verification"), verification_error=report.get("verification_error"))

    def apply(self, token):
        if self.pending is None or token != self.pending[0]:
            raise ValueError("plan expired; check the class file again")
        _, report = self.pending
        self.pending = None
        data = Path(report["source"]).read_bytes()
        if hashlib.sha256(data).hexdigest() != report["source_sha256"]:
            raise ValueError("source file changed after verification; check it again")
        return execute_report(self.runtime, report)

    def restore(self, backup):
        self.pending = None
        return restore_backup(self.runtime, backup)
