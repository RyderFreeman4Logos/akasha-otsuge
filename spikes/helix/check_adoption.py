#!/usr/bin/env python3
"""Exercise directory-transfer crash windows without a second database writer."""

import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from import_corpus import OWNER, adopt_database, check_resume_space
from run_case import digest, process_identity, publish
from spikes.data.frozen_prefix import frozen_inputs


class Adoption(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="akasha-adoption-contract-")
        self.addCleanup(self.temporary.cleanup)
        root = pathlib.Path(self.temporary.name)
        self.source, self.run = root / "old", root / "new"
        for directory in (self.source, self.run):
            directory.mkdir()
            (directory / "OWNER").write_text(OWNER)
            (directory / "probe").write_bytes(directory.name.encode())
        (self.source / "database").mkdir()
        self.corpus = {"documents": 1057, "indexed_body_utf8_bytes": 100}
        publish(self.source / "database/import-progress.json",
                {"phase": "import", "manifest_sha256": "manifest", "content_bytes": 32,
                 "completed": 32, "durable_documents": 32, "total": 1057})
        identity = dict(input="verified-input", manifest_sha256="manifest", preparer_sha256="source",
                        data_python="python", disk_plan={"authority_bytes": 100, "free_reserve_bytes": 30})
        self.old = dict(identity=identity, binary_sha256=digest(self.source / "probe"), attempts=[],
                        controller={"pid": 2147483647, "start_ticks": "0"}, phase="failed")
        publish(self.source / "state.json", self.old)
        self.state = dict(identity=identity, binary_sha256=digest(self.run / "probe"), attempts=[],
                          controller=process_identity(os.getpid()), phase="prepared")

    def test_remaining_authority_budget_checked_before_transfer(self):
        with patch("import_corpus.available_bytes", return_value=97), self.assertRaisesRegex(ValueError, "headroom"):
            adopt_database(self.run, self.state, self.corpus, self.source)
        self.assertTrue((self.source / "database").is_dir())
        self.assertFalse((self.run / "origin-progress.json").exists())
        with patch("import_corpus.available_bytes", return_value=98):
            check_resume_space(self.source / "database", self.state["identity"], self.corpus)
        publish(self.source / "database/import-progress.json", {"manifest_sha256": "other", "content_bytes": 100})
        with patch("import_corpus.available_bytes", return_value=129), self.assertRaisesRegex(ValueError, "headroom"):
            check_resume_space(self.source / "database", self.state["identity"], self.corpus)

    def test_interrupted_verify_prefix_retains_proven_resume_credit(self):
        db = self.source / "database"
        with patch("import_corpus.available_bytes", return_value=98):
            previous = check_resume_space(db, self.state["identity"], self.corpus)
            self.assertEqual(previous, {"documents": 32, "content_bytes": 32})
            publish(db / "import-progress.json", {"phase": "verify_prefix", "manifest_sha256": "manifest",
                    "completed": 0, "durable_documents": 32, "content_bytes": 0})
            self.old["resume_prefix"] = previous
            publish(self.source / "state.json", self.old)
            adopt_database(self.run, self.state, self.corpus, self.source)
            saved = json.loads((self.run / "state.json").read_text())
            self.assertEqual(check_resume_space(self.run / "database", saved["identity"],
                             self.corpus, saved["resume_prefix"]), previous)
            rollback = self.run / "database/import-progress.json"
            prefix = json.loads(rollback.read_text())
            publish(rollback, {**prefix, "durable_documents": 16})
            with self.assertRaisesRegex(ValueError, "headroom"):
                check_resume_space(rollback.parent, saved["identity"], self.corpus, previous)

    def test_historical_zero_byte_checkpoint_recovers_only_needed_frozen_prefix(self):
        manifest = self.source / "frozen.json"
        manifest.write_text("{}")
        self.state["identity"]["manifest_sha256"] = digest(manifest)
        publish(self.source / "state.json", self.old)
        db = self.source / "database"
        publish(db / "import-progress.json", {"phase": "verify_prefix", "manifest_sha256": digest(manifest),
                "completed": 0, "durable_documents": 32, "content_bytes": 0})
        producer = subprocess.Popen
        emitted = "import json; print(json.dumps({'body':'é' * 8})); print(json.dumps({'body':'0123456789abcdef'})); print('bad row')"

        def frozen_stream(command, **options):
            self.assertEqual(command[-3:], [self.state["identity"]["input"], str(manifest), digest(manifest)])
            return producer([sys.executable, "-c", emitted], **options)

        with patch("import_corpus.available_bytes", return_value=98), \
                patch("import_corpus.subprocess.Popen", side_effect=frozen_stream) as spawn, \
                patch("import_corpus.stop", side_effect=lambda unit, reader: reader.wait(timeout=5)):
            adopt_database(self.run, self.state, self.corpus, self.source, manifest=manifest)
            self.assertEqual(self.state["resume_prefix"], {"documents": 2, "content_bytes": 32})
            saved = json.loads((self.run / "state.json").read_text())
            check_resume_space(self.run / "database", saved["identity"], self.corpus, saved["resume_prefix"],
                               manifest=manifest)
            spawn.assert_called_once()

    def test_manifest_and_shard_stay_bound_across_source_rotation(self):
        root = self.source
        name = "text-00000.parquet"
        original = root / "original"
        original.write_bytes(b"frozen data")
        replacement = root / "replacement"
        replacement.write_bytes(b"new data")
        (root / name).symlink_to(original)
        manifest = root / "manifest.json"
        manifest.write_text(json.dumps({"corpus": {"inputs": [{"file": name}]}}))
        checksum = digest(manifest)
        with frozen_inputs(root, manifest, checksum) as (view, frozen):
            alternate = root / "next"
            alternate.symlink_to(replacement)
            alternate.replace(root / name)
            self.assertEqual((view / name).read_bytes(), b"frozen data")
            self.assertEqual((root / name).read_bytes(), b"new data")
            self.assertEqual(digest(frozen), checksum)

    def verify_transfer(self):
        self.assertFalse((self.source / "database").exists())
        self.assertTrue((self.run / "database/import-progress.json").is_file())
        self.assertEqual(digest(self.source / "state.json"), digest(self.run / "origin-state.json"))
        self.assertTrue(json.loads((self.run / "state.json").read_text())["adoption"]["complete"])

    def test_transfer_preserves_origin_receipts(self):
        adopt_database(self.run, self.state, self.corpus, self.source)
        self.verify_transfer()

    def test_resume_before_and_after_atomic_rename(self):
        rename = os.rename
        for after in (False, True):
            with self.subTest(after_rename=after):
                def interrupted(old, new):
                    if after:
                        rename(old, new)
                    raise OSError("simulated controller interruption")
                with patch("import_corpus.os.rename", side_effect=interrupted):
                    with self.assertRaisesRegex(OSError, "interruption"):
                        adopt_database(self.run, self.state, self.corpus, self.source)
                saved = json.loads((self.run / "state.json").read_text())
                self.assertFalse(saved["adoption"]["complete"])
                adopt_database(self.run, saved, self.corpus)
                self.verify_transfer()
                if not after:
                    rename(self.run / "database", self.source / "database")
                    for path in self.run.iterdir():
                        if path.name not in {"OWNER", "probe"}:
                            path.unlink()
                    self.state.pop("adoption")

    def test_changed_origin_refused_after_interruption(self):
        with patch("import_corpus.os.rename", side_effect=OSError("interrupted")):
            with self.assertRaises(OSError):
                adopt_database(self.run, self.state, self.corpus, self.source)
        self.old["phase"] = "changed"
        publish(self.source / "state.json", self.old)
        with self.assertRaisesRegex(ValueError, "origin evidence changed"):
            adopt_database(self.run, self.state, self.corpus)
        self.assertTrue((self.source / "database").exists())

    def test_live_owner_and_binary_drift_refused_before_transfer(self):
        self.old["controller"] = process_identity(os.getpid())
        publish(self.source / "state.json", self.old)
        with self.assertRaisesRegex(ValueError, "controller is live"):
            adopt_database(self.run, self.state, self.corpus, self.source)
        self.old["controller"] = {"pid": 2147483647, "start_ticks": "0"}
        publish(self.source / "state.json", self.old)
        (self.source / "probe").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "binary changed"):
            adopt_database(self.run, self.state, self.corpus, self.source)
        self.assertFalse((self.run / "state.json").exists())

    def test_live_unit_and_duplicate_database_refused(self):
        self.old["attempts"] = [{"units": ["fixture-unit"]}]
        publish(self.source / "state.json", self.old)
        with patch("import_corpus.subprocess.run") as systemctl:
            systemctl.return_value.stdout = "active\n"
            with self.assertRaisesRegex(ValueError, "unit is still live"):
                adopt_database(self.run, self.state, self.corpus, self.source)
        self.old["attempts"] = []
        publish(self.source / "state.json", self.old)
        (self.run / "database").mkdir()
        with self.assertRaisesRegex(ValueError, "exactly one original"):
            adopt_database(self.run, self.state, self.corpus, self.source)


if __name__ == "__main__":
    unittest.main()
