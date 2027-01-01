import json
import signal
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, call, patch

data = Path(__file__).resolve().parents[1] / "spikes/data"
arrow = SimpleNamespace(parquet=SimpleNamespace())
with patch.object(sys, "path", [str(data), *sys.path]), patch.dict(sys.modules, {
    "pyarrow": arrow, "pyarrow.parquet": arrow.parquet,
}):
    import bulk_prefix as bulk


class BulkPrefixTests(unittest.TestCase):
    def test_initial_seed_is_published_only_after_close_and_validation(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        out = root / "trial"
        seeder = root / "seeder"
        seeder.write_text(f"#!{sys.executable}\n" + """
import hashlib, json, pathlib, sys
seed = pathlib.Path(sys.argv[1])
(seed / "authority").write_bytes(b"data")
for n, line in enumerate(sys.stdin, 1):
    body = json.loads(line)["body"].encode()
    print(json.dumps(dict(source_id=str(n), source_revision=2*n, body_sha256=hashlib.sha256(body).hexdigest(),
                          memories=[[str(n)+"/0", 2*n+1]])), flush=True)
(seed.parent / "closed").write_text(str(n))
sys.exit(int((pathlib.Path(__file__).parent / "status").read_text()))
""")
        seeder.chmod(0o700)
        args = SimpleNamespace(output=out, corpus=root, baseline=Path(sys.executable), candidate=seeder,
                               seeder=seeder, auditor=seeder, rows=256, first="baseline", reuse_baseline=None)
        self.enterContext(patch.object(bulk.argparse.ArgumentParser, "parse_args", return_value=args))
        self.enterContext(patch.dict(sys.modules, {"pyarrow": arrow}))
        reader = self.enterContext(patch.object(arrow.parquet, "ParquetFile", create=True))
        reader.return_value.__enter__.return_value.metadata.num_rows = args.rows
        self.enterContext(patch.object(bulk, "verify", lambda path, item: None))
        space = Mock(return_value=40 * 1024**3)
        self.enterContext(patch.object(bulk, "available_bytes", lambda directory: space(directory)))
        self.enterContext(patch.object(bulk, "AuditedLookup", side_effect=RuntimeError("after publication")))

        def records(*args):
            for i in range(256):
                if i == 1:
                    with patch.object(bulk.subprocess, "Popen", side_effect=AssertionError("second seeder ran")):
                        with self.assertRaises(FileExistsError):
                            bulk.main()
                if interrupt and i == 1:
                    signal.getsignal(signal.SIGTERM)(signal.SIGTERM, None)
                yield dict(body=str(i), partition=f"p{i%partitions}", embedding=[1.0]*1536)

        self.enterContext(patch.object(bulk, "records", records))
        status = root / "status"
        interrupt = False
        for partitions, code, reason in [(8, 1, "incomplete seeding"), (7, 0, "missing partition"),
                                         (8, 0, "32 GiB")]:
            status.write_text(str(code))
            if reason == "32 GiB":
                space.side_effect = [40 * 1024**3, 40 * 1024**3, 0]
            with self.assertRaisesRegex(ValueError, reason):
                bulk.main()
            self.assertCountEqual(root.iterdir(), [seeder, status])
        space.side_effect = None
        interrupt = True
        with patch.object(bulk, "__name__", "__main__"), self.assertRaises(SystemExit) as stopped:
            bulk.main()
        self.assertEqual(stopped.exception.code, 128 + signal.SIGTERM)
        self.assertCountEqual(root.iterdir(), [seeder, status])
        interrupt = False
        with self.assertRaisesRegex(RuntimeError, "after publication"):
            bulk.main()
        self.assertEqual((out / "closed").read_text(), "256")
        self.assertEqual((out / "seed/authority").read_bytes(), b"data")
        self.assertEqual(json.loads((out / "seed.json").read_text())["rows"], 256)
        with self.assertRaises(FileExistsError):
            bulk.main()
        self.assertCountEqual(root.iterdir(), [seeder, status, out])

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

        def rejected_before_seed(error=ValueError, message="different benchmark inputs or baseline build"):
            with self.assertRaisesRegex(error, message):
                bulk.prepare(args)
            self.assertFalse((root / "seed").exists())

        rejected_before_seed()
        (previous / "inputs.json").write_bytes((root / "inputs.json").read_bytes())
        self.assertEqual(bulk.check_baseline(args), previous.resolve())
        bulk.publish(previous / "admission.json", dict(admission, scripts={"controller": "old"}))
        rejected_before_seed()
        bulk.publish(previous / "admission.json", admission)

        rejected_before_seed(FileNotFoundError, "seed.json")
        seed = dict(rows=args.rows, vectors=128, indexed_text_bytes=50000, acknowledgements_sha256="a" * 64)
        bulk.publish(previous / "seed.json", dict(seed, rows=1))
        rejected_before_seed(ValueError, "baseline seed")
        bulk.publish(previous / "seed.json", seed)
        (previous / "baseline").mkdir()
        rejected_before_seed(FileNotFoundError, "result.json")
        receipt = previous / "baseline/result.json"
        result = dict(rows=args.rows, vectors=128, pair_multiset_sha256="b" * 64,
                      reopened_scope_witnesses=[{"partition": f"p{i}", "id": f"m{i}", "revision": 2 * i + 3} for i in range(8)])
        bulk.publish(receipt, result)
        rejected_before_seed(ValueError, "baseline result")
        result["write_bytes_per_logical_byte"] = 3.0
        witnesses = result["reopened_scope_witnesses"]
        bulk.publish(receipt, dict(result, reopened_scope_witnesses=[witnesses[0]] * 8))
        rejected_before_seed(ValueError, "baseline result")
        bulk.publish(receipt, dict(result, reopened_scope_witnesses=[dict(witnesses[0], revision=True), *witnesses[1:]]))
        rejected_before_seed(ValueError, "baseline result")
        bulk.publish(receipt, result)
        self.assertEqual(bulk.read_baseline(args),
                         (seed, result, {"receipt": str(receipt.resolve()), "sha256": bulk.sha(receipt)}))

    def test_wait_stops_when_scratch_quota_drops_during_a_job(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        floor = 32 * 1024**3
        cli = Mock(side_effect=[{"state": "running"}, {"state": "succeeded"}])
        with patch.object(bulk, "available_bytes", side_effect=[floor, floor - 1]) as probe, \
                patch.object(bulk.time, "sleep"):
            with self.assertRaisesRegex(ValueError, "32 GiB"):
                bulk.wait_job(cli, "job-1", bulk.time.monotonic() + 60, root)
        self.assertEqual(probe.call_args_list, [call(root), call(root)])
        cli.assert_called_once_with("job", "show", "job-1")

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
            with patch.object(bulk.subprocess, "run", wraps=bulk.subprocess.run) as copy:
                bulk.copy_seed(seed, root / "baseline")
                with self.assertRaisesRegex(ValueError, "32 GiB"):
                    bulk.copy_seed(seed, root / "candidate")
                partial = copy.call_args.args[0][-1]
                copy.assert_called_once_with(
                    ["cp", "--reflink=never", "-a", seed, partial], check=True
                )
                self.assertEqual(partial.parent.parent, root)
            self.assertEqual(probe.call_args_list, [call(root), call(root)])
        self.assertCountEqual(root.iterdir(), [seed, root / "baseline"])
        self.assertFalse((root / "baseline/log").samefile(seed / "log"))

    def test_failed_copy_or_cache_preparation_leaves_only_seed_and_allows_retry(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        seed, target = root / "seed", root / "data"
        seed.mkdir()
        (seed / "log").write_bytes(b"original")
        self.enterContext(patch.object(bulk, "available_bytes", return_value=40 * 1024**3))

        def interrupted(command, *, check):
            command[-1].mkdir()
            (command[-1] / "partial").write_bytes(b"partial")
            raise bulk.subprocess.CalledProcessError(1, command)

        with patch.object(bulk.subprocess, "run", interrupted), self.assertRaises(bulk.subprocess.CalledProcessError):
            bulk.copy_seed(seed, target)
        self.assertEqual(list(root.iterdir()), [seed])
        for operation in ("fsync", "posix_fadvise"):
            with self.subTest(operation=operation), patch.object(bulk.os, operation, side_effect=OSError(operation)):
                with self.assertRaisesRegex(OSError, operation):
                    bulk.copy_seed(seed, target)
                self.assertEqual(list(root.iterdir()), [seed])
        bulk.copy_seed(seed, target)
        self.assertEqual((target / "log").read_bytes(), b"original")
        self.assertEqual((seed / "log").read_bytes(), b"original")

    def test_termination_before_publication_cleans_the_private_copy(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        seed = root / "seed"
        seed.mkdir()
        (seed / "log").write_bytes(b"original")
        self.enterContext(patch.object(bulk, "available_bytes", return_value=40 * 1024**3))
        previous = signal.getsignal(signal.SIGTERM)

        def stop(*args):
            handler = signal.getsignal(signal.SIGTERM)
            self.assertIsNot(handler, previous)
            handler(signal.SIGTERM, None)

        with patch.object(bulk, "__name__", "__main__"), patch.object(bulk.os, "posix_fadvise", stop):
            with self.assertRaises(SystemExit) as interrupted:
                bulk.copy_seed(seed, root / "data")
        self.assertEqual(interrupted.exception.code, 128 + signal.SIGTERM)
        self.assertIs(signal.getsignal(signal.SIGTERM), previous)
        self.assertEqual(list(root.iterdir()), [seed])

    def test_preexisting_and_racing_targets_are_not_replaced(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        seed, target = root / "seed", root / "data"
        seed.mkdir()
        (seed / "log").write_bytes(b"original")
        self.enterContext(patch.object(bulk, "available_bytes", return_value=40 * 1024**3))
        target.symlink_to(seed)
        with patch.object(bulk.subprocess, "run") as copy, self.assertRaises(FileExistsError):
            bulk.copy_seed(seed, target)
        copy.assert_not_called()
        self.assertEqual(target.readlink(), seed)
        target.unlink()

        def race(fd, start, length, advice):
            self.assertEqual((start, length, advice), (0, 0, bulk.os.POSIX_FADV_DONTNEED))
            self.assertNotEqual(bulk.os.fstat(fd).st_ino, (seed / "log").stat().st_ino)
            target.mkdir()  # A plain rename would replace even this empty directory.

        with patch.object(bulk.os, "posix_fadvise", race), self.assertRaises(FileExistsError):
            bulk.copy_seed(seed, target)
        self.assertCountEqual(root.iterdir(), [seed, target])
        self.assertEqual(list(target.iterdir()), [])
        self.assertEqual((seed / "log").read_bytes(), b"original")

    def test_claim_cleanup_leaves_replaced_marker_alone(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        with bulk.claim_output(root / "trial"):
            marker, = root.iterdir()
            marker.unlink()
            marker.write_text("other")
        self.assertEqual(marker.read_text(), "other")

    def test_termination_during_handler_restore_keeps_the_complete_copy_and_stops(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        target = root / "data"
        previous = signal.getsignal(signal.SIGTERM)
        install = signal.signal

        def restore(signum, handler):
            if handler is previous:
                signal.getsignal(signum)(signum, None)
            return install(signum, handler)

        with patch.object(bulk, "__name__", "__main__"), patch.object(signal, "signal", restore):
            with self.assertRaises(SystemExit) as stopped:
                with bulk.staged_directory(target) as (partial, _):
                    partial.mkdir()
        self.assertEqual(stopped.exception.code, 128 + signal.SIGTERM)
        self.assertIs(signal.getsignal(signal.SIGTERM), previous)
        self.assertEqual(list(root.iterdir()), [target])
