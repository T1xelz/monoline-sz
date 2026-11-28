"""Build and run the Java side: narumi transformers, ASM/CAFED00D checks, javap."""
import hashlib
import os
import subprocess
import threading
from pathlib import Path

from . import config
from .errors import BuildError

_compile_lock = threading.Lock()
_NARUMI_MODULES = ("deobfuscator-impl", "deobfuscator-transformers", "deobfuscator-api")


def _tool(name):
    path = config.JDK / "bin" / (name + ".exe" if os.name == "nt" else name)
    if not path.is_file():
        raise BuildError(f"{path} not found; set SZDEOB_JDK to a JDK 17 home")
    return str(path)


def narumi_classpath():
    """Classpath of narumi's compiled modules and their Maven dependencies."""
    missing = [m for m in _NARUMI_MODULES if not (config.NARUMI / m / "target" / "classes").is_dir()]
    if missing:
        raise BuildError(f"narumi is not built ({', '.join(missing)}); see README: build narumi with Maven")
    cache = config.OUT / "java" / "classpath.txt"
    if not cache.is_file():
        mvn = config.MAVEN / "bin" / ("mvn.cmd" if os.name == "nt" else "mvn")
        cache.parent.mkdir(parents=True, exist_ok=True)
        env = dict(os.environ, JAVA_HOME=str(config.JDK))
        result = subprocess.run([str(mvn), "-q", "-o", "dependency:build-classpath",
                                 f"-Dmdep.outputFile={cache}"],
                                cwd=config.NARUMI / "deobfuscator-impl", env=env,
                                capture_output=True, text=True)
        if result.returncode or not cache.is_file():
            raise BuildError("could not resolve narumi's classpath with Maven:\n"
                             + (result.stdout + result.stderr)[-2000:])
    modules = [str(config.NARUMI / m / "target" / "classes") for m in _NARUMI_MODULES]
    return modules + [p for p in cache.read_text().strip().split(os.pathsep) if p]


def _sources():
    return sorted(config.JAVA_SOURCES.rglob("*.java"))


def sources_digest():
    digest = hashlib.sha256()
    for path in _sources():
        digest.update(path.relative_to(config.JAVA_SOURCES).as_posix().encode())
        digest.update(path.read_bytes())
    return digest.hexdigest()


def classpath():
    """Compile szdeob/java when its sources changed; return the run classpath."""
    with _compile_lock:
        return _classpath()


def _classpath():
    output = config.OUT / "java" / "classes"
    stamp = config.OUT / "java" / "sources.sha256"
    base = narumi_classpath()
    digest = sources_digest()
    if not stamp.is_file() or stamp.read_text() != digest:
        if output.exists():
            for path in sorted(output.rglob("*"), reverse=True):
                path.unlink() if path.is_file() else path.rmdir()
        output.mkdir(parents=True, exist_ok=True)
        result = subprocess.run([_tool("javac"), "-nowarn", "-encoding", "UTF-8", "-d", str(output),
                                 "-cp", os.pathsep.join(base), *map(str, _sources())],
                                capture_output=True, text=True)
        if result.returncode:
            raise BuildError("javac failed:\n" + result.stdout + result.stderr)
        stamp.write_text(digest)
    # Our classes come first so they win over copies compiled into narumi.
    return os.pathsep.join([str(output), *base])


def java(main, *args, log=None, memory="8g"):
    command = [_tool("java"), f"-Xmx{memory}", "-cp", classpath(), main, *map(str, args)]
    result = subprocess.run(command, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if log is not None:
        Path(log).parent.mkdir(parents=True, exist_ok=True)
        Path(log).write_text(result.stdout + result.stderr, encoding="utf-8")
    if result.returncode:
        raise BuildError(f"{main} failed (exit {result.returncode}); log: {log}\n" + result.stderr[-3000:])
    return result.stdout


def narumi(source, target, transformers, libraries=(), log=None, memory="8g"):
    args = ["--in", source, "--out", target, "--transformers", ",".join(transformers)]
    for library in libraries:
        args += ["--lib", library]
    java("szdeob.Run", *args, log=log, memory=memory)
    if not Path(target).is_file():
        raise BuildError(f"narumi wrote no output for {source}; log: {log}")


def fix(*jars):
    """szdeob.Fix on jars (in place): castore/sastore by array type and nop padding removed.

    Returns {jar path: {"stores": n, "nops": n}}.
    """
    counts = {str(path): {"stores": 0, "nops": 0} for path in jars}
    failed = []
    for line in java("szdeob.Fix", *jars).splitlines():
        parts = line.split("	")
        if parts[0] == "failed":
            failed.append(f"{parts[1]}!{parts[2]}")
            continue
        counts[parts[0]]["stores"] += int(parts[2])
        counts[parts[0]]["nops"] += int(parts[3])
    if failed:
        raise BuildError(f"could not rewrite {len(failed)} classes without nops, e.g. {failed[:5]}")
    return counts


def verify(jar, *classpath):
    """Load and verify every class of jar with HotSpot; {class name: None or (error, message)}."""
    result = {}
    for line in java("szdeob.Verify", jar, *classpath).splitlines():
        name, *rest = line.split("	")
        result[name] = None if rest == ["ok"] else tuple(rest)
    return result


def check(jar, analyze=True, getstatic=None):
    """Return {class name: (stage, detail) or None} from szdeob.Check.

    With `getstatic`, also return {class name: (constant-index reads, all reads)}.
    """
    args = [jar] + (["--analyze"] if analyze else []) + (["--getstatic", getstatic] if getstatic else [])
    verdict, counts = {}, {}
    for line in java("szdeob.Check", *args).splitlines():
        parts = line.split("\t")
        if parts[1] == "ok":
            verdict[parts[0]] = None
        elif parts[1] == "getstatic":
            counts[parts[0]] = (int(parts[2]), int(parts[3]))
        else:
            verdict[parts[0]] = (parts[1], parts[2] if len(parts) > 2 else "")
    return (verdict, counts) if getstatic else verdict


def javap(jar, names):
    """Run `javap -c -p` on every class inside one JVM; return {name: error text} for failures."""
    import tempfile
    with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False, encoding="utf-8") as listing:
        listing.write("\n".join(sorted(names)))
    try:
        output = java("szdeob.Javap", jar, listing.name, memory="4g")
    finally:
        os.unlink(listing.name)
    failures = {}
    for line in output.splitlines():
        name, _, error = line.partition("\t")
        failures[name] = error[:300]
    return failures


def procyon(jar, names):
    """Decompile `names` with Procyon; return {name: None or error}, or None without Procyon."""
    if not config.PROCYON.is_file():
        return None
    classes = config.OUT / "java" / "classes"
    classpath()  # compile when needed
    result = subprocess.run([_tool("java"), "-Xss4m", "-cp", os.pathsep.join([str(classes), str(config.PROCYON)]),
                             "szdeob.Procyon", str(jar), *names],
                            capture_output=True, text=True, encoding="utf-8", errors="replace")
    verdict = {}
    for line in result.stdout.splitlines():
        name, status, detail = line.split("	", 2)
        verdict[name] = None if status == "ok" else detail[:300]
    for name in names:
        verdict.setdefault(name, (result.stderr or "no output")[-300:])
    return verdict
