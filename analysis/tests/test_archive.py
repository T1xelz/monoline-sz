"""The Python module sz.archive works like the Rust library under it.

The client test runs only when SZ_GAME points at the client's bin_global folder.
"""
import os
from pathlib import Path

import pytest

from sz import archive

DATA = Path(__file__).resolve().parents[2] / "data"
JVM_SHA256 = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb"
GAME = os.environ.get("SZ_GAME")


@pytest.fixture(scope="module")
def build():
    return archive.Build.load(DATA, JVM_SHA256)


def test_entry_names_match_the_rust_tests(build):
    assert build.jvm_sha256 == JVM_SHA256
    assert build.entry_name("java/lang/Object") == "c14f5b29590d12e945cb0f3a42112a91"
    assert build.entry_name("java.lang.Object") == "c14f5b29590d12e945cb0f3a42112a91"


def test_encode_encrypt_decrypt_round_trip(build):
    scalars = bytes([0xE6, 0x29]) + bytes(range(2, 40))
    iv = archive.Build.iv(build.entry_name("java/lang/Object"))

    stream = build.encode_scalars(scalars)
    record = build.decrypt(build.encrypt(stream, iv), iv)

    assert record.stream == stream
    assert record.scalars[: len(scalars)] == scalars


def test_errors_are_archive_errors(build):
    with pytest.raises(archive.ArchiveError, match="16 bytes"):
        build.decrypt(bytes(16), b"short")

    with pytest.raises(archive.ArchiveError, match="no tables"):
        archive.Build.load(DATA, "0000")


@pytest.mark.skipif(not GAME, reason="needs the game client: set SZ_GAME")
def test_client_classes_restore(build):
    jdk = archive.Archive(Path(GAME) / "win64" / "java" / "lib" / "modules")
    record = build.record(jdk, "java/lang/Object")

    assert record.scalars[:2] == bytes([0xE6, 0x29])

    restored = build.restore(record)
    assert restored.name == "java/lang/Object"
    assert restored.data[:4] == bytes.fromhex("cafebabe")
