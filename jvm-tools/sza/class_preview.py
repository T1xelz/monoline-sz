"""Readable previews of restored classfiles using the installed ASM and Procyon."""
import os
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from szdeob import config
from szdeob.java_tools import _tool

from .live_classfile import dump_live_class

_HELPER = config.JAVA_SOURCES / "src" / "szdeob" / "ClassPreview.java"


def _run(command):
    try:
        result = subprocess.run(
            command, capture_output=True, text=True, encoding="utf-8", errors="replace",
            timeout=30, creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
        )
    except subprocess.TimeoutExpired as error:
        raise RuntimeError("Class preview timed out after 30 seconds") from error
    except OSError as error:
        raise RuntimeError(f"Cannot start Java preview: {error}") from error
    if result.returncode:
        raise RuntimeError("Class preview failed:\n" + (result.stderr or result.stdout)[-4000:])
    return result.stdout


def preview_bytes(data, class_name, kind, method_name=None, descriptor=None, *, source="static"):
    """Render classfile bytes; an exact method selection applies to bytecode only."""
    if kind not in ("bytecode", "decompile"):
        raise ValueError(f"Unknown preview kind: {kind}")
    name = class_name.replace(".", "/")
    if (not name or any(part in ("", ".", "..") for part in name.split("/"))
            or any(char in name for char in "\\\x00:;[")):
        raise ValueError("Invalid class name")
    if (method_name is None) != (descriptor is None):
        raise ValueError("Method name and descriptor must be supplied together")
    if kind == "decompile" and method_name is not None:
        raise ValueError("Java decompilation previews the whole class")
    if not config.PROCYON.is_file():
        raise RuntimeError(f"Recaf/Procyon not found: {config.PROCYON}; set SZDEOB_PROCYON")
    java, javac = _tool("java"), _tool("javac")
    # shortcut: compile per preview; cache the helper if startup becomes a measured bottleneck.
    with TemporaryDirectory(prefix="sz-preview-") as temporary:
        directory = Path(temporary)
        _run([javac, "-encoding", "UTF-8", "-cp", str(config.PROCYON),
              "-d", str(directory), str(_HELPER)])
        if kind == "bytecode":
            target = directory / "input.class"
            target.write_bytes(data)
        else:
            target = directory / "input.jar"
            with ZipFile(target, "w") as archive:
                archive.writestr(name + ".class", data)
        command = [java, "-Xmx512m", "-Xss4m", "-Dfile.encoding=UTF-8", "-cp",
                   os.pathsep.join((str(directory), str(config.PROCYON))),
                   "szdeob.ClassPreview", kind, str(target), name]
        if method_name is not None:
            command += [method_name, descriptor]
        text = _run(command)
        if not text.strip():
            raise RuntimeError("Class preview produced no text")
    return dict(text=text, kind=kind, name=name, method=method_name,
                descriptor=descriptor, source=source)


def preview_class(runtime, class_name, kind, method_name=None, descriptor=None):
    """Restore one live class and render its bytecode or Java source."""
    return preview_bytes(dump_live_class(runtime, class_name), class_name, kind,
                         method_name, descriptor, source="live")
