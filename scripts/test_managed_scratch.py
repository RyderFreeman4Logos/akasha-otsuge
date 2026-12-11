import errno
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from scripts import cleanup_scratch as scratch

REPO = Path(__file__).resolve().parents[1]
COLLECT = REPO / "scripts/cleanup_scratch.py"


class ManagedScratch(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.base = Path(fixture.name).resolve()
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
        self.assertEqual(observer_identity(observer)["space_probe_sha256"], digest(REPO / "spikes/data/scratch_space.py"))
        self.assertEqual(observer_identity(observer)["scratch_environment"], args)
        self.assertEqual(scratch_environment(16), args + ["--setenv=AKASHA_MEASURE_SCRATCH_MIN_BYTES=16"])

    def test_configured_scratch_quota_checked_before_receipt_and_worker(self):
        from spikes import measure
        receipt = self.base / "new-receipt.jsonl"
        group_files = {"cgroup.procs": str(os.getpid()), "memory.max": "4096", "memory.swap.max": "0",
                       "memory.high": "max"}
        read_text = Path.read_text

        def quota(path):
            self.assertEqual(path.parent, self.root)
            return 15

        def read(path, *args, **kwargs):
            if path.is_relative_to(Path("/sys/fs/cgroup")) and path.name in group_files:
                return group_files[path.name]
            return read_text(path, *args, **kwargs)

        with patch.dict(os.environ, AKASHA_SPIKE_DISK_RESERVE_BYTES="80", AKASHA_MEASURE_SCRATCH_MIN_BYTES="16"), \
                patch.object(Path, "read_text", read), patch.object(sys, "argv", ["measure", str(receipt), "false"]), \
                patch.object(measure, "available_bytes", side_effect=quota) as capacity, \
                patch.object(measure.subprocess, "Popen") as spawn:
            with self.assertRaisesRegex(ValueError, "planned native scratch"):
                measure.main()
        capacity.assert_called_once()
        spawn.assert_not_called()
        self.assertFalse(receipt.exists())

    def test_full_disk_registering_rolls_back_before_the_worker_starts(self):
        with patch.object(scratch.os, "fsync", side_effect=OSError(errno.ENOSPC, "storage full")):
            with self.assertRaises(OSError):
                with scratch.allocate(self.receipt, self.group):
                    self.fail("worker admitted without a durable lease")
        self.assertEqual(list(self.root.iterdir()), [self.root / "leases"])
        self.assertEqual(list((self.root / "leases").iterdir()), [])
        self.assertEqual(self.receipt.read_text(), "durable")

    def test_retained_exit_is_not_retried_after_recording_the_result(self):
        with patch.object(scratch, "finish", return_value={"removed": False}) as finish:
            with scratch.allocate(self.receipt, self.group) as (payload, release):
                self.assertFalse(release()["removed"])
            self.assertTrue(payload.exists())
            finish.assert_called_once()

    def test_persistent_identity_ignores_volatile_device_number(self):
        with self.receipt.open() as file:
            before = scratch.identity(file.fileno())
            changed = SimpleNamespace(st_dev=987654321, st_ino=before[1])
            with patch.object(scratch.os, "fstat", return_value=changed):
                self.assertEqual(scratch.identity(file.fileno()), before)

    def test_ordinary_inode_256_on_another_filesystem_is_allowed(self):
        fd = os.open(self.base, scratch.DIRECTORY)
        try:
            mount = scratch.active_mount(fd)._replace(fstype="ext4")
            device = os.fstat(fd).st_dev
            updated = SimpleNamespace(st_ino=256, st_dev=device)
            with patch.object(os, "fstat", return_value=updated):
                scratch.tree(fd, mount, device, set(), False)
        finally:
            os.close(fd)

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
        with patch.object(scratch, "guard_consumers", return_value=set()):
            row = self.check(payload)
            recoverable = record["registration"] is not None
            self.assertEqual(row.get("eligible", False), recoverable)
            self.assertFalse(row["removed"])
            self.assertTrue(lease.exists())
            applied = self.check(payload, apply=True)
            self.assertEqual(applied["removed"], recoverable)
            if not recoverable:
                self.assertIn("without its owner", applied["reason"])
        self.assertEqual(payload.exists(), not recoverable)
        self.assertEqual(lease.exists(), not recoverable)
        self.assertEqual(self.check(outside, apply=True),
                         dict(path=str(outside), removed=False, reason="unregistered"))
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

    def test_an_unregistered_replacement_survives_inode_reuse(self):
        payload = self.abandoned()
        lease = self.root / "leases" / (payload.name + ".json")
        if json.loads(lease.read_text())["registration"] is None:
            self.skipTest("inode reuse test requires a persistent registration marker")
        old_id = scratch.identity(payload)
        (payload / "data").unlink()
        payload.rmdir()
        payload.mkdir(mode=0o700)
        keep = payload / "keep"
        keep.write_text("outside the old run")
        replacement_id = scratch.identity(payload)
        real_identity = scratch.identity

        def recycled(ref, **kwargs):
            actual = real_identity(ref, **kwargs)
            return old_id if actual == replacement_id else actual

        with patch.object(scratch, "identity", recycled), patch.object(scratch, "guard_consumers", return_value=set()):
            self.assertFalse(self.check(payload, apply=True)["removed"])
        self.assertEqual(keep.read_text(), "outside the old run")

    def test_registered_directory_with_changed_marker_is_retained(self):
        with scratch.allocate(self.receipt, self.group) as (payload, release):
            lease = self.root / "leases" / (payload.name + ".json")
            if json.loads(lease.read_text())["registration"] is None:
                self.skipTest("filesystem does not support user xattrs")
            os.setxattr(payload, scratch.REGISTRATION, b"unregistered")
            with patch.object(scratch, "guard_consumers", return_value=set()):
                self.assertIn("marker changed", release()["reason"])
        self.assertTrue(payload.exists())
        self.assertTrue(lease.exists())

    def test_filesystem_without_user_xattrs_allows_only_live_owner_cleanup(self):
        with patch.object(os, "setxattr", side_effect=OSError(errno.EOPNOTSUPP, "no user xattrs")):
            with scratch.allocate(self.receipt, self.group) as (payload, release):
                lease = self.root / "leases" / (payload.name + ".json")
                self.assertIsNone(json.loads(lease.read_text())["registration"])
                self.assertTrue(release()["removed"])
        payload = self.abandoned()
        lease = self.root / "leases" / (payload.name + ".json")
        record = json.loads(lease.read_text())
        record["registration"] = None
        lease.write_text(json.dumps(record))
        with patch.object(scratch, "guard_consumers", return_value=set()):
            self.assertIn("without its owner", self.check(payload, apply=True)["reason"])
        self.assertTrue((payload / "data").exists())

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
            with patch.object(scratch, "guard_consumers", return_value=set()):
                row = self.check(payload, apply=True)
                self.assertRegex(row["reason"], "subvolume|mounted scratch entry")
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
        lease = self.root / "leases" / (payload.name + ".json")
        recoverable = json.loads(lease.read_text())["registration"] is not None
        open_reason = "open, mapped or locked" if recoverable else "without its owner"
        with (payload / "data").open():
            self.assertIn(open_reason, self.check(payload, apply=True)["reason"])
        external = self.base / "external"
        external.mkdir()
        (external / "keep").write_text("retain")
        nested = payload / "mounted"
        nested.mkdir()
        for source, target in [(external, nested), (payload, external), (self.root, external)]:
            subprocess.run(["mount", "--bind", source, target], check=True)
            try:
                self.assertIn("mounted scratch", self.check(payload, apply=True)["reason"])
            finally:
                subprocess.run(["umount", target], check=True)
        subprocess.run(["mount", "--bind", self.base, external], check=True)
        try:
            alias = external / self.root.name / payload.name / "data"
            with alias.open():
                self.assertIn(open_reason, self.check(payload, apply=True)["reason"])
        finally:
            subprocess.run(["umount", external], check=True)

        # Both tmpfs instances share the same mountpoint name. The topmost
        # mount's kernel ID must determine the source of the external bind.
        stacked = self.base / "stacked"
        stacked.mkdir()
        for _ in range(2):
            subprocess.run(["mount", "-t", "tmpfs", "tmpfs", stacked], check=True)
        try:
            stacked_root = stacked / "managed"
            with patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(stacked_root)):
                candidate = self.abandoned()
            subprocess.run(["mount", "--bind", candidate, external], check=True)
            try:
                row, = list(scratch.collect(stacked_root, apply=True))
                self.assertIn("mounted scratch", row["reason"])
                self.assertTrue((candidate / "data").exists())
            finally:
                subprocess.run(["umount", external], check=True)
        finally:
            subprocess.run(["umount", stacked], check=True)
            subprocess.run(["umount", stacked], check=True)
        self.assertEqual((external / "keep").read_text(), "retain")
        dry = subprocess.check_output([sys.executable, COLLECT, "--root", self.root], text=True)
        self.assertEqual(json.loads(dry).get("eligible", False), recoverable)
        applied = subprocess.check_output([sys.executable, COLLECT, "--root", self.root, "--apply"], text=True)
        row = json.loads(applied)
        self.assertEqual(row["removed"], recoverable)
        self.assertEqual(payload.exists(), not recoverable)
        if not recoverable:
            self.assertIn("without its owner", row["reason"])
            self.assertEqual((payload / "data").read_text(), "native scratch")
        self.assertEqual(self.receipt.read_text(), "durable")
