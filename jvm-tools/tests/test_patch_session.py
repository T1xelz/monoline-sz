import hashlib
import io
import json
import sys
import unittest
from contextlib import contextmanager
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sz
from sza import patch_session


class Process:
    pid = 42
    depth = 0

    @contextmanager
    def snapshot(self):
        self.depth += 1
        try:
            yield
        finally:
            self.depth -= 1


class PatchSessionTests(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.source = Path(directory.name) / "Edited.class"
        self.source.write_bytes(b"original source")
        self.rt = SimpleNamespace(process=Process(), classes=[])
        self.report = dict(class_name="Example", source=str(self.source),
                           source_sha256=hashlib.sha256(self.source.read_bytes()).hexdigest(),
                           ready=True, writes=[dict(address="0x1234", patch="secret bytes")],
                           methods=[dict(method="run", descriptor="()V", status="ready")])

    def test_plan_is_verified_and_client_gets_no_write_addresses(self):
        def plan(*args):
            self.assertEqual(self.rt.process.depth, 1)
            return deepcopy(self.report)
        def verify(*args):
            self.assertEqual(self.rt.process.depth, 0)
            return {"asm": "ok", "hotspot": "ok"}
        with patch.object(patch_session, "plan_patch", side_effect=plan), patch.object(
                patch_session, "preview_class", return_value=b"preview"), patch.object(
                patch_session, "verify_source", side_effect=verify):
            session = patch_session.PatchSession(self.rt)
            public = session.plan("Example", self.source)
        self.assertTrue(public["token"])
        self.assertNotIn("writes", public)
        self.assertNotIn("secret bytes", json.dumps(public))
        self.assertEqual(public["verification"]["hotspot"], "ok")

    def test_verifier_failure_keeps_report_but_never_creates_token(self):
        with patch.object(patch_session, "plan_patch", return_value=deepcopy(self.report)), patch.object(
                patch_session, "preview_class", return_value=b"preview"), patch.object(
                patch_session, "verify_source", side_effect=ValueError("bad stack map")):
            session = patch_session.PatchSession(self.rt)
            public = session.plan("Example", self.source)
        self.assertFalse(public["ready"])
        self.assertIsNone(public["token"])
        self.assertIn("bad stack map", public["verification_error"])
        self.assertEqual(public["methods"][0]["method"], "run")

    def test_blocked_and_unchanged_plans_have_no_apply_token(self):
        for changes in ({"ready": False}, {"writes": []}):
            report = dict(self.report, **changes)
            with patch.object(patch_session, "prepare_plan", return_value=report):
                session = patch_session.PatchSession(self.rt)
                self.assertIsNone(session.plan("Example", self.source)["token"])
                self.assertIsNone(session.pending)

    def test_new_plan_invalidates_old_token_and_apply_is_single_use(self):
        with patch.object(patch_session, "prepare_plan", side_effect=lambda *args: deepcopy(self.report)), patch.object(
                patch_session, "execute_report", return_value={"applied": True}) as execute:
            session = patch_session.PatchSession(self.rt)
            old = session.plan("Example", self.source)["token"]
            new = session.plan("Example", self.source)["token"]
            with self.assertRaisesRegex(ValueError, "expired"):
                session.apply(old)
            self.assertTrue(session.apply(new)["applied"])
            with self.assertRaisesRegex(ValueError, "expired"):
                session.apply(new)
            execute.assert_called_once()

    def test_source_edit_or_write_failure_consumes_token(self):
        with patch.object(patch_session, "prepare_plan", side_effect=lambda *args: deepcopy(self.report)), patch.object(
                patch_session, "execute_report", side_effect=RuntimeError("guard failed")) as execute:
            session = patch_session.PatchSession(self.rt)
            token = session.plan("Example", self.source)["token"]
            self.source.write_bytes(b"edited after preview")
            with self.assertRaisesRegex(ValueError, "source file changed"):
                session.apply(token)
            execute.assert_not_called()
            self.assertIsNone(session.pending)
            self.source.write_bytes(b"original source")
            token = session.plan("Example", self.source)["token"]
            with self.assertRaisesRegex(RuntimeError, "guard failed"):
                session.apply(token)
            self.assertIsNone(session.pending)

    def test_restore_invalidates_pending_plan_and_checks_backup_shape(self):
        with patch.object(patch_session, "prepare_plan", return_value=self.report), patch.object(
                patch_session, "restore_backup", return_value={"restored": True}):
            session = patch_session.PatchSession(self.rt)
            session.plan("Example", self.source)
            self.assertTrue(session.restore("backup.json")["restored"])
            self.assertIsNone(session.pending)
        path = self.source.with_suffix(".json")
        path.write_text("[]")
        with self.assertRaisesRegex(ValueError, "expected a class-patch"):
            patch_session.restore_backup(self.rt, path)

    def test_serve_keeps_runtime_and_writes_outside_snapshot(self):
        requests = [dict(id=1, op="patch_plan", name="Example", source=str(self.source)),
                    dict(id=2, op="patch_apply", token="checked-token", writes=[dict(address="0")]),
                    dict(id=3, op="patch_apply", token="checked-token"),
                    dict(id=4, op="classes")]
        def execute(rt, report):
            self.assertIs(rt, self.rt)
            self.assertEqual(rt.process.depth, 0)
            self.assertEqual(report["writes"][0]["address"], "0x1234")
            return {"applied": True, "backup": "backup.json"}
        output = io.StringIO()
        with patch.object(sz, "JavaRuntime", return_value=self.rt) as runtime, patch.object(
                patch_session, "prepare_plan", return_value=self.report), patch.object(
                patch_session, "uuid4", return_value=SimpleNamespace(hex="checked-token")), patch.object(
                patch_session, "execute_report", side_effect=execute), patch.object(
                sys, "stdin", io.StringIO("\n".join(map(json.dumps, requests)))), patch.object(sys, "stdout", output):
            sz.cmd_serve(self.rt.process, None)
        messages = [json.loads(line) for line in output.getvalue().splitlines()]
        self.assertTrue(messages[2]["result"]["applied"])
        self.assertFalse(messages[3]["ok"])
        self.assertTrue(messages[4]["ok"])
        runtime.assert_called_once()

    def test_serve_refresh_expires_old_plan(self):
        requests = [dict(id=1, op="patch_plan", name="Example", source=str(self.source)),
                    dict(id=2, op="refresh"), dict(id=3, op="patch_apply", token="old-token")]
        output = io.StringIO()
        with patch.object(sz, "JavaRuntime", return_value=self.rt), patch.object(
                patch_session, "prepare_plan", return_value=self.report), patch.object(
                patch_session, "uuid4", return_value=SimpleNamespace(hex="old-token")), patch.object(
                patch_session, "execute_report") as execute, patch.object(
                sys, "stdin", io.StringIO("\n".join(map(json.dumps, requests)))), patch.object(sys, "stdout", output):
            sz.cmd_serve(self.rt.process, None)
        self.assertIn("expired", json.loads(output.getvalue().splitlines()[-1])["error"])
        execute.assert_not_called()


if __name__ == "__main__":
    unittest.main()
