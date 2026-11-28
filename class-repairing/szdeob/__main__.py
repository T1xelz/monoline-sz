"""python -m szdeob build | encode | stages | tables [--snapshot] | regress"""
import argparse
import sys

from . import config, pipeline
from .errors import BuildError


def _below_normal_priority():
    """Run the build and every child (Python workers, JVMs) below normal priority."""
    if sys.platform == "win32" and config.PRIORITY != "normal":
        import ctypes
        kernel32 = ctypes.windll.kernel32
        kernel32.SetPriorityClass(ctypes.c_void_p(kernel32.GetCurrentProcess()), 0x4000)


def main(argv=None):
    cli = argparse.ArgumentParser(prog="python -m szdeob", description=__doc__)
    commands = cli.add_subparsers(dest="command", required=True)

    encode = commands.add_parser("encode", help="encode a .class, JAR or class directory as an E629 archive")
    encode.add_argument("source", help="ordinary .class, JAR with resources, or compiled class directory")
    encode.add_argument("--out", required=True, help="output .jar (replaced only after record verification)")

    build = commands.add_parser("build", help="run the stages (skips those whose input and code are unchanged)")
    build.add_argument("--from", dest="start", help="first stage to run (forced); name or number")
    build.add_argument("--to", dest="stop", help="last stage to run; name or number")
    build.add_argument("--out", default=None, help=f"output directory (default {config.OUT})")
    build.add_argument("--force", action="store_true", help="rerun every selected stage")
    build.add_argument("--clean", action="store_true", help="delete earlier outputs first (keeps out/cache)")
    build.add_argument("--no-cache", action="store_true",
                       help="do not use or update the per-class caches in out/cache (checks, narumi)")

    commands.add_parser("stages", help="list the stages")

    tables = commands.add_parser("tables", help="show or re-snapshot data/jvm_tables.json")
    tables.add_argument("--snapshot", action="store_true", help="read the tables from the running game")

    regress = commands.add_parser("regress", help="compare the decoder with the committed one (git HEAD)")
    regress.add_argument("--rev", default="HEAD")

    args = cli.parse_args(argv)
    try:
        if args.command == "encode":
            from .pack import encode_archive
            from .tables import TablesError, load
            try:
                classes = encode_archive(args.source, args.out, load())
            except (OSError, ValueError, TablesError) as error:
                raise BuildError(str(error)) from error
            print(f"wrote {len(classes)} encrypted records to {args.out}")
            for item in classes:
                print(f"{item['name']} -> {item['entry']}")
        elif args.command == "build":
            _below_normal_priority()
            if args.no_cache:
                config.CLASS_CACHE = False
            pipeline.build(args.out, args.start, args.stop, args.force, args.clean)
        elif args.command == "stages":
            for index, module in enumerate(pipeline.stage_modules(), 1):
                print(f"{index:02d}  {module.NAME:<10} {module.TITLE}")
        elif args.command == "tables":
            from . import tables as jvm_tables
            if args.snapshot:
                from .runtime.process import Process
                with Process(config.PROCESS) as process:
                    saved, restored, attempted = jvm_tables.snapshot(process)
                print(f"saved tables for jvm.dll {saved.jvm_sha256}; {restored}/{attempted} sample records decode")
            else:
                loaded = jvm_tables.load()
                print(f"{config.TABLES}: jvm.dll {loaded.jvm_sha256}, {len(loaded.substitutions)} parser tables")
        elif args.command == "regress":
            from .regress import main as regress_main
            regress_main(args.rev)
    except BuildError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
