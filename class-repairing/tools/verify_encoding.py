"""Reproducible class -> E629 -> class checks, optionally executing in the target.

    python -m tools.verify_encoding [--target-pid PID] [--out out/encoding-verify]
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import uuid
from zipfile import ZipFile

from szdeob import config, jar
from szdeob.decoder.restore_class import restore_class
from szdeob.encoding_coverage import class_features, matrix
from szdeob.java_tools import _tool, narumi_classpath
from szdeob.pack import encode_archive
from szdeob.tables import load


FIXTURES = config.ROOT / "tests" / "fixtures" / "encoding"
NATIVE = config.ROOT.parent / "jvm-native"


def save_report(path, report):
    temporary = path.with_suffix(".json.tmp")
    temporary.write_text(json.dumps(report, indent=2), encoding="utf-8")
    os.replace(temporary, path)


@contextmanager
def native_build_lock():
    import msvcrt

    with (NATIVE / "build" / "encoding-build.lock").open("a+b") as handle:
        if handle.tell() == 0:
            handle.write(b"0")
            handle.flush()
        handle.seek(0)
        try:
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        except OSError as error:
            raise RuntimeError("another encoding harness is using the native build") from error
        try:
            yield
        finally:
            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)


def target_identity(pid, tables):
    from szdeob.runtime.process import Process

    with Process(pid) as process:
        if Path(process.path).name.lower() != "stalzonew.exe":
            raise ValueError(f"PID {pid} is not stalzonew.exe")
        module = process.module("jvm.dll")
        if module is None:
            raise ValueError(f"PID {pid} has no loaded jvm.dll")
        sha = hashlib.sha256(Path(module.path).read_bytes()).hexdigest()
        if sha != tables.jvm_sha256:
            raise ValueError("loaded target JVM does not match the encoder tables")
        return dict(pid=pid, jvm_path=module.path, jvm_sha256=sha)


def command(arguments, cwd=None, timeout=180):
    result = subprocess.run(list(map(str, arguments)), cwd=cwd, capture_output=True,
                            text=True, encoding="utf-8", errors="replace", timeout=timeout)
    if result.returncode:
        raise RuntimeError(f"command failed ({result.returncode}): {arguments[0]}\n"
                           + (result.stdout + result.stderr)[-6000:])
    return result.stdout.strip()


def checked_output(text):
    if text != "42":
        raise ValueError(f"fixture returned {text!r}, expected '42'")


def target_result(progress, detail, binary_name):
    """A fresh matching invocation and a completed step are both required."""
    if "step protected_class: error:" in progress or "hardware fault" in progress:
        raise RuntimeError(progress + "\n" + detail)
    if "all steps finished" not in progress:
        return False
    expected = f"invoked {binary_name}.value(), result=42"
    if "step protected_class: done in " not in progress or expected not in detail.splitlines():
        raise RuntimeError("target did not confirm the expected invocation\n" + progress + "\n" + detail)
    return True


def run_target(source, name, run_id, index, pid, work):
    check = work / "runtime-check.json"
    check.write_text(json.dumps(dict(edits=[], verify=dict(method="value", expected_int=42))),
                     encoding="utf-8")
    tag = f"encoding_{run_id}_{index}"
    print(f"  target: building {name}", flush=True)
    release = work / f"probe-{index}"
    release.mkdir()
    with native_build_lock():
        command(["cmake", "-S", NATIVE, "-B", NATIVE / "build",
                 f"-DSZ_JVM_PROBE_TAG={tag}", f"-DSZ_JVM_PROBE_CLASS={source}",
                 "-DSZ_JVM_PROBE_BYTECODE_PATCH=", "-DSZ_JVM_PROBE_BYTECODE_EDIT=",
                 f"-DSZ_JVM_PROBE_BYTECODE_EDITS_FILE={check}"], timeout=180)
        command(["cmake", "--build", NATIVE / "build", "--config", "Release",
                 "--target", "sz_jvm_probe"], timeout=300)
        shutil.copy2(NATIVE / "build" / "Release" / f"sz_jvm_probe_{tag}.dll", release)
        unicorn = NATIVE / "build" / "Release" / "unicorn.dll"
        if unicorn.is_file():
            shutil.copy2(unicorn, release)
    progress_path = release / "probe.log"
    detail_path = release / "protected-class-probe.txt"
    for path in (progress_path, detail_path):
        path.write_text("", encoding="utf-8")
    (release / "probe-steps.txt").write_text("protected_class\n", encoding="ascii")
    shell = shutil.which("pwsh") or "powershell.exe"
    command([shell, "-NoProfile", "-File", NATIVE / "tools" / "load-probe.ps1",
             "-ProcessId", str(pid), "-DllPath", release / f"sz_jvm_probe_{tag}.dll"], timeout=60)
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        progress = progress_path.read_text(encoding="utf-8", errors="replace")
        detail = detail_path.read_text(encoding="utf-8", errors="replace")
        if target_result(progress, detail, name.replace("/", ".")):
            library = release / f"sz_jvm_probe_{tag}.dll"
            return dict(status="pass", pid=pid, tag=tag, progress=progress, detail=detail,
                        dll_sha256=hashlib.sha256(library.read_bytes()).hexdigest())
        time.sleep(1)
    raise TimeoutError("target probe timed out; inspect current probe.log and protected-class-probe.txt")


def run_case(source, original, work, tables, run_id, index, pid):
    data = source.read_bytes()
    features = class_features(data)
    name = features["name"]
    case = dict(name=name, input_sha256=hashlib.sha256(data).hexdigest(), features=features,
                original="not_run", roundtrip="not_run", restored_execution="not_run",
                target=dict(status="not_run"))
    stage = "original"
    try:
        print(f"checking {name}", flush=True)
        baseline = command([_tool("java"), "-Xverify:all", "-cp", original, name.replace("/", ".")])
        checked_output(baseline)
        case["original"] = "pass"
        stage = "roundtrip"
        archive_path = work / f"case-{index}.jar"
        records = encode_archive(source, archive_path, tables)
        case["archive_sha256"] = hashlib.sha256(archive_path.read_bytes()).hexdigest()
        restored, encrypted_hashes = {}, {}
        decoder = tables.decoder()
        with ZipFile(archive_path) as archive:
            for item in records:
                entry = item["entry"]
                encrypted_hashes[entry] = hashlib.sha256(archive.read(entry)).hexdigest()
                restored_name, class_data = restore_class(
                    decoder.read_record(archive, entry), decoder._stream_table,
                    entry, decoder.entry_name, tables.substitutions, tables.hierarchy
                )
                if restored_name != item["name"]:
                    raise ValueError("restored class name differs")
                restored[restored_name + ".class"] = class_data
        restored_path = jar.write(work / f"case-{index}-restored.jar", restored)
        case["roundtrip"] = "pass"
        case["records"] = [dict(item, encrypted_sha256=encrypted_hashes[item["entry"]],
                                restored_sha256=hashlib.sha256(restored[item["name"] + ".class"]).hexdigest())
                           for item in records]
        stage = "restored_execution"
        actual = command([_tool("java"), "-Xverify:all", "-cp", restored_path, name.replace("/", ".")])
        checked_output(actual)
        if baseline != actual:
            raise ValueError("original and restored outputs differ")
        case["restored_execution"] = "pass"
        case["output"] = actual
        if pid is not None:
            stage = "target"
            case["target"] = run_target(source, name, run_id, index, pid, work)
        case["status"] = "pass"
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        case["status"] = "fail"
        case["failed_stage"] = stage
        case["error"] = str(error)
        if stage == "target":
            case["target"] = dict(status="fail", error=str(error))
        else:
            case[stage] = "fail"
        case["timeout"] = isinstance(error, (TimeoutError, subprocess.TimeoutExpired))
        print(f"  FAIL {stage}: {error}", flush=True)
    return case


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-pid", type=int, help="execute fixtures in this running stalzonew process")
    parser.add_argument("--case", action="append", default=[], help="run only this fixture class (repeatable)")
    parser.add_argument("--out", type=Path, default=config.OUT / "encoding-verify")
    args = parser.parse_args(argv)
    if args.target_pid is not None and args.target_pid <= 0:
        parser.error("--target-pid must be positive")
    output = args.out.resolve()
    output.mkdir(parents=True, exist_ok=True)
    run_id = uuid.uuid4().hex[:12]
    work = output / run_id
    work.mkdir()
    destination = output / "report.json"
    report = dict(format=1, run_id=run_id, status="running",
                  command=["python", "-m", "tools.verify_encoding", *(sys.argv[1:] if argv is None else argv)],
                  cases=[], evidence_note="Fixture presence is not proof that every path and operand was executed.")
    save_report(destination, report)
    try:
        tables = load()
        report["jvm_sha256"] = tables.jvm_sha256
        report["reference_java"] = command([_tool("java"), "--version"])
        if args.target_pid is not None:
            report["target_process"] = target_identity(args.target_pid, tables)
        original = work / "original"
        original.mkdir()
        package = f"szdeob.fixtures.r{run_id}"
        java_sources = []
        for source in sorted(FIXTURES.glob("*.java")):
            if source.name == "OpcodeFixtures.java":
                continue
            snapshot = work / source.name
            snapshot.write_text(source.read_text(encoding="utf-8").replace(
                "package szdeob.fixtures;", f"package {package};"), encoding="utf-8")
            java_sources.append(snapshot)
        command([_tool("javac"), "--release", "9", "-g", "-d", original, *java_sources])
        generator = work / "OpcodeFixtures.java"
        generator.write_bytes((FIXTURES / generator.name).read_bytes())
        tools = work / "fixture-tools"
        classpath = os.pathsep.join(narumi_classpath())
        command([_tool("javac"), "-encoding", "UTF-8", "-cp", classpath, "-d", tools, generator])
        command([_tool("java"), "-cp", os.pathsep.join([str(tools), classpath]),
                 "szdeob.fixtures.OpcodeFixtures", original, package.replace(".", "/") + "/opcodes"])
        report["fixture_sha256"] = {path.name: hashlib.sha256(path.read_bytes()).hexdigest()
                                    for path in [*java_sources, generator]}
        report["code_sha256"] = {str(path.relative_to(config.ROOT)): hashlib.sha256(path.read_bytes()).hexdigest()
                                 for path in (config.ROOT / "szdeob" / "encoder.py",
                                              config.ROOT / "szdeob" / "decoder" / "restore_class.py",
                                              config.ROOT / "szdeob" / "decoder" / "class_archive.py",
                                              config.ROOT / "szdeob" / "java" / "src" / "szdeob" / "DynamicCallSiteLowerer.java")}
        sources = sorted(original.rglob("*.class"))
        if args.case:
            missing = set(args.case) - {source.stem for source in sources}
            if missing:
                raise ValueError(f"unknown fixture classes: {sorted(missing)}")
            sources = [source for source in sources if source.stem in args.case]
        for index, source in enumerate(sources):
            case = run_case(source, original, work, tables, run_id, index, args.target_pid)
            report["cases"].append(case)
            # Preserve progress even if a later case or target stops responding.
            report["coverage"] = matrix(report["cases"])
            save_report(destination, report)
            if case.get("timeout"):
                report["error"] = "stopped after timeout; no further native probes were started"
                break
    except (OSError, ValueError, LookupError, RuntimeError, subprocess.TimeoutExpired) as error:
        report["error"] = str(error)
    report["coverage"] = matrix(report["cases"])
    report["status"] = "fail" if report.get("error") or not report["cases"] or any(
        case["status"] != "pass" for case in report["cases"]) else "pass"
    save_report(destination, report)
    save_report(work / "report.json", report)
    print(f"{report['status']}: {len(report['cases'])} fixtures; report: {destination}", flush=True)
    if report.get("error"):
        print(report["error"], flush=True)
    return int(report["status"] != "pass")


if __name__ == "__main__":
    raise SystemExit(main())
