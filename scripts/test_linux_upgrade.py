import importlib.util
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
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
