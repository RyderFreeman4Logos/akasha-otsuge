import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from scripts import cleanup_scratch as scratch

REPO = Path(__file__).resolve().parents[1]
COLLECT = REPO / "scripts/cleanup_scratch.py"


class ManagedScratch(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.base = Path(fixture.name)
        self.receipt = self.base / "samples.jsonl"
        self.receipt.write_text("durable")
        self.root = self.base / "managed"
        self.group = scratch.GROUPS / ("missing-" + self.base.name)
        env = patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(self.root), AKASHA_SCRATCH_TTL_SECONDS="0")
        env.start()
        self.addCleanup(env.stop)

    def abandoned(self):
        child = """
from scripts.cleanup_scratch import allocate
import os, sys
from pathlib import Path
with allocate(Path(sys.argv[1]), Path(sys.argv[2])) as (payload, release):
    (payload/'data').write_text('native scratch')
    print(payload, flush=True)
    os._exit(7)
"""
        result = subprocess.run([sys.executable, "-c", child, str(self.receipt), str(self.group)],
                                cwd=REPO, text=True, capture_output=True)
        self.assertEqual(result.returncode, 7, result.stderr)
        return Path(result.stdout.strip())

    def check(self, payload, apply=False):
        rows = list(scratch.collect(self.root, apply))
        return next(row for row in rows if row["path"] == str(payload))

    def test_launch_arguments_pin_the_configured_root_and_helper(self):
        from spikes.helix.run_case import digest, observer_identity, scratch_environment
        observer = REPO / "spikes/measure.py"
        args = scratch_environment()
        self.assertIn("--setenv=AKASHA_SCRATCH_ROOT=" + str(self.root), args)
        self.assertIn("--setenv=AKASHA_SCRATCH_TTL_SECONDS=0", args)
        self.assertEqual(observer_identity(observer)["scratch_manager_sha256"], digest(COLLECT))
        self.assertEqual(observer_identity(observer)["scratch_environment"], args)

    def test_lease_excludes_collection_during_run(self):
        with scratch.allocate(self.receipt, self.group) as (payload, release):
            self.assertEqual(self.check(payload, apply=True)["reason"], "lease locked")
        self.assertFalse(payload.exists())

    def test_crash_dry_run_expiry_and_unregistered_data(self):
        payload = self.abandoned()
        outside = self.root / "keep"
        outside.write_text("archive")
        (payload / "link").symlink_to(outside)
        lease = self.root / "leases" / (payload.name + ".json")
        record = json.loads(lease.read_text())
        self.assertEqual(record["receipt"], str(self.receipt))
        with patch.object(scratch.time, "time", return_value=record["expires"] - 1):
            self.assertIn("not expired", self.check(payload, apply=True)["reason"])
        # Process visibility is checked separately. This fixture does not require
        # access to other same-user services in the test runner's PID namespace.
        with patch.object(scratch, "guard_consumers"):
            row = self.check(payload)
            self.assertTrue(row["eligible"])
            self.assertFalse(row["removed"])
            self.assertTrue(lease.exists())
            self.assertTrue(self.check(payload, apply=True)["removed"])
        self.assertFalse(payload.exists())
        self.assertFalse(lease.exists())
        self.assertEqual(list(scratch.collect(self.root, True)), [
            dict(path=str(outside), removed=False, reason="unregistered")])
        self.assertEqual(outside.read_text(), "archive")
        self.assertEqual(self.receipt.read_text(), "durable")

    def test_replaced_payload_and_unknown_lease_are_retained(self):
        payload = self.abandoned()
        payload.rename(self.root / "original")
        payload.symlink_to(self.base, target_is_directory=True)
        self.assertIn("identity changed", self.check(payload, apply=True)["reason"])
        self.assertTrue(self.receipt.exists())
        bad = self.root / "leases" / ("native-scratch-" + "f"*32 + ".json")
        bad.symlink_to(self.receipt)
        self.assertTrue(any(row["path"] == str(bad) and not row["removed"]
                            for row in scratch.collect(self.root, True)))
        alias = self.base / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(ValueError):
            list(scratch.collect(alias, True))

    def test_unknown_process_visibility_retains_payload(self):
        payload = self.abandoned()
        with patch.object(scratch, "guard_consumers", side_effect=PermissionError("hidden /proc/123/fd")):
            self.assertIn("hidden /proc/123/fd", self.check(payload, apply=True)["reason"])
        self.assertTrue((payload / "data").exists())

    def test_nested_btrfs_subvolume_retains_whole_payload(self):
        if not shutil.which("btrfs"):
            self.skipTest("btrfs utility unavailable")
        payload = self.abandoned()
        subvol = payload / "snapshot"
        probe = subprocess.run(["btrfs", "subvolume", "create", subvol], capture_output=True)
        if probe.returncode:
            self.skipTest("scratch test filesystem cannot create a Btrfs subvolume")
        try:
            (subvol / "keep").write_text("pinned")
            with patch.object(scratch, "guard_consumers"):
                row = self.check(payload, apply=True)
                self.assertIn("subvolume", row["reason"])
            self.assertTrue((payload / "data").exists())
            self.assertEqual((subvol / "keep").read_text(), "pinned")
        finally:
            (subvol / "keep").unlink()
            subvol.rmdir()  # Linux permits rmdir on an empty owned Btrfs subvolume.

    def test_bind_mounts_open_descriptor_and_crash_recovery(self):
        if os.environ.get("AKASHA_TEST_PRIVATE_PID_NAMESPACE") != "1":
            probe = subprocess.run(["unshare", "-Urmpf", "--mount-proc", "true"], capture_output=True)
            if probe.returncode:
                self.skipTest("user mount/PID namespace unavailable")
            env = dict(os.environ, AKASHA_TEST_PRIVATE_PID_NAMESPACE="1")
            subprocess.run(["unshare", "-Urmpf", "--mount-proc", sys.executable, "-Bm", "unittest", "scripts.test_managed_scratch.ManagedScratch." + self._testMethodName],
                           env=env, cwd=REPO, check=True)
            return
        payload = self.abandoned()
        with (payload / "data").open():
            self.assertIn("open by PID", self.check(payload, apply=True)["reason"])
        external = self.base / "external"
        external.mkdir()
        (external / "keep").write_text("retain")
        nested = payload / "mounted"
        nested.mkdir()
        for source, target in [(external, nested), (payload, external)]:
            subprocess.run(["mount", "--bind", source, target], check=True)
            try:
                self.assertIn("mounted scratch", self.check(payload, apply=True)["reason"])
            finally:
                subprocess.run(["umount", target], check=True)
        self.assertEqual((external / "keep").read_text(), "retain")
        dry = subprocess.check_output([sys.executable, COLLECT, "--root", self.root], text=True)
        self.assertTrue(json.loads(dry)["eligible"])
        applied = subprocess.check_output([sys.executable, COLLECT, "--root", self.root, "--apply"], text=True)
        self.assertTrue(json.loads(applied)["removed"])
        self.assertFalse(payload.exists())
        self.assertEqual(self.receipt.read_text(), "durable")
