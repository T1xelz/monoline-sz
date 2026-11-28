"""Paths, tool locations and build choices. Environment variables override paths."""
import os
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def _path(variable, default):
    # Absolute, because some tools (Maven) run in another working directory.
    return Path(os.environ.get(variable, default)).absolute()


GAME = _path("SZDEOB_GAME", r"C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_global")
ARCHIVE = _path("SZDEOB_ARCHIVE", GAME / "classes.jar")
GAME_LIBS = _path("SZDEOB_LIBS", GAME / "libs.jar")
# The game's JDK classes: protected records in the jimage, like classes.jar.
GAME_JDK = _path("SZDEOB_GAME_JDK", GAME / "win64" / "java" / "lib" / "modules")
JVM_DLL = _path("SZDEOB_JVM", GAME / "win64" / "java" / "bin" / "server" / "jvm.dll")
PROCESS = os.environ.get("SZDEOB_PROCESS", "stalzonew.exe")

DATA = ROOT / "data"
TABLES = DATA / "jvm_tables.json"

OUT = _path("SZDEOB_OUT", ROOT / "out")

def _default_jdk17():
    # The newest Eclipse Adoptium JDK 17: its folder name changes with every update.
    found = Path(r"C:\Program Files\Eclipse Adoptium").glob("jdk-17*")
    newest = max(found, key=lambda p: [int(n) for n in re.findall(r"\d+", p.name)], default=None)
    return newest or r"C:\Program Files\Eclipse Adoptium\jdk-17"


JDK = _path("SZDEOB_JDK", _default_jdk17())
MAVEN = _path("SZDEOB_MAVEN", ROOT / "third_party" / "apache-maven-3.9.9")
NARUMI = _path("SZDEOB_NARUMI", ROOT / "third_party" / "Deobfuscator")
JAVA_SOURCES = ROOT / "szdeob" / "java"

# Build of jvm.dll whose decoder constants are in szdeob/decoder/restore_class.py.
SUPPORTED_JVM_SHA256 = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb"

# Families of class variants: the loader picks one of `<name>_$$ext$0..9` per launch.
# The base jar gets exactly this variant of every family; all of them go to out/variants/<n>/.
DEFAULT_VARIANT = int(os.environ.get("SZDEOB_VARIANT", "0"))
# Runtime mode: classes come from a jar dumped from the running game
# (`sz class-dump --all`), which already holds the variant the game loaded.
RUNTIME_JAR = _path("SZDEOB_RUNTIME_JAR", "") if os.environ.get("SZDEOB_RUNTIME_JAR") else None
VARIANT_COUNT = 0 if RUNTIME_JAR else 10

# Optional cleanup transformers (s07). UniversalFlow is always applied in s06.
CLEANUP = os.environ.get("SZDEOB_CLEANUP", "0") == "1"

# Procyon (bundled in Recaf) for the s06 decompiler smoke test; skipped when absent.
PROCYON = _path("SZDEOB_PROCYON", Path(os.environ.get("APPDATA", "")) / "Recaf" / "recaf.jar")
# How many of the largest final classes it decompiles (names change with every client build).
PROCYON_SAMPLE = 3

# Previous build used by s08 for the comparison report.
PREVIOUS_FINAL = _path("SZDEOB_PREVIOUS", ROOT / "local" / "previous-final.jar")
# A runtime dump holds only the loaded classes, so a static build is no baseline for it.
COMPARE_PREVIOUS = PREVIOUS_FINAL.is_file() and RUNTIME_JAR is None

# Per-class caches (check results, narumi output) under out/cache/; `--no-cache` turns them off.
CLASS_CACHE = os.environ.get("SZDEOB_NO_CACHE", "0") != "1"
# One narumi JVM for the base jar (it uses every core itself; splitting the jar
# over several JVMs measured slower), then this many variant JVMs at a time.
NARUMI_JOBS = int(os.environ.get("SZDEOB_NARUMI_JOBS", "3"))
NARUMI_HEAP = os.environ.get("SZDEOB_NARUMI_HEAP", "6g")
VARIANT_HEAP = os.environ.get("SZDEOB_VARIANT_HEAP", "1g")
# "below" keeps the machine responsive (every child inherits it) but waits behind
# busy programs; "normal" builds at full speed.
PRIORITY = os.environ.get("SZDEOB_PRIORITY", "below")
# Incremental narumi: rerun only changed classes unless more than this share changed.
INCREMENTAL_LIMIT = float(os.environ.get("SZDEOB_INCREMENTAL_LIMIT", "0.2"))

# Fixed ZIP timestamp so equal input gives byte-identical jars.
ZIP_DATE = (2020, 1, 1, 0, 0, 0)
