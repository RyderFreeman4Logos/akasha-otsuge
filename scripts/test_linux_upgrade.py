import errno
import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import check_daemon_command as daemon
import check_linux_rehearsal as rehearsal
from check_linux_upgrade import running

spec = importlib.util.spec_from_file_location("linux_upgrade", Path(__file__).with_name("linux-upgrade.py"))
upgrade = importlib.util.module_from_spec(spec)
spec.loader.exec_module(upgrade)


class UpgradeFixtureTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve() / "u26-test"
        self.base = [str(self.root / "app"), "--config", str(self.root / "config")]
        self.socket = self.root / "service.sock"

    def test_rehearsal_timeout_removes_unpacked_files_and_keeps_receipts(self):
        base = self.root.parent
        archive = base / "release.tar.gz"
        archive.touch()
        (base / "release.tar.gz.sha256").write_text(f"digest  {archive.name}\n")
        pi = base / "node_modules/.bin/pi"
        pi.parent.mkdir(parents=True)
        pi.touch()
        argv = ["rehearsal", "--archive", str(archive), "--pi-install", str(base),
                "--node", str(pi), "--output-directory", str(self.root),
                "--commit", "rev", "--sha256", "digest"]

        def timeout(cmd, **kwargs):
            scratch = self.root / Path(cmd[cmd.index("--scratch") + 1]).relative_to("/case")
            unpacked = scratch / "rc-interrupted"
            unpacked.mkdir()
            (unpacked / "binary").touch()
            (self.root / "result.json").write_text("{}")
            (self.root / "result.bundle").touch()
            raise subprocess.TimeoutExpired(cmd, kwargs["timeout"])

        self.addCleanup(os.umask, os.umask(0o077))
        with patch("sys.argv", argv), patch.object(subprocess, "run", timeout):
            with self.assertRaises(subprocess.TimeoutExpired):
                rehearsal.main()
        self.assertEqual(sorted(p.name for p in self.root.iterdir()), ["result.bundle", "result.json"])

    def test_start_timeout_still_collects_detached_daemon(self):
        start = Mock(side_effect=subprocess.TimeoutExpired("start", 1))
        with patch.object(daemon, "finish_daemons") as finish, self.assertRaises(subprocess.TimeoutExpired):
            with daemon.installed_fixture(self.root) as (root, daemons):
                self.assertEqual(root.stat().st_mode & 0o777, 0o700)
                with running(daemons, self.base, start, self.socket):
                    self.fail("unexpected start")
        finish.assert_called_once_with(self.base, None, None)
        self.assertFalse(self.root.exists())

    def test_successful_helper_must_stop_the_daemon_itself(self):
        def respond(_, action):
            if action == "stop":
                self.socket.unlink()
                return {"state": "draining"}
            return {"pid": os.getpid()}
        cli = Mock(side_effect=respond)
        self.root.mkdir()
        self.socket.touch()
        with patch("os.path.samefile", return_value=True), patch("select.poll") as poll, \
                self.assertRaisesRegex(RuntimeError, "did not close storage"):
            poll.return_value.poll.side_effect = lambda _: not self.socket.exists()
            with running([], self.base, cli, self.socket, helper_stops=True):
                pass
        cli.assert_called_once_with("daemon", "start")

    def test_moved_package_is_kept_if_a_user_is_still_reading_it(self):
        with self.assertRaisesRegex(RuntimeError, "open, mapped or locked"):
            with daemon.installed_fixture(self.root) as (root, _):
                package = root / "package"
                package.mkdir()
                self.enterContext((package / "license").open("w"))
                moved = package.rename(root / "offline-package")
        self.assertTrue((moved / "license").is_file())

    def test_missing_socket_does_not_confirm_process_exit(self):
        pid = os.getpid()
        cli = Mock(return_value={"pid": pid})
        with patch("os.path.samefile", return_value=True), patch("select.poll") as poll, \
                patch.object(daemon, "owned_daemons", return_value=[]), self.assertRaisesRegex(
                    RuntimeError, "did not close storage") as caught:
            poll.return_value.poll.return_value = []
            with daemon.installed_fixture(self.root) as (_, daemons):
                with running(daemons, self.base, cli, self.socket, helper_stops=True):
                    (self.root / "data").write_text("keep")
        self.assertIn("still running", caught.exception.__notes__[0])
        self.assertTrue((self.root / "data").exists())


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.backup = self.root / "backup"
        self.store = self.root / "live"
        (self.store / "authority/kv").mkdir(parents=True)
        (self.store / "authority/kv/LOCK").touch()
        (self.store / "data").write_text("original")
        self.args = SimpleNamespace(app=self.root / "bin/app", candidate=self.root / "candidate",
                                    config=self.root / "config", profile=None)
        self.args.app.parent.mkdir()
        self.args.app.write_text("old")
        self.args.candidate.write_text("new")
        self.args.config.write_text("settings")
        paths = dict(data_dir=str(self.store), socket_path=str(self.root / "socket"))
        live = dict(selected_profile=None, config=dict(paths=paths), pid=os.getpid())
        self.enterContext(patch.object(subprocess, "run"))
        self.enterContext(patch.object(upgrade, "cli", return_value=live))
        self.enterContext(patch.object(Path, "samefile", return_value=True))
        self.enterContext(patch.object(upgrade, "daemon_config", return_value=self.args.config))
        self.stop = self.enterContext(patch.object(upgrade, "stop"))
        self.enterContext(patch.object(upgrade, "copy_store", shutil.copytree))

    def contents(self):
        return {p.relative_to(self.root): p.read_bytes() if p.is_file() else None
                for p in self.root.rglob("*")}

    def assert_snapshot(self):
        saved = json.loads((self.backup / "snapshot.json").read_text())
        self.assertEqual(saved, dict(app=str(self.args.app), config=str(self.args.config),
                                     store=str(self.store), socket=str(self.root / "socket"),
                                     config_present=True, profile=None))
        self.assertEqual((self.backup / "binary").read_text(), "old")
        self.assertEqual((self.backup / "config").read_text(), "settings")
        self.assertEqual((self.backup / "store/data").read_text(), "original")
        self.assertTrue((self.backup / "store/authority/kv/LOCK").is_file())

    def assert_retry_after(self, failure):
        before = self.contents()
        with failure, self.assertRaises(OSError) as caught:
            upgrade.upgrade(self.args, self.backup)
        self.assertEqual(caught.exception.errno, errno.ENOSPC)
        self.assertEqual(self.contents(), before)
        upgrade.upgrade(self.args, self.backup)
        self.assert_snapshot()
        self.assertEqual(self.args.app.read_text(), "new")

    def test_partial_store_copy_is_removed_before_retry(self):
        def partial(source, target):
            self.assertEqual(source, self.store)
            target.mkdir()
            (target / "data").write_text("partial")
            raise OSError(errno.ENOSPC, "no space")

        self.assert_retry_after(patch.object(upgrade, "copy_store", partial))

    def test_failed_manifest_write_removes_staged_store_before_retry(self):
        write = Path.write_text

        def interrupted(path, text, *args, **kwargs):
            if path.name == "snapshot.json":
                write(path, "{")
                raise OSError(errno.ENOSPC, "no space")
            return write(path, text, *args, **kwargs)

        self.assert_retry_after(patch.object(Path, "write_text", interrupted))

    def test_upgrade_rechecks_install_space_after_copy_before_publication(self):
        def copy(source, target):
            shutil.copytree(source, target)
            space.side_effect = lambda path: (8 << 20) + 1 if path == self.args.app.parent else 64 << 20

        before = self.contents()
        with patch.object(upgrade, "available_bytes", return_value=64 << 20) as space, \
                patch.object(upgrade, "copy_store", copy), self.assertRaisesRegex(SystemExit, "Not enough space"):
            upgrade.upgrade(self.args, self.backup)
        self.assertFalse(self.backup.exists())
        self.assertEqual(self.contents(), before)
        upgrade.upgrade(self.args, self.backup)
        self.assert_snapshot()

    def test_space_lost_after_publication_keeps_complete_snapshot(self):
        def free(path):
            return (8 << 20) + 1 if path == self.args.app.parent and self.backup.exists() else 64 << 20

        with patch.object(upgrade, "available_bytes", side_effect=free), \
                self.assertRaisesRegex(SystemExit, "Not enough space"):
            upgrade.upgrade(self.args, self.backup)
        self.assert_snapshot()
        self.assertEqual(self.args.app.read_text(), "old")

    def test_install_failure_keeps_complete_snapshot(self):
        with patch.object(upgrade, "install", side_effect=OSError("interrupted")), \
                self.assertRaisesRegex(OSError, "interrupted"):
            upgrade.upgrade(self.args, self.backup)
        self.assert_snapshot()
        self.assertEqual(self.args.app.read_text(), "old")
        self.assertEqual((self.store / "data").read_text(), "original")

    def test_existing_backup_is_rejected_before_stop(self):
        for kind in ("file", "empty", "populated"):
            with self.subTest(kind=kind):
                target = self.root / kind
                if kind == "file":
                    target.write_text("keep")
                else:
                    target.mkdir()
                    if kind == "populated":
                        (target / "data").write_text("keep")
                before = self.contents()
                with self.assertRaises((FileExistsError, SystemExit)):
                    upgrade.upgrade(self.args, target)
                self.stop.assert_not_called()
                self.assertEqual(self.contents(), before)

    def test_late_backup_directory_is_not_replaced(self):
        def concurrent(source, target):
            shutil.copytree(source, target)
            self.backup.mkdir()
            self.inode = self.backup.stat().st_ino

        with patch.object(upgrade, "copy_store", concurrent), self.assertRaises(FileExistsError):
            upgrade.upgrade(self.args, self.backup)
        self.assertEqual(self.backup.stat().st_ino, self.inode)
        self.assertEqual(list(self.backup.iterdir()), [])
        self.assertEqual(self.args.app.read_text(), "old")
        self.assertFalse(list(self.root.glob(".rollback-*")))

    def test_no_closeout_space_refuses_before_stop(self):
        with patch.object(upgrade, "available_bytes", return_value=8 << 20), self.assertRaises(SystemExit):
            upgrade.upgrade(self.args, self.backup)
        self.stop.assert_not_called()
        self.assertFalse(self.backup.exists())

    def test_termination_before_publication_preserves_the_original(self):
        def interrupted(source, target):
            shutil.copytree(source, target)
            upgrade.request_stop(15, None)

        before = self.contents()
        with patch.object(upgrade, "copy_store", interrupted), patch.object(upgrade, "terminating", False), \
                self.assertRaises(SystemExit) as stopped:
            upgrade.upgrade(self.args, self.backup)
        self.assertEqual(stopped.exception.code, 143)
        self.assertEqual(self.contents(), before)


class RollbackTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.backup = self.root / "backup"
        self.store = self.root / "live"
        for path, label in ((self.backup / "store", "saved"), (self.store, "candidate")):
            (path / "authority/kv").mkdir(parents=True)
            (path / "authority/kv/LOCK").touch()
            (path / "data").write_text(label)
        (self.backup / "binary").write_text("old")
        (self.backup / "snapshot.json").write_text(json.dumps(dict(
            app=str(self.root / "binary"), store=str(self.store), config=str(self.root / "config"),
            config_present=False, socket=str(self.root / "absent-socket"),
        )))

    def test_low_space_before_restore_does_not_exchange_the_live_store(self):
        with patch.object(upgrade, "available_bytes", return_value=(8 << 20) + 1), \
                self.assertRaisesRegex(SystemExit, "Not enough space"):
            upgrade.restore(self.backup)
        self.assertEqual((self.store / "data").read_text(), "candidate")
        self.assertFalse((self.backup / "failed-store").exists())
        self.assertFalse((self.backup / "restore-identity.json").exists())

    def test_restore_rechecks_install_space_after_copy_before_recording_identity(self):
        def copy(source, target):
            shutil.copytree(source, target)
            space.return_value = (8 << 20) + 1

        with patch.object(upgrade, "available_bytes", return_value=64 << 20) as space, \
                patch.object(upgrade, "copy_store", copy), self.assertRaisesRegex(SystemExit, "Not enough space"):
            upgrade.restore(self.backup)
        self.assertEqual((self.store / "data").read_text(), "candidate")
        self.assertEqual(sorted(p.name for p in self.backup.iterdir()), ["binary", "snapshot.json", "store"])

    def test_copy_requires_reflinks_when_a_full_copy_would_not_fit(self):
        for available, mode in [((8 << 20) + 1, "always"), (64 << 20, "auto")]:
            with self.subTest(mode=mode), patch.object(upgrade, "available_bytes", return_value=available), \
                    patch.object(subprocess, "Popen") as start:
                start.return_value.__enter__.return_value.wait.return_value = 0
                upgrade.copy_store(self.store, self.root / "partial")
                self.assertIn(f"--reflink={mode}", start.call_args.args[0])

    def test_copy_child_is_stopped_when_headroom_disappears(self):
        with patch.object(upgrade, "available_bytes", side_effect=[64 << 20, 0]), \
                patch.object(subprocess, "Popen") as start:
            child = start.return_value.__enter__.return_value
            child.wait.side_effect = subprocess.TimeoutExpired("cp", 1)
            with self.assertRaisesRegex(SystemExit, "Not enough space"):
                upgrade.copy_store(self.store, self.root / "partial")
            child.kill.assert_called_once()
            start.return_value.__exit__.assert_called_once()

    def test_active_writer_on_another_socket_preserves_both_stores(self):
        with upgrade.exclusive(self.store / "authority/kv/LOCK"), self.assertRaises(SystemExit):
            upgrade.restore(self.backup)
        self.assertEqual((self.store / "data").read_text(), "candidate")
        self.assertFalse((self.backup / "failed-store").exists())

    def test_retry_after_directory_exchange_keeps_the_first_candidate(self):
        with patch.object(upgrade, "install", side_effect=OSError("interrupted")), self.assertRaises(OSError):
            upgrade.restore(self.backup)
        self.assertEqual((self.store / "data").read_text(), "saved")
        upgrade.restore(self.backup)
        self.assertEqual((self.backup / "failed-store/data").read_text(), "candidate")
        self.assertEqual((self.root / "binary").read_text(), "old")

    def test_missing_candidate(self):
        self.store.rename(self.root / "removed")
        upgrade.restore(self.backup)
        self.assertEqual((self.store / "data").read_text(), "saved")
        self.assertEqual((self.root / "removed/data").read_text(), "candidate")

    def test_daemon_default_ignores_relative_xdg_and_uses_its_own_home(self):
        (self.root / "cmdline").write_bytes(b"akasha\0daemon\0run\0")
        (self.root / "environ").write_bytes(b"XDG_CONFIG_HOME=relative\0HOME=" + os.fsencode(self.root))
        self.assertEqual(upgrade.daemon_config(self.root), self.root / ".config/akasha-otsuge/config.toml")
