"""Compare the working decoder with a committed one on every plain archive record.

    python -m szdeob regress [--rev HEAD]

A class is "lost" when the old decoder restored it and the new one does not,
"changed" when both restore it with different bytes. For changed classes both
versions go through ASM's BasicVerifier, which shows which one is consistent.
Writes out/reports/regress.json.
"""
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
from collections import Counter
from multiprocessing import Pool
from pathlib import Path
from zipfile import ZipFile

from . import config, jar, java_tools
from .stages.s01_restore import is_record

_worker = {}


def _load_module(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _init(tables_json, old_path):
    from .decoder import restore_class as new
    from .tables import JvmTables
    tables = JvmTables.from_json(tables_json)
    _worker.update(tables=tables, decoder=tables.decoder(), archive=ZipFile(config.ARCHIVE),
                   new=new, old=_load_module(old_path, "szdeob.decoder._regression_previous"))


def _both(entry):
    tables, decoder = _worker["tables"], _worker["decoder"]
    try:
        record = decoder.read_record(_worker["archive"], entry)
    except ValueError:
        return entry, None, None
    out = []
    for module in (_worker["old"], _worker["new"]):
        try:
            out.append(module.restore_class(record, decoder._stream_table, entry, decoder.entry_name,
                                            tables.substitutions, tables.hierarchy))
        except ValueError:
            out.append(None)
    return entry, *out


def main(rev="HEAD"):
    from .tables import load
    tables = load()
    source = subprocess.run(["git", "show", f"{rev}:./szdeob/decoder/restore_class.py"], cwd=config.ROOT,
                            capture_output=True, check=True).stdout
    with tempfile.TemporaryDirectory() as temporary:
        old_path = Path(temporary) / "old_restore_class.py"
        old_path.write_bytes(source)
        with ZipFile(config.ARCHIVE) as archive:
            records = sorted(n for n in archive.namelist() if is_record(n))
        with Pool(os.cpu_count(), _init, (tables.to_json(), str(old_path))) as workers:
            results = workers.map(_both, records, chunksize=200)

        counts = Counter()
        changed, lost = {}, []
        for entry, old, new in results:
            if old and new:
                if old[1] == new[1]:
                    counts["same"] += 1
                else:
                    counts["changed"] += 1
                    changed[old[0]] = (old[1], new[1])
            elif old:
                counts["lost"] += 1
                lost.append(old[0])
            elif new:
                counts["new_only"] += 1
            else:
                counts["neither"] += 1

        verdicts = {}
        if changed:
            for label, index in (("old", 0), ("new", 1)):
                path = Path(temporary) / f"{label}.jar"
                jar.write(path, {name + ".class": pair[index] for name, pair in changed.items()})
                verdicts[label] = java_tools.check(path)
        consistency = Counter(
            (("old_ok" if verdicts["old"][n] is None else "old_bad") + "/" +
             ("new_ok" if verdicts["new"][n] is None else "new_bad")) for n in changed) if changed else {}
    report = dict(rev=rev, counts=dict(counts), lost=lost,
                  changed_basic_verifier=dict(consistency),
                  changed=sorted(changed)[:500])
    path = config.OUT / "reports" / "regress.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in report.items() if k != "changed"}, indent=1))
    print(path)
    return report


if __name__ == "__main__":
    main(*sys.argv[1:])
