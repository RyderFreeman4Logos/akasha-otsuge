import errno
import json
import os
from pathlib import Path
import shutil
import signal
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

    def test_fast_worker_preserves_its_exit_without_inventing_an_executable(self):
        from spikes import measure
        with subprocess.Popen([sys.executable, "-c", "raise SystemExit(7)"]) as child:
            self.assertEqual(child.wait(), 7)
            event = measure.executable_event(child, self.group)
            self.assertEqual(event, {"event": "executable_unobserved", "pid": child.pid, "cgroup": str(self.group)})
            self.assertEqual(child.poll(), 7)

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

    def test_renamed_live_payload_cannot_be_retired_as_missing(self):
        from spikes import measure
        with scratch.allocate(self.receipt, self.group) as (payload, release):
            lease = self.root / "leases" / (payload.name + ".json")
            (payload / "data").write_text("still here")
            moved = payload.rename(self.base / "moved")
            with self.receipt.open("w") as samples:
                self.assertEqual(measure.record_exit(samples, release, 0, result=0), 1)
        terminal = json.loads(self.receipt.read_text().splitlines()[-1])
        self.assertEqual(terminal["native_code"], 0)
        self.assertFalse(terminal["scratch_cleanup"]["removed"])
        self.assertIn("linked", terminal["scratch_cleanup"]["reason"])
        with patch.object(scratch, "proc_stat", return_value=None):
            for apply in (False, True):
                row = self.check(payload, apply=apply)
                self.assertFalse(row.get("eligible", False))
                self.assertFalse(row["removed"])
                self.assertTrue(lease.exists())
        self.assertEqual((moved / "data").read_text(), "still here")

    def test_old_lease_without_removal_proof_still_retries_missing_payload(self):
        payload = self.abandoned()
        lease = self.root / "leases" / (payload.name + ".json")
        record = json.loads(lease.read_text())
        record.pop("unlinked")
        record["version"] = 1
        lease.write_text(json.dumps(record))
        (payload / "data").unlink()
        payload.rmdir()
        self.assertTrue(self.check(payload, apply=True)["removed"])
        self.assertFalse(lease.exists())

    def test_live_release_does_not_change_an_aliased_lease(self):
        with scratch.allocate(self.receipt, self.group) as (payload, release):
            lease = self.root / "leases" / (payload.name + ".json")
            original = lease.read_bytes()
            other = self.base / "retained"
            os.link(lease, other)
            result = release()
            self.assertFalse(result["removed"])
            self.assertIn("link", result["reason"])
            self.assertEqual(other.read_bytes(), original)
            self.assertTrue(payload.exists())

    def test_live_owner_can_confirm_a_directory_already_unlinked(self):
        with scratch.allocate(self.receipt, self.group) as (payload, release):
            payload.rmdir()
            self.assertTrue(release()["removed"])
        self.assertFalse(list((self.root / "leases").iterdir()))

    def test_removal_proof_failure_leaves_original_lease_without_xattrs(self):
        with patch.object(os, "setxattr", side_effect=OSError(errno.EOPNOTSUPP, "no user xattrs")), \
                scratch.allocate(self.receipt, self.group) as (payload, release):
            lease = self.root / "leases" / (payload.name + ".json")
            original = lease.read_bytes()
            with patch.object(os, "pwrite", side_effect=OSError(errno.ENOSPC, "proof failed")):
                row = release()
            self.assertTrue(row["payload_unlinked"])
            self.assertFalse(row["removed"])
            self.assertIn("proof failed", row["reason"])
            self.assertFalse(payload.exists())
        with patch.object(scratch, "proc_stat", return_value=None):
            self.assertFalse(self.check(payload, apply=True)["removed"])
        self.assertEqual(lease.read_bytes(), original)

    def test_changed_lease_header_blocks_deletion_before_removing_data(self):
        payload = self.abandoned()
        lease = self.root / "leases" / (payload.name + ".json")
        lease.write_text(json.dumps(json.loads(lease.read_text()), sort_keys=True))
        with patch.object(scratch, "guard_consumers", return_value=set()):
            row = self.check(payload, apply=True)
        self.assertIn("lease header", row["reason"])
        self.assertTrue((payload / "data").exists())
        self.assertTrue(lease.exists())

    def dedicated_group(self):
        files = {"cgroup.procs": str(os.getpid()), "memory.max": "4096",
                 "memory.swap.max": "0", "memory.high": "max", "io.stat": "", "memory.events": "",
                 "memory.current": "0", "memory.peak": "0"}
        read_text = Path.read_text

        def read(path, *args, **kwargs):
            if path == Path("/proc/self/cgroup"):
                return f"0::/{self.group.name}\n"
            if path.parent == self.group and path.name in files:
                return files[path.name]
            return read_text(path, *args, **kwargs)

        return patch.object(Path, "read_text", read)

    def test_runtime_scratch_reserve_stops_owned_worker_even_if_it_exits_zero(self):
        from spikes import measure
        floor = 30 * 1024**3
        minimum = floor + 4_000_000_000
        for name, final in (("short", floor - 1), ("unavailable", OSError("probe unavailable"))):
            receipt = self.base / (name + ".jsonl")
            with self.subTest(name=name), self.dedicated_group(), \
                    patch.dict(os.environ, AKASHA_MEASURE_SCRATCH_MIN_BYTES=str(minimum)), \
                    patch.object(sys, "argv", ["measure", str(receipt), "worker"]), \
                    patch.object(measure, "executable_event", return_value={"event": "executable"}), \
                    patch.object(measure, "available_bytes", side_effect=[minimum, floor, final]) as probe, \
                    patch.object(measure.time, "sleep", side_effect=[None, AssertionError("still writing")]), \
                    patch.object(measure.subprocess, "Popen") as spawn, \
                    patch.object(scratch, "live_members", return_value=[]), \
                    patch.object(scratch, "guard_consumers", return_value=set()):
                child = spawn.return_value
                child.poll.return_value = None
                child.wait.side_effect = lambda **kw: setattr(child.poll, "return_value", 0)
                with self.assertRaises(SystemExit) as stopped:
                    measure.main()
                self.assertEqual(stopped.exception.code, 1)
                child.terminate.assert_called_once()
                child.wait.assert_called_once_with(timeout=5)
                start, _, good, bad, outcome, exit_row = map(json.loads, receipt.read_text().splitlines())
                payload = Path(start["native_environment"]["TMPDIR"])
                self.assertEqual([c.args[0] for c in probe.call_args_list], [payload] * 3)
                self.assertEqual(good["scratch_available_bytes"], floor)
                self.assertEqual(bad.get("scratch_available_bytes"), floor - 1 if name == "short" else None)
                self.assertEqual(outcome["native_code"], 0)
                self.assertTrue(outcome["scratch_error"])
                self.assertEqual(exit_row["code"], 1)
                self.assertTrue(exit_row["scratch_cleanup"]["removed"])
                self.assertFalse(payload.exists())

    def test_service_stop_records_failure_and_releases_scratch_without_xattrs(self):
        from spikes import measure
        previous = signal.getsignal(signal.SIGTERM)

        def request_stop(*_):
            handler = signal.getsignal(signal.SIGTERM)
            self.assertIsNot(handler, previous)
            handler(signal.SIGTERM, None)
            return 1

        for stage in ("startup", "running"):
            receipt = self.base / (stage + ".jsonl")
            with self.subTest(stage=stage), self.dedicated_group(), \
                    patch.dict(os.environ, AKASHA_MEASURE_SCRATCH_MIN_BYTES="1"), \
                    patch.object(sys, "argv", ["measure", str(receipt), "worker"]), \
                    patch.object(os, "setxattr", side_effect=OSError(errno.EOPNOTSUPP, "no xattrs")), \
                    patch.object(measure, "available_bytes", side_effect=[1, 1] if stage == "running" else request_stop), \
                    patch.object(measure, "executable_event", return_value={"event": "executable"}), \
                    patch.object(measure.time, "sleep", side_effect=request_stop), \
                    patch.object(measure.subprocess, "Popen") as spawn, \
                    patch.object(scratch, "live_members", return_value=[]), \
                    patch.object(scratch, "guard_consumers", return_value=set()):
                child = spawn.return_value
                child.poll.return_value = None
                child.wait.side_effect = lambda **kw: setattr(child.poll, "return_value", 0)
                with self.assertRaises(SystemExit) as stopped:
                    measure.main()
                self.assertIs(signal.getsignal(signal.SIGTERM), previous)
                self.assertEqual(stopped.exception.code, 1)
                if stage == "startup":
                    spawn.assert_not_called()
                else:
                    child.terminate.assert_called_once()
                    child.wait.assert_called_once_with(timeout=5)
                rows = list(map(json.loads, receipt.read_text().splitlines()))
                self.assertEqual(rows[-2]["event"], "native_exit")
                self.assertEqual(rows[-2]["native_code"], None if stage == "startup" else 0)
                self.assertEqual(rows[-2]["observer_error"], "SIGTERM")
                self.assertTrue(rows[-1]["scratch_cleanup"]["removed"])
                self.assertFalse(Path(rows[0]["native_environment"]["TMPDIR"]).exists())
                self.assertFalse(any((self.root / "leases").iterdir()))

    def test_failed_observation_reaps_worker_and_records_failure_before_cleanup(self):
        from spikes import measure
        for stage in ("executable_event", "memory"):
            receipt = self.base / (stage + ".jsonl")
            with self.subTest(stage=stage), self.dedicated_group(), \
                    patch.dict(os.environ, AKASHA_MEASURE_SCRATCH_MIN_BYTES="0"), \
                    patch.object(sys, "argv", ["measure", str(receipt), "worker"]), \
                    patch.object(measure, "executable_event", return_value={"event": "executable"}), \
                    patch.object(measure, stage, side_effect=PermissionError("sample unavailable")), \
                    patch.object(measure.subprocess, "Popen") as spawn, \
                    patch.object(scratch, "live_members", return_value=[]), \
                    patch.object(scratch, "guard_consumers", return_value=set()), \
                    patch.object(scratch, "finish", wraps=scratch.finish) as finish:
                child = spawn.return_value
                child.poll.return_value = None

                def terminate():
                    payload = Path(spawn.call_args.kwargs["env"]["TMPDIR"])
                    (payload / "data").write_text("worker scratch")
                    child.poll.return_value = 0

                child.terminate.side_effect = terminate
                with self.assertRaisesRegex(PermissionError, "sample unavailable"):
                    measure.main()
                child.terminate.assert_called_once()
                child.wait.assert_called_once_with(timeout=5)
                finish.assert_called_once()
                rows = list(map(json.loads, receipt.read_text().splitlines()))
                payload = Path(rows[0]["native_environment"]["TMPDIR"])
                self.assertEqual([line["event"] for line in rows[-2:]], ["native_exit", "exit"])
                self.assertEqual(rows[-2]["native_code"], 0)
                self.assertEqual(rows[-2]["observer_error"], "sample unavailable")
                self.assertEqual(rows[-1]["code"], 1)
                self.assertTrue(rows[-1]["scratch_cleanup"]["removed"])
                self.assertFalse(payload.exists())
                self.assertFalse(any((self.root / "leases").iterdir()))

    def test_preflight_surfaces_failed_cleanup_without_creating_receipt(self):
        from spikes import measure
        receipt = self.base / "denied.jsonl"
        with patch.dict(os.environ, AKASHA_MEASURE_SCRATCH_MIN_BYTES="1"), \
                self.dedicated_group(), patch.object(measure, "available_bytes", return_value=0), \
                patch.object(sys, "argv", ["measure", str(receipt), "false"]), \
                patch.object(scratch, "finish", return_value=dict(removed=False, reason="busy")) as finish, \
                patch.object(measure.subprocess, "Popen") as spawn:
            with self.assertRaisesRegex(ValueError, "planned native scratch") as raised:
                measure.main()
        finish.assert_called_once()
        spawn.assert_not_called()
        self.assertFalse(receipt.exists())
        payload, = self.root.glob("native-scratch-*")
        self.assertIn(str(payload), raised.exception.__notes__[0])
        self.assertIn("busy", raised.exception.__notes__[0])

    def test_missing_payload_retry_must_persist_removal_before_forgetting_lease(self):
        payload = self.abandoned()
        registry = self.root / "leases"
        lease = registry / (payload.name + ".json")
        if json.loads(lease.read_text())["registration"] is None:
            self.skipTest("deferred cleanup requires user xattrs")
        fsync = os.fsync

        def fail_root_sync(fd):
            if scratch.identity(fd) == scratch.identity(self.root):
                raise OSError(errno.EIO, "sync failed")
            fsync(fd)

        with patch.object(scratch, "guard_consumers", return_value=set()), patch.object(os, "fsync", fail_root_sync):
            for _ in range(2):
                row = self.check(payload, apply=True)
                self.assertFalse(row["removed"])
                self.assertTrue(row["payload_unlinked"])
                self.assertIn("sync failed", row["reason"])
                self.assertFalse(payload.exists())
                self.assertTrue(lease.exists())
        synced = []

        def sync(fd):
            synced.append((scratch.identity(fd), lease.exists()))
            fsync(fd)

        with patch.object(os, "fsync", sync):
            self.assertFalse(self.check(payload)["removed"])
            self.assertEqual(synced, [])
            self.assertTrue(self.check(payload, apply=True)["removed"])
        self.assertEqual(synced, [(scratch.identity(self.root), True), (scratch.identity(registry), False)])

    def test_failed_outcome_sync_preserves_scratch_for_deferred_collection(self):
        from spikes import measure
        with self.assertRaisesRegex(OSError, "sync failed"):
            with scratch.allocate(self.receipt, self.group) as (payload, release):
                lease = self.root / "leases" / (payload.name + ".json")
                if json.loads(lease.read_text())["registration"] is None:
                    self.skipTest("deferred cleanup requires user xattrs")
                with self.receipt.open("w") as samples, \
                        patch.object(os, "fsync", side_effect=OSError(errno.EIO, "sync failed")):
                    measure.record_exit(samples, release, 0, result=7)
        self.assertTrue(payload.exists())
        self.assertTrue(lease.exists())
        self.assertEqual(json.loads(self.receipt.read_text())["event"], "native_exit")

    def test_failed_registry_sync_keeps_worker_status_and_reports_uncertain_lease(self):
        from spikes import measure
        fsync = os.fsync
        with scratch.allocate(self.receipt, self.group) as (payload, release):
            registry = scratch.identity(self.root / "leases")

            def sync(fd):
                if scratch.identity(fd) == registry:
                    raise OSError(errno.EIO, "registry sync failed")
                fsync(fd)

            with self.receipt.open("w") as samples, patch.object(os, "fsync", sync):
                self.assertEqual(measure.record_exit(samples, release, 0, result=7), 7)
        self.assertFalse(payload.exists())
        outcome, terminal = map(json.loads, self.receipt.read_text().splitlines())
        self.assertEqual(outcome["native_code"], terminal["code"])
        cleanup = terminal["scratch_cleanup"]
        self.assertTrue(cleanup["removed"])
        self.assertFalse(cleanup["lease_retirement_confirmed"])
        self.assertIn("registry sync failed", cleanup["reason"])

    def test_failed_final_append_keeps_only_the_native_outcome(self):
        from spikes import measure
        with self.assertRaisesRegex(OSError, "final write failed"):
            with scratch.allocate(self.receipt, self.group) as (payload, release), self.receipt.open("w") as samples:
                write = samples.write

                def append(line):
                    if json.loads(line)["event"] == "exit":
                        raise OSError(errno.ENOSPC, "final write failed")
                    return write(line)

                with patch.object(samples, "write", append):
                    measure.record_exit(samples, release, 0, result=0)
        self.assertFalse(payload.exists())
        self.assertEqual(json.loads(self.receipt.read_text())["event"], "native_exit")


    def test_persistent_identity_ignores_volatile_device_number(self):
        with self.receipt.open() as file:
            before = scratch.identity(file.fileno())
            changed = SimpleNamespace(st_dev=987654321, st_ino=before[1])
            with patch.object(scratch.os, "fstat", return_value=changed):
                self.assertEqual(scratch.identity(file.fileno()), before)

    def test_failed_registration_leaves_substituted_directory_and_lease_alone(self):
        def replace(*args):
            [payload] = self.root.glob("native-scratch-*")
            lease = self.root / "leases" / (payload.name + ".json")
            if swap_directory:
                payload.rename(self.base / "original")
                payload.mkdir(mode=0o700)
            lease.rename(self.base / f"original-{swap_directory}.json")
            lease.write_text("keep")
            raise OSError(errno.ENOSPC, "registration failed")

        for swap_directory in (False, True):
            with self.subTest(directory=swap_directory), patch.object(os, "setxattr", side_effect=replace):
                with self.assertRaisesRegex(OSError, "registration failed") as raised:
                    with scratch.allocate(self.receipt, self.group):
                        self.fail("registration must fail before work starts")
                self.assertEqual(raised.exception.errno, errno.ENOSPC)
                self.assertIn("rollback incomplete", raised.exception.__notes__[0])
                self.assertEqual(len(list(self.root.glob("native-scratch-*"))), int(swap_directory))
                leases = list((self.root / "leases").iterdir())
                self.assertEqual([p.read_text() for p in leases], ["keep"] * (1 + int(swap_directory)))

    def test_preflight_sees_files_created_after_the_directory_was_pinned(self):
        self.root.mkdir()
        fd = os.open(self.root, scratch.DIRECTORY)
        self.addCleanup(os.close, fd)
        sibling = self.root / "first"
        sibling.touch()
        busy = self.root / "busy"
        busy.touch()
        with self.assertRaisesRegex(ValueError, "open, mapped or locked"):
            scratch.tree(fd, scratch.active_mount(fd), os.fstat(fd).st_dev, {busy.stat().st_ino}, False)
        self.assertTrue(sibling.exists())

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
            with self.assertRaisesRegex(OSError, "observer failed"):
                with scratch.allocate(self.receipt, self.group) as (payload, _):
                    raise OSError("observer failed")
            self.assertFalse(payload.exists())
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

    def test_visible_btrfs_locks_and_maps_protect_files_with_closed_or_hidden_fds(self):
        dev = self.base.stat().st_dev
        minor = 26 if dev != os.makedev(0, 26) else 27
        mount = scratch.Mount("1", f"0:{minor}", Path("/"), Path("/"), "btrfs", "")
        proc = Path("/proc") / str(os.getpid())
        locks = (f"1: FLOCK ADVISORY WRITE 123 00:{minor:02x}:101 0 EOF\n"
                 f"2: POSIX ADVISORY READ 456 {os.major(dev):x}:{os.minor(dev):x}:102 0 EOF\n"
                 f"3: FLOCK ADVISORY WRITE 789 {os.major(dev) + 1:x}:{minor:02x}:103 0 EOF\n")
        maps = (f"1000-2000 r--p 00000000 00:{minor:02x} 201 /sample one\n"
                f"2000-3000 r--p 00000000 {os.major(dev):x}:{os.minor(dev):x} 202 /sample two\n"
                f"3000-4000 r--p 00000000 {os.major(dev) + 1:x}:{minor:02x} 203 /other\n").encode()
        read_text = Path.read_text

        def read(path, **kwargs):
            return locks if path == Path("/proc/locks") else read_text(path, **kwargs)

        with patch.object(Path, "read_text", read), patch.object(Path, "glob", return_value=[proc]), \
                patch.object(scratch, "mountinfo", return_value=[]), patch.object(Path, "read_bytes", return_value=maps) as table, \
                patch.object(scratch, "descriptor_inodes", return_value=[]) as descriptors:
            for error in (None, PermissionError):
                descriptors.side_effect = error
                self.assertEqual(scratch.guard_consumers(self.base, mount, deferred=False), {101, 102, 201, 202})
                other = mount._replace(fstype="ext4")
                self.assertEqual(scratch.guard_consumers(self.base, other, deferred=False), {102, 202})
            table.side_effect = PermissionError
            descriptors.side_effect = None
            descriptors.return_value = [301]
            self.assertEqual(scratch.guard_consumers(self.base, mount, deferred=False), {101, 102, 301})
            with self.assertRaisesRegex(ValueError, "cannot inspect process mappings"):
                scratch.guard_consumers(self.base, mount, deferred=True)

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
