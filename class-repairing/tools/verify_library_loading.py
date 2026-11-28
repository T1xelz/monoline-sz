"""Check lazy E629 library loading, resources, services and loader isolation.

python -m tools.verify_library_loading [--target-pid PID] [--out out/library-loading]
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import uuid

from szdeob import config, jar
from szdeob.encoder import encode_class_records
from szdeob.java_tools import _tool
from szdeob.pack import encode_archive
from szdeob.tables import load
from tools.verify_encoding import checked_output, command, run_target, save_report, target_identity


LOADER = config.ROOT / "runtime/java/szdeob/runtime/E629ArchiveLoader.java"


def library_sources(package):
    marker = package + ".initialized"
    return {
        "Operation": """public interface Operation {
    int apply(int first, int second);
}""",
        "BaseOperation": """public abstract class BaseOperation implements Operation {
}""",
        "AddOperation": """public final class AddOperation extends BaseOperation {
    public int apply(int first, int second) {
        return first + second;
    }
}""",
        "Lazy": """public final class Lazy {
    static {
        System.setProperty(MARKER, "yes");
    }

    public static int answer() {
        return 42;
    }
}""".replace("MARKER", json.dumps(marker)),
        "LibraryCheck": """import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.Iterator;
import java.util.ServiceLoader;

public final class LibraryCheck {
    public static int check() throws Exception {
        ClassLoader loader = LibraryCheck.class.getClassLoader();
        if (Operation.class.getClassLoader() != loader || BaseOperation.class.getClassLoader() != loader) {
            throw new AssertionError("dependency escaped library loader");
        }
        if (System.getProperty(MARKER) != null) {
            throw new AssertionError("class initialized before first use");
        }
        Class<?> lazy = Class.forName(LAZY, false, loader);
        if (lazy.getClassLoader() != loader || System.getProperty(MARKER) != null) {
            throw new AssertionError("loading initialized the class");
        }
        if (((Integer) lazy.getMethod("answer").invoke(null)).intValue() != 42
                || !"yes".equals(System.getProperty(MARKER))) {
            throw new AssertionError("lazy initialization failed");
        }
        System.clearProperty(MARKER);
        try (InputStream input = LibraryCheck.class.getResourceAsStream("payload.txt")) {
            if (input == null || !"resource-42".equals(new String(input.readAllBytes(), StandardCharsets.UTF_8))) {
                throw new AssertionError("library resource missing");
            }
        }
        if (!LibraryCheck.class.getPackage().isSealed()
                || LibraryCheck.class.getProtectionDomain().getCodeSource() == null) {
            throw new AssertionError("manifest sealing or code source missing");
        }
        Iterator<Operation> providers = ServiceLoader.load(Operation.class, loader).iterator();
        if (!providers.hasNext()) {
            throw new AssertionError("service provider missing");
        }
        Operation operation = providers.next();
        if (operation.getClass().getClassLoader() != loader || providers.hasNext()) {
            throw new AssertionError("incorrect service provider loader or count");
        }
        return operation.apply(19, 23);
    }

    public static void main(String[] args) throws Exception {
        System.out.println(check());
    }
}""".replace("MARKER", json.dumps(marker)).replace("LAZY", json.dumps(package + ".Lazy")),
    }


def loader_source(package, library_package, archive, salt):
    source = LOADER.read_text(encoding="utf-8").replace("package szdeob.runtime;", f"package {package};")
    bootstrap = """
    public static int value() throws Exception {
        File archive = new File(ARCHIVE);
        E629ArchiveLoader first = new E629ArchiveLoader(archive, SALT, E629ArchiveLoader.class.getClassLoader());
        Class<?> retained;
        try (E629ArchiveLoader ownedFirst = first;
             E629ArchiveLoader second = new E629ArchiveLoader(archive, SALT, E629ArchiveLoader.class.getClassLoader())) {
            Class<?> one = Class.forName(CHECK, false, first);
            Class<?> two = Class.forName(CHECK, false, second);
            if (one == two || one.getClassLoader() != first || two.getClassLoader() != second) {
                throw new AssertionError("class loader identity was not preserved");
            }
            int firstValue = ((Integer) one.getMethod("check").invoke(null)).intValue();
            int secondValue = ((Integer) two.getMethod("check").invoke(null)).intValue();
            if (firstValue != 42 || secondValue != 42) {
                throw new AssertionError("library returned an unexpected result");
            }
            retained = one;
        }
        if (Class.forName(CHECK, false, first) != retained) {
            throw new AssertionError("closing invalidated an already loaded class");
        }
        try {
            first.loadClass(MISSING);
            throw new AssertionError("closed loader defined another class");
        } catch (ClassNotFoundException expected) {
        }
        return 42;
    }

    public static void main(String[] args) throws Exception {
        System.out.println(value());
    }
