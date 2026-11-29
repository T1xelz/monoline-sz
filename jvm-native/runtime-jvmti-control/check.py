"""Build a fixture and prove JVMTI redefine/restore on the configured desktop JDK."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "class-repairing"))
from szdeob.java_tools import _tool  # noqa: E402


def run(command, log=None):
    result = subprocess.run(list(map(str, command)), capture_output=True, text=True,
                            encoding="utf-8", errors="replace", timeout=90)
    text = result.stdout + result.stderr
    if log is not None:
        Path(log).write_text(text, encoding="utf-8")
    if result.returncode:
        raise RuntimeError(text)
    return text


def check(dll, output):
    dll, output = Path(dll).resolve(), Path(output).resolve()
    if not dll.is_file():
        raise ValueError(f"control DLL not found: {dll}")
    source = Path(__file__).with_name("HotSwapControl.java").read_text(encoding="utf-8")
    if source.count("return 10;") != 1:
        raise ValueError("control source must have exactly one original return value")
    for name, text in (("original", source), ("replacement", source.replace("return 10;", "return 20;"))):
        folder = output / name
        folder.mkdir(parents=True, exist_ok=True)
        java = folder / "HotSwapControl.java"
        java.write_text(text, encoding="utf-8")
        run([_tool("javac"), "--release", "9", "-g", "-d", folder, java])
    original = output / "original" / "HotSwapControl.class"
    replacement = output / "replacement" / "HotSwapControl.class"
    command = [_tool("java"), f"-agentpath:{dll}", "-Xbatch", "-XX:CompileThreshold=100",
               "-XX:+PrintCompilation", "-cp", original.parent, "HotSwapControl", dll, original, replacement]
    log = run(command, output / "control.log")
    assert "CONTROL redefine-and-restore=passed" in log, log
    assert log.count("CONTROL value=10 caller=11") == 3, log
    assert "CONTROL invalid-class=rejected" in log, log
    assert "CONTROL value=20 caller=21" in log, log
    caller_lines = [line for line in log.splitlines() if "HotSwapControl::caller" in line]
    assert any("made not entrant" in line for line in caller_lines), log
    assert any("made not entrant" not in line for line in caller_lines), log
    report = dict(result="passed", created_utc=datetime.now(timezone.utc).isoformat(), command=list(map(str, command)),
                  java_version=run([_tool("java"), "-version"]),
                  dll_sha256=hashlib.sha256(dll.read_bytes()).hexdigest(),
                  original_sha256=hashlib.sha256(original.read_bytes()).hexdigest(),
                  replacement_sha256=hashlib.sha256(replacement.read_bytes()).hexdigest(),
                  changes=[10, 20, 10], game_process_used=False)
    (output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dll", required=True)
    parser.add_argument("--out", default="out/jvmti-control")
    args = parser.parse_args()
    check(args.dll, args.out)
