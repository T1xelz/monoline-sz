"""sza: read-only analysis of the running STALZONE process and its JVM."""
import sys
from pathlib import Path

# Process access (szdeob.runtime) and the class decoder (szdeob.decoder) live in
# class-repairing; one copy for both projects.
_REPAIRING = Path(__file__).resolve().parents[2] / "class-repairing"
if str(_REPAIRING) not in sys.path:
    sys.path.insert(0, str(_REPAIRING))

from szdeob.decoder.class_archive import (ClassArchiveDecoder, ClassRecord,  # noqa: E402
                                          simple_constant_pool_utf8)
from szdeob.runtime.process import (MemError, Module, Process, Region,  # noqa: E402
                                    compile_pattern, find_pid, list_processes)

from .class_skeleton import (write_browseable_class_jar,  # noqa: E402
                             write_loaded_class_skeletons,
                             write_simple_constructor_preview,
                             write_simple_interface_preview,
                             write_simple_interface_previews)
from .disasm import Insn, disasm  # noqa: E402
from .hotspot import LoadedClass, system_loader_classes  # noqa: E402
from .java_runtime import JavaField, JavaMethod, JavaObject, JavaRuntime  # noqa: E402
from .live_classfile import dump_live_class  # noqa: E402


def hexdump(data, base=0, width=16, mask=None):
    """mask: optional bytes from Process.read_masked; 0 bytes print as ??."""
    lines = []
    for i in range(0, len(data), width):
        c = data[i:i + width]
        ok = mask[i:i + width] if mask else b"\1" * len(c)
        hx = " ".join(f"{b:02x}" if k else "??" for b, k in zip(c, ok))
        asc = "".join((chr(b) if 32 <= b < 127 else ".") if k else "?"
                      for b, k in zip(c, ok))
        lines.append(f"{base + i:016x}  {hx:<{width * 3}} {asc}")
    return "\n".join(lines)


__all__ = ["Process", "Module", "Region", "MemError", "Insn", "disasm",
           "hexdump", "compile_pattern", "find_pid", "list_processes",
           "LoadedClass", "system_loader_classes", "ClassArchiveDecoder",
           "ClassRecord", "simple_constant_pool_utf8",
           "JavaRuntime", "JavaField", "JavaMethod", "JavaObject", "dump_live_class",
           "write_loaded_class_skeletons", "write_simple_interface_preview",
           "write_simple_constructor_preview", "write_simple_interface_previews",
           "write_browseable_class_jar"]
