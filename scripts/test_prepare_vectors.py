import errno
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


script = Path(__file__).resolve().parents[1] / "spikes/data/prepare_vectors.py"
spec = importlib.util.spec_from_file_location("prepare_vectors", script)
vectors = importlib.util.module_from_spec(spec)
arrow = SimpleNamespace(parquet=SimpleNamespace())
spec.loader.exec_module(vectors)


class PrepareVectorsTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.dict(sys.modules, {"pyarrow": arrow, "pyarrow.parquet": arrow.parquet}))
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.source = root / "input.parquet"
        self.source.write_bytes(b"pinned")
        self.entry = {"sha256": hashlib.sha256(b"pinned").hexdigest(), "size": 6}
        inventory = dict(repository="repo", revision="rev", license="license", files=[self.entry])
        (root / "sources.json").write_text(json.dumps(dict(sources=[inventory])))
        self.enterContext(patch.object(vectors, "__file__", str(root / script.name)))
        self.output = root / "out" / "vectors.jsonl"
        self.output.parent.mkdir()
        self.manifest = self.output.with_suffix(".manifest.json")
        self.enterContext(patch.object(sys, "argv", [str(script), str(self.source), str(self.output)]))
        self.printed = self.enterContext(patch.object(vectors, "print", create=True))
        self.reader = self.enterContext(patch.object(arrow.parquet, "ParquetFile", create=True)).return_value
        self.vector = [1.0] + [0.0] * 1535
        row = {"_id": "x", "title": "甲", "text": "b", "text-embedding-3-large-1536-embedding": self.vector}
        self.batch = SimpleNamespace(to_pylist=lambda: [row])
        self.reader.iter_batches.return_value = [self.batch, self.batch]

    def test_bytes_and_hash_match_legacy_format_without_rereading_output(self):
        with patch.object(hashlib, "file_digest", wraps=hashlib.file_digest) as digest:
            vectors.main()
        self.assertEqual(digest.call_count, 1)
        partition = "p" + str(hashlib.sha256(b"dbpedia:x").digest()[0] % 8)
        row = dict(key="dbpedia:x", body="甲\nb", partition=partition, embedding=self.vector)
        data = ((json.dumps(row, ensure_ascii=False, separators=(",", ":")) + "\n") * 2).encode()
        self.assertEqual(self.output.read_bytes(), data)
        manifest = dict(
            status="diagnostic_shard_not_full_acceptance", repository="repo", revision="rev",
            source=self.entry, license="license", embedding_model="text-embedding-3-large",
            dimension=1536, precomputed_at="2024-02 (publisher)", documents=2, content_utf8_bytes=10,
            unique_content_utf8_bytes_with_title_separator=5, unique_f32_vectors=1,
            partitions={partition: 2}, prepared_sha256=hashlib.sha256(data).hexdigest(),
            prepared_bytes=len(data), lexical_coverage="not_indexed", vector_coverage="not_indexed",
            oracle="not_prepared", full_50GB_acceptance="not_run",
        )
        text = json.dumps(manifest, indent=2)
        self.assertEqual(self.manifest.read_bytes(), (text + "\n").encode())
        self.printed.assert_called_once_with(text)

    def test_library_never_installs_a_signal_handler(self):
        imported = importlib.util.module_from_spec(spec)
        with patch.object(signal, "signal", side_effect=AssertionError("handler changed")), \
                patch.dict(sys.modules, {"pyarrow": arrow, "pyarrow.parquet": arrow.parquet}):
            spec.loader.exec_module(imported)
            imported.__file__ = vectors.__file__
            with patch.object(imported, "print", create=True):
                imported.main()

    def test_interrupted_conversion_cleans_up_and_allows_retry(self):
        def interrupted():
            yield self.batch
            raise OSError(errno.ENOSPC, "no space")

        self.reader.iter_batches.return_value = interrupted()
        with self.assertRaisesRegex(OSError, "no space"):
            vectors.main()
        self.assertEqual(list(self.output.parent.iterdir()), [])
        self.printed.assert_not_called()
        self.reader.iter_batches.return_value = [self.batch]
        vectors.main()
        self.assertCountEqual(self.output.parent.iterdir(), [self.output, self.manifest])

    def test_publication_conflict_preserves_foreign_files(self):
        link = os.link
        for conflict, replace in ((self.output, False), (self.manifest, False), (self.manifest, True)):
            with self.subTest(conflict=conflict, replace=replace):
                def racing_link(src, dst):
                    self.assertEqual(src.parent.stat().st_mode & 0o777, 0o700)
                    if dst == conflict:
                        dst.write_bytes(b"foreign")
                        if replace:
                            self.output.unlink()
                            self.output.write_bytes(b"foreign")
                    link(src, dst)

                with patch.object(os, "link", racing_link), self.assertRaises(FileExistsError):
                    vectors.main()
                self.printed.assert_not_called()
                expected = [self.output, self.manifest] if replace else [conflict]
                self.assertCountEqual(self.output.parent.iterdir(), expected)
                for path in expected:
                    self.assertEqual(path.read_bytes(), b"foreign")
                    path.unlink()

    def test_interrupt_after_either_link_allows_retry(self):
        link = os.link
        for stop in (self.output, self.manifest):
            with self.subTest(stop=stop):
                def interrupt(src, dst):
                    link(src, dst)
                    if dst == stop:
                        raise KeyboardInterrupt

                with patch.object(os, "link", interrupt), self.assertRaises(KeyboardInterrupt):
                    vectors.main()
                self.assertEqual(list(self.output.parent.iterdir()), [])
        vectors.main()
        self.assertCountEqual(self.output.parent.iterdir(), [self.output, self.manifest])

    def test_cli_sigterm_rolls_back_staging_and_owned_links_only(self):
        root = self.source.parent
        cli = root / script.name
        cli.write_bytes(script.read_bytes())
        # Drive the CLI in its own process, checking handler restoration on every exit.
        probe = '''import hashlib
import json
import os
from pathlib import Path
import runpy
import signal
import sys
import tempfile
from types import SimpleNamespace

stage, script = sys.argv[1:3]
del sys.argv[1:3]
output = Path(sys.argv[2])
previous = signal.getsignal(signal.SIGTERM)
link = os.link

def stop():
    os.kill(os.getpid(), signal.SIGTERM)

def publish(src, dst):
    assert stage != "prelink", "publication after SIGTERM"
    link(src, dst)
    if dst.suffix == ".json" and stage == "replace":
        output.unlink()
        output.write_bytes(b"foreign")
        stop()
    elif stage == dst.suffix or (stage == "rollback" and dst.suffix == ".json"):
        stop()

os.link = publish

def batches(batch_size):
    def rows():
        if stage == "conversion":
            stop()
        return [{"_id": "x", "title": "a", "text": "b", "text-embedding-3-large-1536-embedding": [1.25] * 1536}]
    yield SimpleNamespace(to_pylist=rows)
    assert stage != "conversion", "fetched another batch after SIGTERM"

parquet = SimpleNamespace(ParquetFile=lambda source: SimpleNamespace(iter_batches=batches))
sys.modules.update({"pyarrow": SimpleNamespace(parquet=parquet), "pyarrow.parquet": parquet})
if stage == "hash":
    hashlib.file_digest = lambda *_: stop()
elif stage == "prelink":
    dumps = json.dumps
    def serialize(*args, **kwargs):
        if "indent" in kwargs:
            stop()
        return dumps(*args, **kwargs)
    json.dumps = serialize
elif stage == "rollback":
    unlink = Path.unlink
    def busy(path):
        if path.suffix == ".json":
            stop()  # A second signal must not interrupt rollback of the other link.
            raise OSError("busy")
        unlink(path)
    Path.unlink = busy
elif stage == "complete":
    cleanup = tempfile.TemporaryDirectory.cleanup
    def finish(directory):
        stop()
        cleanup(directory)
    tempfile.TemporaryDirectory.cleanup = finish

try:
    runpy.run_path(script, run_name="__main__")
finally:
    assert signal.getsignal(signal.SIGTERM) == previous
'''

        def run(stage):
            return subprocess.run([sys.executable, "-EB", "-c", probe, stage, cli, self.source, self.output],
                                  capture_output=True, timeout=10)

        self.assertEqual(run("hash").returncode, -signal.SIGTERM)
        for stage in ("conversion", "prelink", ".jsonl", ".json", "replace"):
            with self.subTest(stage=stage):
                result = run(stage)
                self.assertEqual(result.returncode, 128 + signal.SIGTERM, result.stderr)
                self.assertEqual(result.stdout, b"")
                if stage == "replace":
                    self.assertEqual(self.output.read_bytes(), b"foreign")
                    self.output.unlink()
                self.assertEqual(list(self.output.parent.iterdir()), [])
        failed = run("rollback")
        self.assertEqual(failed.returncode, 1, failed.stderr)
        self.assertEqual(failed.stdout, b"")
        self.assertIn(b"SIGTERM cleanup failed", failed.stderr)
        self.assertIn(os.fsencode(self.manifest), failed.stderr)
        self.assertIn(b"busy", failed.stderr)
        self.assertEqual(list(self.output.parent.iterdir()), [self.manifest])
        self.manifest.unlink()
        result = run("complete")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertCountEqual(self.output.parent.iterdir(), [self.output, self.manifest])
        self.assertEqual(json.loads(result.stdout)["prepared_sha256"],
                         hashlib.sha256(self.output.read_bytes()).hexdigest())

    def test_failed_rollback_reports_both_errors(self):
        link = os.link

        def publish(src, dst):
            if dst == self.manifest:
                raise OSError(errno.ENOSPC, "manifest failed")
            link(src, dst)

        with patch.object(os, "link", publish), patch.object(Path, "unlink", side_effect=OSError("busy")):
            with self.assertRaisesRegex(OSError, "manifest failed") as failure:
                vectors.main()
        self.assertIn("busy", failure.exception.__notes__[0])
        self.assertEqual(list(self.output.parent.iterdir()), [self.output])
        self.printed.assert_not_called()
