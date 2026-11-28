"""Snapshot of the jvm.dll tables the archive decoder needs.

The class archive is decrypted and parsed with tables that live in the game's
jvm.dll: the record cipher (salt, AES-like key schedule, custom S-box, GF
tables, stream table) and the byte substitutions of the custom class parser.
They are read once from the running game, checked, and saved to
data/jvm_tables.json under the SHA-256 of jvm.dll. Every later build reads the
file and needs no running game.

Re-snapshot after a game update (the game must be running):

    python -m szdeob tables --snapshot

A protected jvm.dll rebuild also changes the decoder's own constants in
szdeob/decoder/restore_class.py, so a new hash is refused until both are updated.
"""
import hashlib
import json
from pathlib import Path

from . import config

FORMAT = 1
_CIPHER_FIELDS = ("salt", "key", "round_constants", "substitution", "inverse_substitution",
                  "field_logarithms", "field_exponents", "stream_table")


class TablesError(RuntimeError):
    pass


class JvmTables:
    """Decoder tables of one jvm.dll build."""

    def __init__(self, jvm_sha256, cipher, substitutions, hierarchy):
        self.jvm_sha256 = jvm_sha256
        self.cipher = cipher                  # name -> bytes
        self.substitutions = substitutions    # (tag, variant) -> (offset, width, table)
        self.hierarchy = hierarchy            # 256-byte table of the class header
        _check(self)

    def decoder(self):
        from .decoder.class_archive import ClassArchiveDecoder
        return ClassArchiveDecoder.from_tables(self.cipher)

    def to_json(self):
        return dict(
            format=FORMAT,
            jvm_sha256=self.jvm_sha256,
            cipher={name: self.cipher[name].hex() for name in _CIPHER_FIELDS},
            substitutions={f"{tag:02x}{variant:02x}": dict(offset=offset, width=width, table=table.hex())
                           for (tag, variant), (offset, width, table) in sorted(self.substitutions.items())},
            hierarchy=self.hierarchy.hex(),
        )

    @classmethod
    def from_json(cls, data):
        if data.get("format") != FORMAT:
            raise TablesError(f"unsupported jvm_tables format {data.get('format')!r}")
        cipher = {name: bytes.fromhex(data["cipher"][name]) for name in _CIPHER_FIELDS}
        substitutions = {(int(key[:2], 16), int(key[2:], 16)):
                         (value["offset"], value["width"], bytes.fromhex(value["table"]))
                         for key, value in data["substitutions"].items()}
        return cls(data["jvm_sha256"], cipher, substitutions, bytes.fromhex(data["hierarchy"]))

    def digest(self):
        """Hash of the table contents, used for stage cache keys."""
        return hashlib.sha256(json.dumps(self.to_json(), sort_keys=True).encode()).hexdigest()


def _is_permutation(table):
    return len(table) == 256 and sorted(table) == list(range(256))


def _check(tables):
    cipher = tables.cipher
    lengths = dict(salt=16, key=16, round_constants=11, stream_table=16)
    for name in _CIPHER_FIELDS:
        if len(cipher[name]) != lengths.get(name, 256):
            raise TablesError(f"cipher table {name} has length {len(cipher[name])}")
    if not _is_permutation(cipher["substitution"]):
        raise TablesError("cipher substitution is not a permutation")
    for key, (_, _, table) in tables.substitutions.items():
        if not _is_permutation(table):
            raise TablesError(f"parser substitution {key[0]:02x}/{key[1]:02x} is not a permutation")
    if not _is_permutation(tables.hierarchy):
        raise TablesError("class header substitution is not a permutation")
    tables.decoder()  # validates the cipher tables against each other


def jvm_sha256(path=None):
    path = Path(path or config.JVM_DLL)
    if not path.is_file():
        raise TablesError(f"jvm.dll not found at {path}; set SZDEOB_JVM")
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load(path=None, jvm_sha=None):
    """Return the saved tables for the installed jvm.dll."""
    path = Path(path or config.TABLES)
    if not path.is_file():
        raise TablesError(f"{path} is missing; run `python -m szdeob tables --snapshot` with the game running")
    saved = json.loads(path.read_text(encoding="utf-8"))
    sha = jvm_sha or jvm_sha256()
    if sha not in saved:
        raise TablesError(f"{path} has no tables for jvm.dll {sha}; the game was updated. "
                          "Re-snapshot with the game running and update szdeob/decoder/restore_class.py.")
    return JvmTables.from_json(saved[sha])


def snapshot(process, archive_path=None, path=None):
    """Read the tables from the running game, verify them on the archive and save them."""
    from zipfile import ZipFile

    from .decoder.class_archive import read_archive_cipher
    from .decoder.restore_class import read_archive_tables

    jvm = process.module("jvm")
    if jvm is None:
        raise TablesError("jvm.dll is not loaded in the target process")
    sha = jvm_sha256(Path(process.module("jvm").path))
    if sha != config.SUPPORTED_JVM_SHA256:
        raise TablesError(f"jvm.dll {sha} is not the build the decoder constants were made for "
                          f"({config.SUPPORTED_JVM_SHA256})")
    substitutions, hierarchy = read_archive_tables(process, jvm.base)
    tables = JvmTables(sha, read_archive_cipher(process, jvm.base), substitutions, hierarchy)

    # The tables must decrypt and parse real records of this archive.
    from .decoder.restore_class import UnsupportedClass, restore_class
    decoder = tables.decoder()
    restored = attempted = 0
    with ZipFile(archive_path or config.ARCHIVE) as archive:
        for name in sorted(archive.namelist()):
            if len(name) != 32 or attempted >= 200:
                continue
            attempted += 1
            try:
                record = decoder.read_record(archive, name)
                restore_class(record, decoder._stream_table, name, decoder.entry_name,
                              tables.substitutions, tables.hierarchy)
                restored += 1
            except (UnsupportedClass, ValueError):
                pass
    if restored * 10 < attempted * 9:
        raise TablesError(f"only {restored}/{attempted} sample records decode with these tables")

    path = Path(path or config.TABLES)
    saved = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    saved[sha] = tables.to_json()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(saved, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    return tables, restored, attempted
