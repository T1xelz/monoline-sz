"""Deterministic jar reading and writing."""
import hashlib
import os
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

from . import config


def read(path):
    """Return {entry name: bytes} in archive order, skipping directory entries."""
    with ZipFile(path) as jar:
        return {info.filename: jar.read(info) for info in jar.infolist() if not info.is_dir()}


def classes(entries):
    return {name: data for name, data in entries.items() if is_class(name, data)}


def resources(entries):
    return {name: data for name, data in entries.items() if not is_class(name, data)}


def is_class(name, data):
    # Empty package-info.class records of the archive are resources, not classes.
    return name.endswith(".class") and data[:4] == b"\xca\xfe\xba\xbe"


def write(path, entries, compress=False):
    """Write entries sorted by name with fixed metadata, so equal input gives equal bytes.

    Intermediate stage jars are stored uncompressed (faster to write and read);
    pass compress=True for jars meant to be kept, such as out/final.jar.
    """
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    with ZipFile(temporary, "w") as jar:
        for name in sorted(entries):
            info = ZipInfo(name, date_time=config.ZIP_DATE)
            info.compress_type = ZIP_DEFLATED if compress else ZIP_STORED
            info.create_system = 0
            info.external_attr = 0
            jar.writestr(info, entries[name], compresslevel=6 if compress else None)
    os.replace(temporary, path)
    return path


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as source:
        for block in iter(lambda: source.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def class_name(entry):
    return entry[:-6]
