import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import call, patch

data = Path(__file__).resolve().parents[1] / "spikes/data"
arrow = SimpleNamespace(parquet=SimpleNamespace())
with patch.object(sys, "path", [str(data), *sys.path]), patch.dict(sys.modules, {
    "pyarrow": arrow, "pyarrow.parquet": arrow.parquet,
}):
    import bulk_prefix as bulk


class BulkPrefixTests(unittest.TestCase):
    def test_incompatible_baseline_never_starts_seeding(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        previous = root / "previous"
        previous.mkdir()
        args = SimpleNamespace(output=root, corpus=root, seeder="unused", rows=8192, reuse_baseline=previous)
        admission = dict(rows=args.rows, scripts={}, binaries=dict(baseline="b", seeder="s", auditor="a"))
        bulk.publish(previous / "inputs.json", {})
        self.enterContext(patch.dict(sys.modules, {"pyarrow": arrow}))
        reader = self.enterContext(patch.object(arrow.parquet, "ParquetFile", create=True))
        reader.return_value.__enter__.return_value.metadata.num_rows = args.rows
        self.enterContext(patch.object(bulk, "verify"))
        self.enterContext(patch.object(bulk.subprocess, "Popen", side_effect=AssertionError("seeder ran")))
        bulk.publish(root / "admission.json", admission)
        bulk.publish(previous / "admission.json", admission)

        def rejected_before_seed():
            with self.assertRaisesRegex(ValueError, "different benchmark inputs or baseline build"):
                bulk.prepare(args)
            self.assertFalse((root / "seed").exists())

        rejected_before_seed()
        (previous / "inputs.json").write_bytes((root / "inputs.json").read_bytes())
        self.assertEqual(bulk.check_baseline(args), previous.resolve())
        bulk.publish(previous / "admission.json", dict(admission, scripts={"controller": "old"}))
        rejected_before_seed()

    def test_recheck_space_for_each_independent_copy(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        seed = root / "seed"
        seed.mkdir()
        block = bulk.os.statvfs(root).f_frsize
        # Logical size, not the sparse seed's allocation, bounds the new copy.
        with (seed / "log").open("wb") as f:
            f.truncate(4 * block + 1)
        free = 32 * 1024**3 + 5 * block
        with patch.object(bulk, "available_bytes", side_effect=[free, free - 1]) as probe:
            with patch.object(bulk.subprocess, "run") as copy:
                bulk.copy_seed(seed, root / "baseline")
                with self.assertRaisesRegex(ValueError, "32 GiB"):
                    bulk.copy_seed(seed, root / "candidate")
                copy.assert_called_once_with(
                    ["cp", "--reflink=never", "-a", seed, root / "baseline"], check=True
                )
            self.assertEqual(probe.call_args_list, [call(root), call(root)])