"""
    bootstrap = bootstrap.replace("ARCHIVE", json.dumps(str(archive.resolve())))
    bootstrap = bootstrap.replace("SALT", json.dumps(salt))
    bootstrap = bootstrap.replace("CHECK", json.dumps(library_package + ".LibraryCheck"))
    bootstrap = bootstrap.replace("MISSING", json.dumps(library_package + ".NeverLoaded"))
    # shortcut: declaration order avoids the encoder's ldc-remap limit; remove after ldc widening.
    constructor = "    public E629ArchiveLoader("
    return source.replace(constructor, bootstrap + "\n" + constructor, 1)


def compile_sources(sources, directory, *, debug=True):
    directory.mkdir(parents=True, exist_ok=True)
    files = []
    for name, source in sources.items():
        path = directory / (name + ".java")
        path.write_text(source, encoding="utf-8")
        files.append(path)
    output = directory / "classes"
    output.mkdir()
    command([_tool("javac"), "--release", "9", "-g" if debug else "-g:none",
             "-encoding", "UTF-8", "-d", output, *files])
    return output


def run(out, pid=None):
    run_id = uuid.uuid4().hex[:12]
    work = out / run_id
    work.mkdir(parents=True)
    report = dict(format=1, run_id=run_id, status="running", original="not_run",
                  loader_lookup="not_run", target=dict(status="not_run"))
    save_report(out / "report.json", report)
    stage = "setup"
    try:
        tables = load()
        salt = tables.decoder()._salt.hex()
        report["jvm_sha256"] = tables.jvm_sha256
        report["loader_source_sha256"] = hashlib.sha256(LOADER.read_bytes()).hexdigest()
        if pid is not None:
            report["target_identity"] = target_identity(pid, tables)
        package = f"szdeob.library.r{run_id}"
        sources = {name: f"package {package};\n\n{source}" for name, source in library_sources(package).items()}
        classes = compile_sources(sources, work / "library")
        entries = {path.relative_to(classes).as_posix(): path.read_bytes() for path in classes.rglob("*.class")}
        entries["META-INF/MANIFEST.MF"] = b"Manifest-Version: 1.0\r\nSealed: true\r\n\r\n"
        entries[f"META-INF/services/{package}.Operation"] = (package + ".AddOperation\n").encode()
        entries[package.replace(".", "/") + "/payload.txt"] = b"resource-42"
        original = jar.write(work / "library.jar", entries)
        stage = "original"
        checked_output(command([_tool("java"), "-Xverify:all", "-cp", original, package + ".LibraryCheck"]))
        report["original"] = "pass"
        encoded = work / "library-e629.jar"
        stage = "encoding"
        report["records"] = encode_archive(original, encoded, tables)
        report["input_sha256"] = jar.sha256(original)
        report["encrypted_sha256"] = jar.sha256(encoded)
        lookup = {tables.decoder().entry_name(name[:-6]): data for name, data in entries.items()
                  if name.endswith(".class")}
        lookup.update({name: data for name, data in entries.items() if not name.endswith(".class")})
        lookup_path = jar.write(work / "library-lookup.jar", lookup)
        loader_package = f"szdeob.runtime.r{run_id}"
        loader_name = loader_package + ".E629ArchiveLoader"
        local_loader = compile_sources({"E629ArchiveLoader": loader_source(loader_package, package, lookup_path, salt)},
                                       work / "local-loader", debug=False)
        stage = "loader_lookup"
        checked_output(command([_tool("java"), "-Xverify:all", "-cp", local_loader, loader_name]))
        report["loader_lookup"] = "pass"
        target_loader = compile_sources({"E629ArchiveLoader": loader_source(loader_package, package, encoded, salt)},
                                        work / "target-loader", debug=False)
        source = target_loader / (loader_name.replace(".", "/") + ".class")
        stage = "loader_encoding"
        report["loader_records"] = [
            dict(name=name, entry=entry, encrypted_sha256=hashlib.sha256(data).hexdigest())
            for name, entry, data in encode_class_records(source.read_bytes(), tables)
        ]
        if pid is not None:
            stage = "target"
            report["target"] = run_target(source, loader_name.replace(".", "/"), run_id, 0, pid, work)
        report["status"] = "pass"
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        report.update(status="fail", failed_stage=stage, error=str(error))
        if stage == "target":
            report["target"] = dict(status="fail", error=str(error))
    save_report(work / "report.json", report)
    save_report(out / "report.json", report)
    print(json.dumps(report, indent=2), flush=True)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-pid", type=int)
    parser.add_argument("--out", type=Path, default=config.OUT / "library-loading")
    args = parser.parse_args()
    report = run(args.out.resolve(), args.target_pid)
    raise SystemExit(0 if report["status"] == "pass" else 1)


if __name__ == "__main__":
    main()
