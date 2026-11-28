import importlib.util
import json
import tempfile
import unittest
import warnings
from pathlib import Path
from unittest.mock import patch
from zipfile import ZipFile

from szdeob import config
from szdeob.pack import encode_archive
from szdeob.tables import TablesError, load


def fixture(name):
    generator = Path(__file__).resolve().parents[2] / "jvm-native" / "tools" / "gen_e629_probe.py"
    spec = importlib.util.spec_from_file_location("e629_fixture", generator)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.class_file(name)


class EncodeArchiveTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.output = self.root / "encoded.jar"

    def tables(self):
        try:
            # The decoder constants target this build; the client need not be installed.
            return load(jvm_sha=config.SUPPORTED_JVM_SHA256)
        except (TablesError, FileNotFoundError) as error:
            self.skipTest(f"local game tables unavailable: {error}")

    def assert_archive(self, tables, records, names):
        from szdeob.decoder.restore_class import restore_class
        from szdeob.encoder import _parse_class

        self.assertEqual({record["name"] for record in records}, set(names))
        decoder = tables.decoder()
        with ZipFile(self.output) as archive:
            manifest = json.loads(archive.read("META-INF/szdeob-records.json"))
            self.assertEqual(manifest, {
                "format": 1,
                "jvm_sha256": tables.jvm_sha256,
                "classes": records,
            })
            self.assertEqual(set(archive.namelist()), {
                "META-INF/szdeob-records.json", *(record["entry"] for record in records),
            })
            for record in records:
                encrypted = archive.read(record["entry"])
                self.assertFalse(encrypted.startswith(b"\xca\xfe\xba\xbe"))
                decoded = decoder.read_record(archive, record["entry"])
                restored_name, restored = restore_class(
                    decoded, decoder._stream_table, record["entry"], decoder.entry_name,
                    tables.substitutions, tables.hierarchy,
                )
                self.assertEqual(restored_name, record["name"])
                self.assertEqual(_parse_class(restored)[0], record["name"])

    def test_single_class_round_trip_and_manifest(self):
        tables = self.tables()
        source = self.root / "Input.class"
        source.write_bytes(fixture("own/Single"))
        records = encode_archive(source, self.output, tables)
        self.assert_archive(tables, records, {"own/Single"})

    def test_directory_recurses_and_ignores_other_files(self):
        tables = self.tables()
        source = self.root / "classes"
        nested = source / "nested"
        nested.mkdir(parents=True)
        (source / "First.class").write_bytes(fixture("own/First"))
        (nested / "Second.class").write_bytes(fixture("own/Second"))
        (nested / "README.txt").write_text("not a class", encoding="utf-8")
        records = encode_archive(source, self.output, tables)
        self.assert_archive(tables, records, {"own/First", "own/Second"})

    def test_empty_directory_rejected(self):
        source = self.root / "classes"
        source.mkdir()
        with self.assertRaises(ValueError):
            encode_archive(source, self.output, None)
        self.assertFalse(self.output.exists())

    def test_jar_preserves_resources_and_converts_all_classes(self):
        tables = self.tables()
        source = self.root / "library.jar"
        resources = {
            "META-INF/MANIFEST.MF": b"Manifest-Version: 1.0\r\nMain-Class: own.First\r\n\r\n",
            "META-INF/services/own.Service": b"own.Second\n",
            "own/data.bin": bytes(range(256)),
        }
        with ZipFile(source, "w") as archive:
            archive.writestr("own/First.class", fixture("own/First"))
            archive.writestr("own/Second.class", fixture("own/Second"))
            archive.writestr("own/", b"")
            for name, data in resources.items():
                archive.writestr(name, data)
        records = encode_archive(source, self.output, tables)
        self.assertEqual({item["name"] for item in records}, {"own/First", "own/Second"})
        with ZipFile(self.output) as archive:
            self.assertEqual(set(archive.namelist()), {
                *resources, "META-INF/szdeob-records.json", *(item["entry"] for item in records),
            })
            for name, data in resources.items():
                self.assertEqual(archive.read(name), data)
        # The same input produces the same archive, including resource metadata.
        previous = self.output.read_bytes()
        encode_archive(source, self.output, tables)
        self.assertEqual(self.output.read_bytes(), previous)

    def test_unsupported_jar_metadata_preserves_existing_archive(self):
        for name in ("META-INF/TEST.SF", "META-INF/TEST.RSA", "META-INF/TEST.DSA",
                     "META-INF/TEST.EC", "META-INF/SIG-CUSTOM", "META-INF/INDEX.LIST",
                     "META-INF/versions/9/own/Single.class", "META-INF/szdeob-records.json"):
            with self.subTest(name=name):
                source = self.root / "library.jar"
                with ZipFile(source, "w") as archive:
                    archive.writestr("own/Single.class", fixture("own/Single"))
                    archive.writestr(name, b"unsupported metadata")
                self.output.write_bytes(b"previous archive")
                with self.assertRaises(ValueError):
                    encode_archive(source, self.output, None)
                self.assertEqual(self.output.read_bytes(), b"previous archive")

    def test_duplicate_jar_entries_rejected(self):
        source = self.root / "library.jar"
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", UserWarning)
            with ZipFile(source, "w") as archive:
                archive.writestr("own/Single.class", fixture("own/Single"))
                archive.writestr("own/Single.class", fixture("own/Other"))
        with self.assertRaisesRegex(ValueError, "duplicate archive entry"):
            encode_archive(source, self.output, None)
        self.assertFalse(self.output.exists())

    def test_resource_cannot_overwrite_encrypted_record(self):
        tables = self.tables()
        source = self.root / "library.jar"
        entry = tables.decoder().entry_name("own/Single")
        with ZipFile(source, "w") as archive:
            archive.writestr("own/Single.class", fixture("own/Single"))
            archive.writestr(entry, b"resource collision")
        with self.assertRaisesRegex(ValueError, "duplicate class or archive entry"):
            encode_archive(source, self.output, tables)
        self.assertFalse(self.output.exists())

    def test_invalid_jar_class_reports_entry_and_preserves_output(self):
        source = self.root / "library.jar"
        with ZipFile(source, "w") as archive:
            archive.writestr("own/Broken.class", b"not a class")
        self.output.write_bytes(b"previous archive")
        with self.assertRaisesRegex(ValueError, "library.jar!/own/Broken.class"):
            encode_archive(source, self.output, self.tables())
        self.assertEqual(self.output.read_bytes(), b"previous archive")

    def test_invalid_zip_reports_value_error(self):
        source = self.root / "broken.jar"
        source.write_bytes(b"not a ZIP")
        with self.assertRaisesRegex(ValueError, "invalid JAR"):
            encode_archive(source, self.output, None)

    def test_invalid_output_suffix_rejected(self):
        source = self.root / "Input.class"
        source.write_bytes(fixture("own/Single"))
        output = self.root / "encoded.class"
        with self.assertRaises(ValueError):
            encode_archive(source, output, None)
        self.assertFalse(output.exists())

    def test_duplicate_names_preserve_existing_archive(self):
        tables = self.tables()
        source = self.root / "classes"
        source.mkdir()
        for filename in ("First.class", "Second.class"):
            (source / filename).write_bytes(fixture("own/Duplicate"))
        self.output.write_bytes(b"previous archive")
        with self.assertRaises(ValueError):
            encode_archive(source, self.output, tables)
        self.assertEqual(self.output.read_bytes(), b"previous archive")

    def test_helper_name_collision_rejected(self):
        from szdeob.encoder import encode_class_records

        tables = self.tables()
        source = self.root / "Input.class"
        source.write_bytes(fixture("own/Single"))
        record = encode_class_records(source.read_bytes(), tables)[0]
        with patch("szdeob.pack.encode_class_records") as encode:
            encode.return_value = [record, record]
            with self.assertRaises(ValueError):
                encode_archive(source, self.output, tables)
        self.assertFalse(self.output.exists())

    def test_invalid_later_class_preserves_existing_archive(self):
        tables = self.tables()
        source = self.root / "classes"
        source.mkdir()
        (source / "A.class").write_bytes(fixture("own/Valid"))
        (source / "Z.class").write_bytes(b"not a Java class")
        self.output.write_bytes(b"previous archive")
        with self.assertRaises(ValueError):
            encode_archive(source, self.output, tables)
        self.assertEqual(self.output.read_bytes(), b"previous archive")

    def test_failed_record_verification_preserves_existing_archive(self):
        tables = self.tables()
        source = self.root / "Input.class"
        source.write_bytes(fixture("own/Single"))
        entry = tables.decoder().entry_name("own/Single")
        self.output.write_bytes(b"previous archive")
        with patch("szdeob.pack.encode_class_records", return_value=[
            ("own/Single", entry, bytes(16)),
        ]):
            with self.assertRaises(ValueError):
                encode_archive(source, self.output, tables)
        self.assertEqual(self.output.read_bytes(), b"previous archive")
        self.assertFalse(list(self.root.glob("szdeob-encode-*")))


if __name__ == "__main__":
    unittest.main()
