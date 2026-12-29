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
