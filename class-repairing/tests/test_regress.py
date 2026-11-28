from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

from szdeob import config
from szdeob.regress import _both, _load_module


class RegressionModuleTests(unittest.TestCase):
    def test_previous_decoder_keeps_package_relative_imports(self):
        with TemporaryDirectory() as directory:
            source = Path(directory) / "previous.py"
            source.write_text("from .. import config\nROOT = config.ROOT\n", encoding="utf-8")
            module = _load_module(source, "szdeob.decoder._regression_previous")
            self.assertEqual(module.ROOT, config.ROOT)

    def test_internal_failure_is_not_counted_as_an_unsupported_class(self):
        decoder = SimpleNamespace(read_record=Mock(return_value=object()),
                                  _stream_table=b"", entry_name=lambda name: name)
        old = SimpleNamespace(restore_class=Mock(side_effect=RuntimeError("broken decoder")))
        tables = SimpleNamespace(substitutions={}, hierarchy=b"")
        with patch.dict("szdeob.regress._worker", dict(
                tables=tables, decoder=decoder, archive=None, old=old, new=old), clear=True):
            with self.assertRaisesRegex(RuntimeError, "broken decoder"):
                _both("a" * 32)


if __name__ == "__main__":
    unittest.main()
