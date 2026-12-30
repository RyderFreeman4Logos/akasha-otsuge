"""Exercise observer staging without exporting a commit or invoking Cargo."""

import errno
import json
import os
import runpy
import signal
import subprocess
import sys
import tempfile
import unittest
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

import build_reference as builder


class ReferenceBuild(unittest.TestCase):
    def setUp(self):
        area = tempfile.TemporaryDirectory()
        self.addCleanup(area.cleanup)
        self.addCleanup(os.umask, os.umask(0o077))
        root = Path(area.name)
        self.output = root / "observers"
        self.target = root / "target"
        self.binary = self.target / "release/reference-import"
        self.binary.parent.mkdir(parents=True)
        self.binary.write_bytes(b"cached binary")

    def build(self, *options, fail=None, all_observers=False, stop=None):
        def run(cmd, *, cwd=None, check):
            if cmd[:2] == ["git", "archive"]:
                Path(cmd[3]).write_bytes(b"archive")
            elif cmd[0] == "tar":
                src = Path(cmd[-1]) / "src"
                (src / "daemon").mkdir(parents=True)
                (src / "daemon.rs").touch()
                (src / "daemon/jobs.rs").touch()
            else:
                self.assertNotEqual(stop, "metadata", "started a build after SIGTERM")
                self.assertEqual(cmd[:2], ["cargo", "build"])
                self.assertEqual(cmd[cmd.index("--target-dir") + 1], str(self.target))
                self.assertNotIn("--prepare-only", options)
                if all_observers:
                    self.compiled = [
                        cmd[i + 1] for i, arg in enumerate(cmd) if arg == "--bin"
                    ]
                    fixture = cwd / "src/daemon/jobs/reference_fixture.rs"
                    self.assertEqual(fixture.read_bytes(), b"fixture")
                if fail == "collision":
                    (self.output / "reference-import").write_bytes(b"unrelated")
            if cmd[0] == fail:
                raise subprocess.CalledProcessError(1, cmd)

        argv = [
            "build_reference",
            "--output",
            str(self.output),
            "--target-dir",
            str(self.target),
            "--release",
            *options,
        ]
        if not all_observers:
            argv.extend(["--observer", "reference-import"])
        targets = [{"name": name, "kind": ["bin"]} for name in builder.OBSERVERS]

        def output(cmd, *, cwd):
            if cmd[:2] == ["git", "show"]:
                return b"fixture"
            self.assertEqual(cmd[:2], ["cargo", "metadata"])
            if stop == "metadata":
                signal.raise_signal(signal.SIGTERM)
            return json.dumps({"packages": [{"targets": targets}]})

        with (
            patch.object(sys, "argv", argv),
            patch.object(subprocess, "run", run),
            patch.object(subprocess, "check_output", output),
        ):
            if stop:
                runpy.run_path(builder.__file__, run_name="__main__")
            else:
                builder.main()

    def interrupt_cli(self, root, stop):
        self.output = Path(root) / stop
        self.target = Path(root) / "target"
        copy = builder.shutil.copy2
        link = Path.hardlink_to

        def stage(src, dst):
            if stop == "copy":
                dst.write_bytes(b"partial")
                signal.raise_signal(signal.SIGTERM)
                return
            copy(src, dst)

        def publish(path, src):
            link(path, src)
            if stop == "replace" and path.name == "reference-import.json":
                first = self.output / "reference-read"
                first.unlink()
                first.write_bytes(b"foreign")
                (self.output / "reference-service").write_bytes(b"unselected")
                signal.raise_signal(signal.SIGTERM)
            elif stop == path.name or (stop == "refused" and path.name == "reference-read"):
                signal.raise_signal(signal.SIGTERM)

        previous = signal.getsignal(signal.SIGTERM)
        try:
            with (
                patch.object(builder.shutil, "copy2", stage),
                patch.object(Path, "hardlink_to", publish),
                self.refuse_rollback() if stop == "refused" else nullcontext(),
            ):
                self.build("--observer", "reference-read", stop=stop)
        finally:
            self.assertEqual(signal.getsignal(signal.SIGTERM), previous)

    def test_cli_sigterm_discards_only_incomplete_exports(self):
        read = self.binary.with_name("reference-read")
        read.write_bytes(b"first binary")
        probe = (
            "import sys; from test_reference_build import ReferenceBuild; "
            "ReferenceBuild().interrupt_cli(*sys.argv[1:])"
        )
        for stop in ("metadata", "copy", read.name, "replace", "refused", self.binary.name):
            with self.subTest(stop=stop):
                result = subprocess.run(
                    [sys.executable, "-B", "-c", probe, self.output.parent, stop],
                    cwd=Path(__file__).parent,
                    capture_output=True,
                    timeout=10,
                )
                if stop == "refused":
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertIn(b"SIGTERM cleanup failed", result.stderr)
                    self.assertIn(b"still in use", result.stderr)
                else:
                    self.assertEqual(result.returncode, 128 + signal.SIGTERM, result.stderr)
                self.assertEqual(read.read_bytes(), b"first binary")
                self.assertEqual(self.binary.read_bytes(), b"cached binary")
                output = self.output.parent / stop
                expected = []
                if stop == "replace":
                    expected = [output / read.name, output / "reference-service"]
                    self.assertEqual(expected[0].read_bytes(), b"foreign")
                    self.assertEqual(expected[1].read_bytes(), b"unselected")
                elif stop in ("refused", self.binary.name):
                    for cached in (read,) if stop == "refused" else (read, self.binary):
                        binary = output / cached.name
                        receipt = binary.with_suffix(".json")
                        expected.extend((binary, receipt))
                        self.assertEqual(binary.read_bytes(), cached.read_bytes())
                        self.assertEqual(
                            json.loads(receipt.read_bytes())["binary_sha256"], builder.sha(cached)
                        )
                self.assertCountEqual(output.iterdir(), expected)

    def test_publish_only_checks_all_observers_and_copies_only_importer(self):
        others = [
            self.binary.with_name(name) for name in ("reference-read", "reference-service")
        ]
        for path in others:
            path.write_bytes(b"cached observer")
        with (
            patch.object(builder.shutil, "copy2", wraps=builder.shutil.copy2) as copy,
            patch.object(builder, "sha", wraps=builder.sha) as digest,
        ):
            self.build("--publish-only", "reference-import", all_observers=True)
        self.assertCountEqual(self.compiled, builder.OBSERVERS)
        for path in others:
            digest.assert_any_call(path)
        copy.assert_called_once()
        self.assertEqual(copy.call_args.args[0], self.binary)
        binary = self.output / "reference-import"
        receipt = self.output / "reference-import.json"
        self.assertCountEqual(self.output.iterdir(), [binary, receipt])
        self.assertEqual(
            json.loads(receipt.read_bytes())["binary_sha256"], builder.sha(binary)
        )

    def test_missing_unpublished_observer_prevents_publication(self):
        self.binary.with_name("reference-read").write_bytes(b"cached observer")
        with self.assertRaises(FileNotFoundError) as error:
            self.build("--publish-only", "reference-import", all_observers=True)
        self.assertEqual(
            Path(error.exception.filename), self.binary.with_name("reference-service")
        )
        self.assertEqual(list(self.output.iterdir()), [])

    def test_publish_only_rejects_unbuilt_observers_and_prepare_only(self):
        for options in (("--publish-only", "reference-read"), ("--prepare-only",)):
            with self.subTest(options=options), patch.object(sys, "stderr"):
                with self.assertRaises(SystemExit) as error:
                    self.build("--publish-only", "reference-import", *options)
                self.assertEqual(error.exception.code, 2)
                self.assertFalse(self.output.exists())

    def test_unpack_and_compile_failures_discard_partial_exports(self):
        for step in ("tar", "cargo"):
            with self.subTest(step=step):
                self.output = self.output.parent / step
                with self.assertRaises(subprocess.CalledProcessError):
                    self.build(fail=step)
                self.assertEqual(list(self.output.iterdir()), [])
                self.assertEqual(self.binary.read_bytes(), b"cached binary")

    def test_receipt_failure_does_not_publish_binary(self):
        with patch.object(Path, "write_text", side_effect=OSError("disk full")):
            with self.assertRaisesRegex(OSError, "disk full"):
                self.build()
        self.assertEqual(list(self.output.iterdir()), [])
        self.assertEqual(self.binary.read_bytes(), b"cached binary")

    def test_publish_collision_keeps_existing_file_without_a_false_receipt(self):
        with self.assertRaises(FileExistsError):
            self.build(fail="collision")
        binary = self.output / "reference-import"
        self.assertEqual(list(self.output.iterdir()), [binary])
        self.assertEqual(binary.read_bytes(), b"unrelated")

    def test_second_export_failure_rolls_back_only_our_links(self):
        read = self.binary.with_name("reference-read")
        read.write_bytes(b"first binary")
        for mode in ("collision", "full"):
            with self.subTest(mode=mode):
                self.output = self.output.parent / mode
                link = Path.hardlink_to

                def publish(path, source):
                    if path.name == "reference-import":
                        first = self.output / read.name
                        self.assertTrue(first.is_file())
                        if mode == "full":
                            raise OSError(errno.ENOSPC, "disk full")
                        first.unlink()
                        first.write_bytes(b"replacement")
                    link(path, source)

                with (
                    patch.object(Path, "hardlink_to", publish),
                    self.assertRaises(OSError) as error,
                ):
                    self.build("--observer", "reference-read", fail=mode)
                if mode == "collision":
                    self.assertEqual(error.exception.errno, errno.EEXIST)
                    self.assertEqual((self.output / read.name).read_bytes(), b"replacement")
                    self.assertCountEqual(
                        self.output.iterdir(),
                        [self.output / read.name, self.output / "reference-import"],
                    )
                else:
                    self.assertEqual(error.exception.errno, errno.ENOSPC)
                    self.assertEqual(list(self.output.iterdir()), [])
                self.assertEqual(read.read_bytes(), b"first binary")

    def refuse_rollback(self):
        unlink = Path.unlink

        def refuse_binary(path, *args, **kwargs):
            if path == self.output / "reference-read":
                raise PermissionError("still in use")
            return unlink(path, *args, **kwargs)

        return patch.object(Path, "unlink", refuse_binary)

    def test_failed_rollback_keeps_receipt_and_original_exception(self):
        self.binary.with_name("reference-read").write_bytes(b"first binary")
        with self.refuse_rollback(), self.assertRaises(FileExistsError) as error:
            self.build("--observer", "reference-read", fail="collision")
        self.assertIn("still in use", error.exception.__notes__[0])
        receipt = json.loads((self.output / "reference-read.json").read_bytes())
        self.assertEqual(receipt["binary_sha256"], builder.sha(self.output / "reference-read"))

    def test_prepare_only_exports_source(self):
        self.build("--prepare-only")
        self.assertEqual(list(self.output.iterdir()), [self.output / "source"])
        source = self.output / "source/src/bin/reference-import.rs"
        self.assertEqual(source.read_bytes(), b"fixture")

    def test_success_exports_binary_and_receipt_and_refuses_reuse(self):
        self.build()
        binary = self.output / "reference-import"
        receipt = self.output / "reference-import.json"
        self.assertCountEqual(self.output.iterdir(), [binary, receipt])
        with self.assertRaises(FileExistsError):
            self.build()
        self.assertEqual(binary.read_bytes(), b"cached binary")
        self.assertEqual(
            json.loads(receipt.read_bytes())["binary_sha256"], builder.sha(binary)
        )
