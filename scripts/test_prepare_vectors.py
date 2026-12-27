import errno
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


script = Path(__file__).resolve().parents[1] / "spikes/data/prepare_vectors.py"
spec = importlib.util.spec_from_file_location("prepare_vectors", script)
vectors = importlib.util.module_from_spec(spec)
arrow = SimpleNamespace(parquet=SimpleNamespace())
with patch.dict(sys.modules, {"pyarrow": arrow, "pyarrow.parquet": arrow.parquet}):
    spec.loader.exec_module(vectors)


class PrepareVectorsTests(unittest.TestCase):
    def setUp(self):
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
