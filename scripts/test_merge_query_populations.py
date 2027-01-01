import errno
import json
from pathlib import Path
import signal
import sys
import tempfile
import unittest
from unittest.mock import patch

data = Path(__file__).resolve().parents[1] / "spikes/data"
with patch.object(sys, "path", [str(data), *sys.path]), patch.dict(sys.modules, {"pyarrow": None}):
    import merge_query_populations as merge


class MergeQueryPopulationsTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.output = self.root / "merged"
        self.vectors = self.root / "vectors.json"
        text = self.root / "text.json"
        self.source = self.root / "queries.f32"
        self.source.write_bytes(b"x" * (8 * 1536 * 4))
        identity = "a" * 64
        self.metadata = dict(corpus_manifest_sha256=identity, source_sha256=identity,
            dimension=1536, model="text-embedding-3-large",
            vector_file=dict(name=self.source.name, bytes=self.source.stat().st_size, sha256=merge.digest(self.source)),
            queries=[dict(memory=f"v{i}", key=f"v{i}", partition=f"p{i}", vector_offset=i*1536*4) for i in range(8)])
        self.vectors.write_text(json.dumps(self.metadata))
        text.write_text(json.dumps(dict(corpus_manifest_sha256=identity,
            queries=[dict(memory=f"t{i}", key=f"fineweb:{i}", text_only=True, body_sha256=str(i),
                          partition=f"p{i%8}") for i in range(512)])))
        self.inputs = set(self.root.iterdir())
        self.enterContext(patch.object(sys, "argv", ["merge", self.vectors, text, self.output]))
        self.enterContext(patch.object(merge, "print", create=True))

    def test_partial_copy_and_failed_receipt_allow_retry(self):
        def partial(source, dest):
            dest.write_bytes(b"x")
            raise OSError(errno.ENOSPC, "full")

        publish = merge.publish

        def fail_receipt(path, value):
            if path.name == "result.json":
                raise OSError(errno.ENOSPC, "full")
            publish(path, value)

        for fault in [patch.object(merge.shutil, "copyfile", partial), patch.object(merge, "publish", fail_receipt)]:
            with fault:
                with self.assertRaises(OSError) as failure:
                    merge.main()
            self.assertEqual(failure.exception.errno, errno.ENOSPC)
            self.assertEqual(set(self.root.iterdir()), self.inputs)
        merge.main()
        self.assertEqual((self.output / self.source.name).read_bytes(), self.source.read_bytes())
        self.assertEqual(json.loads((self.output / "result.json").read_text())["queries"], 520)

    def test_no_replace_even_if_empty_directory_appears_during_copy(self):
        def race(source, dest):
            dest.write_bytes(source.read_bytes())
            self.output.mkdir()

        with patch.object(merge.shutil, "copyfile", race), self.assertRaises(FileExistsError):
            merge.main()
        self.assertEqual(list(self.output.iterdir()), [])
        self.assertEqual(set(self.root.iterdir()), self.inputs | {self.output})

    def test_cli_sigterm_removes_unpublished_files(self):
        previous = signal.getsignal(signal.SIGTERM)

        def stop(source, dest):
            dest.write_bytes(source.read_bytes())
            handler = signal.getsignal(signal.SIGTERM)
            self.assertTrue(callable(handler))
            handler(signal.SIGTERM, None)

        with patch.object(merge, "__name__", "__main__"), patch.object(merge.shutil, "copyfile", stop):
            with self.assertRaises(SystemExit) as stopped:
                merge.main()
        self.assertEqual(stopped.exception.code, 128 + signal.SIGTERM)
        self.assertIs(signal.getsignal(signal.SIGTERM), previous)
        self.assertEqual(set(self.root.iterdir()), self.inputs)

    def test_sidecar_cannot_collide_with_receipt_files(self):
        for name in ("OWNER", "result.json", "queries.json", "queries.json.tmp", "result.json.tmp"):
            self.source.rename(self.root / name)
            self.metadata["vector_file"]["name"] = name
            self.vectors.write_text(json.dumps(self.metadata))
            with self.assertRaisesRegex(ValueError, "sidecar"):
                merge.main()
            (self.root / name).rename(self.source)
            self.assertEqual(set(self.root.iterdir()), self.inputs)
