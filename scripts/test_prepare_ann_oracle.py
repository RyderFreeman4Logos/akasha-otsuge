import errno
import fcntl
import hashlib
import importlib.util
import json
import multiprocessing
import os
from pathlib import Path
import signal
import struct
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


script = Path(__file__).resolve().parents[1] / "spikes/data/prepare_ann_oracle.py"
spec = importlib.util.spec_from_file_location("prepare_ann_oracle", script)
oracle = importlib.util.module_from_spec(spec)
compute = SimpleNamespace(
    list_value_length=len, list_flatten=lambda column: column,
    min_max=lambda n: SimpleNamespace(as_py=lambda: {"min": n, "max": n}),
)
arrow = SimpleNamespace(parquet=SimpleNamespace(), compute=compute, float32=float, __version__="fixture")
with patch.object(sys, "path", [str(script.parent), *sys.path]), patch.dict(sys.modules, {
    "pyarrow": arrow, "pyarrow.parquet": arrow.parquet, "pyarrow.compute": compute,
}):
    spec.loader.exec_module(oracle)


class Buffer(bytes):
    def slice(self, start, size):
        return Buffer(self[start:start + size])


class Vector(list):
    null_count = offset = 0

    def cast(self, dtype):
        return self

    def buffers(self):
        return [None, Buffer(struct.pack("<1536f", *self))]


class PrepareAnnOracleTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.script = root / script.name
        for name in (script.name, "ann_oracle.rs", "prepare_query_population.py", "prepare_vectors.py", "download.py", "scratch_space.py"):
            (root / name).write_bytes(b"fixture")
        self.enterContext(patch.object(oracle, "__file__", str(self.script)))
        self.output = root / "oracle"
        self.state = self.output / "state.json"
        self.first = self.output / "unit-0.bin"
        self.second = self.output / "unit-1.bin"
        for index in range(2):
            (root / f"vectors-{index:05d}.parquet").write_bytes(b"source")
        self.item = {"sha256": hashlib.sha256(b"source").hexdigest(), "size": 6}
        sources = root / "sources.json"
        sources.write_text(json.dumps({"sources": [{"files": [self.item] * 2}]}))
        manifest = root / "manifest.json"
        manifest.write_text(json.dumps({"code_sha256": {"sources.json": oracle.digest(sources)},
                                        "source_counts": [2], "corpus": {"vectors": 2}}))
        vector = Vector([1.0] + [0.0] * 1535)
        sidecar = root / "queries.f32"
        sidecar.write_bytes(vector.buffers()[1])
        queries = root / "queries.json"
        queries.write_text(json.dumps({
            "corpus_manifest_sha256": oracle.digest(manifest),
            "vector_file": {"name": sidecar.name, "sha256": oracle.digest(sidecar), "bytes": 1536 * 4},
            "queries": [{"key": str(i), "partition": f"p{i % 8}", "vector_offset": 0} for i in range(32)],
        }))
        argv = list(map(str, [self.script, root, manifest, queries, root / "ann_oracle.rs", self.output]))
        self.enterContext(patch.object(sys, "argv", argv))
        self.enterContext(patch.object(oracle, "available_bytes", return_value=30 * 1024**3))
        self.native = self.enterContext(patch.object(oracle.subprocess, "run", return_value=SimpleNamespace(returncode=1)))
        self.table = self.enterContext(patch.object(arrow.parquet, "ParquetFile", create=True)).return_value
        self.table.metadata.num_rows = 1
        self.batch = SimpleNamespace(column=lambda i: vector if i else SimpleNamespace(to_pylist=lambda: ["x"]))
        self.table.iter_batches.return_value = [self.batch]
        key = b"dbpedia:x"
        self.data = struct.pack("<IBH", 1, hashlib.sha256(key).digest()[0] % 8, len(key)) + key + sidecar.read_bytes()

    def assert_no_staging(self):
        self.assertEqual(list(self.output.glob(".ann-unit-*")), [])
        self.assertEqual(list(self.output.glob("unit-*.tmp")), [])

    def test_partial_second_unit_cleans_up_and_resume_checks_identity_and_reuses_first(self):
        def interrupted():
            yield self.batch
            raise OSError(errno.ENOSPC, "no space")

        self.table.iter_batches.side_effect = [[self.batch], interrupted()]
        with self.assertRaisesRegex(OSError, "no space"):
            oracle.main()
        self.assert_no_staging()
        self.assertFalse(self.second.exists())
        self.assertEqual(self.first.read_bytes(), self.data)
        state = json.loads(self.state.read_text())
        self.assertEqual(state["units"], {"0": {"sha256": hashlib.sha256(self.data).hexdigest(),
                                                 "rows": 1, "source_sha256": self.item["sha256"]}})
        self.native.assert_not_called()
        sys.argv.append("--resume")
        self.script.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "identity changed"):
            oracle.main()
        self.assertEqual(json.loads(self.state.read_text()), state)
        self.script.write_bytes(b"fixture")
        foreign = self.second.with_suffix(".tmp")
        foreign.write_bytes(b"foreign")
        self.table.iter_batches.side_effect = None
        with self.assertRaisesRegex(RuntimeError, "exact cosine process failed"):
            oracle.main()
        self.assertEqual(self.table.iter_batches.call_count, 3)
        self.assertEqual(self.second.read_bytes(), self.data)
        self.assertEqual(foreign.read_bytes(), b"foreign")
        self.native.assert_called_once()

    def assert_staging_blocks_resume(self, staging):
        checkpoint = self.state.read_bytes()
        sys.argv.append("--resume")
        with self.assertRaises(FileExistsError) as raised:
            oracle.main()
        self.assertIn(str(staging), str(raised.exception))
        self.assertEqual(self.state.read_bytes(), checkpoint)

    def test_resume_preserves_partial_staging_before_retry(self):
        self.table.iter_batches.side_effect = OSError(errno.ENOSPC, "no space")
        try:
            oracle.main()
        except OSError as error:
            self.assertEqual(error.errno, errno.ENOSPC)
            # A caller retaining the exception must not retain the run lock.
            with (self.output / "lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        else:
            self.fail("expected disk space failure")
        staging = self.output / ".ann-unit-interrupted"
        staging.mkdir(mode=0o700)
        partial = staging / self.first.name
        partial.write_bytes(b"partial")
        self.assert_staging_blocks_resume(staging)
        self.assertEqual(partial.read_bytes(), b"partial")
        self.assertFalse(self.first.exists())
        self.table.iter_batches.assert_called_once()
        self.native.assert_not_called()

    def test_completed_resume_removes_only_registered_units_after_staging_is_resolved(self):
        with self.assertRaisesRegex(RuntimeError, "exact cosine process failed"):
            oracle.main()
        state = json.loads(self.state.read_text())
        state.update(phase="completed", result={"artifact_sha256": {}, "temporary_corpus_removed": False})
        oracle.publish(self.state, state)
        staging = self.output / ".ann-unit-interrupted"
        staging.mkdir(mode=0o700)
        linked = staging / self.second.name
        os.link(self.second, linked)
        self.assert_staging_blocks_resume(staging)
        self.assertTrue(linked.samefile(self.second))
        self.assertEqual(self.first.read_bytes(), self.data)
        self.assertEqual(self.second.read_bytes(), self.data)
        linked.unlink()
        staging.rmdir()
        foreign = self.output / "unit-2.bin"
        foreign.write_bytes(self.data)
        with patch("builtins.print"):
            oracle.main()
            oracle.main()
        self.assertTrue(json.loads(self.state.read_text())["result"]["temporary_corpus_removed"])
        self.assertFalse(self.first.exists())
        self.assertFalse(self.second.exists())
        self.assertEqual(foreign.read_bytes(), self.data)
        self.native.assert_called_once()

    def test_racing_and_preexisting_unit_are_preserved(self):
        link = os.link

        def racing_link(src, dst):
            self.assertEqual(src.parent.stat().st_mode & 0o777, 0o700)
            dst.write_bytes(b"foreign")
            link(src, dst)

        with patch.object(os, "link", racing_link), self.assertRaises(FileExistsError):
            oracle.main()
        sys.argv.append("--resume")
        with self.assertRaises(FileExistsError):
            oracle.main()
        self.table.iter_batches.assert_called_once()
        self.assertEqual(self.first.read_bytes(), b"foreign")
        self.assertEqual(json.loads(self.state.read_text())["units"], {})
        self.assert_no_staging()

    def check_termination(self, stage):
        def prepare():
            previous = signal.getsignal(signal.SIGTERM)
            link, publish = os.link, oracle.publish

            def batches(**_):
                if stage == "write" and self.table.iter_batches.call_count == 2:
                    def column(index):
                        if index == 0:
                            signal.raise_signal(signal.SIGTERM)
                        return self.batch.column(index)
                    yield SimpleNamespace(column=column)
                    self.fail("read another batch after termination")
                yield self.batch

            def linked(src, dst):
                link(src, dst)
                if dst == self.second and stage == "link":
                    signal.raise_signal(signal.SIGTERM)

            def published(path, state):
                publish(path, state)
                if stage == "checkpoint" and path == self.state and "1" in state["units"]:
                    signal.raise_signal(signal.SIGTERM)

            self.table.iter_batches.side_effect = batches
            with (
                patch.object(oracle, "__name__", "__main__"),
                patch.object(os, "link", linked),
                patch.object(oracle, "publish", published),
            ):
                try:
                    oracle.main()
                finally:
                    self.assertEqual(signal.getsignal(signal.SIGTERM), previous)

        child = multiprocessing.get_context("fork").Process(target=prepare)
        child.start()
        try:
            child.join(10)
            self.assertEqual(child.exitcode, 128 + signal.SIGTERM)
        finally:
            if child.is_alive():
                child.kill()
                child.join()
            child.close()
        self.assert_no_staging()
        committed = stage == "checkpoint"
        self.assertEqual(list(json.loads(self.state.read_text())["units"]), ["0", "1"] if committed else ["0"])
        self.assertEqual(self.first.read_bytes(), self.data)
        self.assertEqual(self.second.exists(), committed)
        sys.argv.append("--resume")
        with self.assertRaisesRegex(RuntimeError, "exact cosine process failed"):
            oracle.main()
        self.assertEqual(self.table.iter_batches.call_count, 0 if committed else 1)
        self.assertEqual(self.second.read_bytes(), self.data)
        self.native.assert_called_once()

    def test_termination_during_unit_write(self):
        self.check_termination("write")

    def test_termination_after_unit_link(self):
        self.check_termination("link")

    def test_termination_after_unit_checkpoint(self):
        self.check_termination("checkpoint")

    def test_interrupted_link_rolls_back_only_our_unit(self):
        link = os.link

        def interrupted(src, dst):
            link(src, dst)
            if dst == self.second:
                raise KeyboardInterrupt

        with patch.object(os, "link", interrupted), self.assertRaises(KeyboardInterrupt):
            oracle.main()
        self.assert_no_staging()
        self.assertEqual(self.first.read_bytes(), self.data)
        self.assertFalse(self.second.exists())
        self.assertEqual(list(json.loads(self.state.read_text())["units"]), ["0"])

    def test_failed_checkpoint_preserves_replacement_or_uncertain_publication(self):
        self.output.mkdir()
        state = {"units": {}}
        for mode in ("unchanged", "replaced", "unknown"):
            with self.subTest(mode=mode):
                oracle.publish(self.state, state)

                def fail(path, updated):
                    if mode == "replaced":
                        self.first.unlink()
                        self.first.write_bytes(b"foreign")
                    elif mode == "unknown":
                        path.write_text("{")
                    raise OSError("checkpoint failed")

                source = self.output.parent / "vectors-00000.parquet"
                with patch.object(oracle, "publish", fail), self.assertRaisesRegex(OSError, "checkpoint failed"):
                    oracle.prepare_unit(self.output, state, 0, source, self.item)
                self.assert_no_staging()
                self.assertEqual(state["units"], {})
                if mode == "unchanged":
                    self.assertFalse(self.first.exists())
                else:
                    self.assertEqual(self.first.read_bytes(), b"foreign" if mode == "replaced" else self.data)
                    self.first.unlink()

    def test_error_after_state_replacement_preserves_unit_for_resume(self):
        publish = oracle.publish

        def late_failure(path, value):
            publish(path, value)
            if path == self.state and "1" in value["units"]:
                raise OSError("directory sync failed")

        with patch.object(oracle, "publish", late_failure), self.assertRaisesRegex(OSError, "directory sync failed"):
            oracle.main()
        self.assert_no_staging()
        self.assertEqual(self.second.read_bytes(), self.data)
        sys.argv.append("--resume")
        with self.assertRaisesRegex(RuntimeError, "exact cosine process failed"):
            oracle.main()
        self.assertEqual(self.table.iter_batches.call_count, 2)
        self.native.assert_called_once()
