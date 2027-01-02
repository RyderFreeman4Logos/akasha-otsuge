import io
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import check_daemon_command as daemon
from check_daemon_command import command, identity, kill_owned, owned_daemons, run_suite


class InstalledFixture(unittest.TestCase):
    def setUp(self):
        self.base = pathlib.Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.parent = self.base / 'private'
        self.parent.mkdir(mode=0o700)
        self.enterContext(patch.object(tempfile, 'gettempdir', return_value=str(self.parent)))

    def test_isolated_consumer_needs_only_the_two_fixture_modules(self):
        for module in (daemon, daemon.scratch):
            shutil.copy(module.__file__, self.parent)
        subprocess.run([sys.executable, '-ESB', '-c', 'from check_daemon_command import installed_fixture'],
                       cwd=self.parent, check=True)

    def install_case(self, fstype):
        candidate = self.base / 'candidate'
        candidate.write_bytes(b'binary')
        needed = candidate.stat().st_size + 8 * 1024 * 1024
        space = self.enterContext(patch.object(shutil, 'disk_usage'))
        self.enterContext(patch.object(sys, 'argv', ['check', str(candidate), '--install']))
        install = self.enterContext(patch.object(daemon, 'command', side_effect=RuntimeError('install started')))
        mount = daemon.scratch.active_mount
        self.enterContext(patch.object(daemon.scratch, 'active_mount',
                                       side_effect=lambda fd: mount(fd)._replace(fstype=fstype)))
        return needed, space, install

    def test_install_leaves_closeout_space_on_the_fixture_volume(self):
        needed, space, install = self.install_case('overlay')
        # The upper directory may be outside the installer's mount namespace.
        self.enterContext(patch('runpy.run_path', side_effect=AssertionError('unexpected upper lookup')))
        space.return_value.free = needed - 1
        with self.assertRaisesRegex(SystemExit, 'Not enough space'):
            daemon.main()
        install.assert_not_called()
        self.assertEqual(space.call_args.args[0].parent, self.parent)
        space.return_value.free = needed
        with self.assertRaisesRegex(RuntimeError, 'install started'):
            daemon.main()
        self.assertEqual(install.call_args.args[0][:2], ['cargo', 'install'])
        self.assertEqual(list(self.parent.iterdir()), [])

    def test_install_obeys_btrfs_limits_before_cargo_and_retires_the_fixture(self):
        needed, space, install = self.install_case('btrfs')
        space.return_value.free = needed * 2
        probe = Mock(side_effect=[needed - 1, ValueError('quota unavailable'), needed])
        self.enterContext(patch('runpy.run_path', return_value={'fd_available': probe}))
        with self.assertRaisesRegex(SystemExit, 'Not enough space'):
            daemon.main()
        install.assert_not_called()
        self.assertEqual(list(self.parent.iterdir()), [])
        with self.assertRaisesRegex(ValueError, 'quota unavailable'):
            daemon.main()
        install.assert_not_called()
        self.assertEqual(list(self.parent.iterdir()), [])
        with self.assertRaisesRegex(RuntimeError, 'install started'):
            daemon.main()
        self.assertEqual(install.call_args.args[0][:2], ['cargo', 'install'])
        self.assertEqual(probe.call_count, 3)
        self.assertEqual(list(self.parent.iterdir()), [])

    def interrupt_install(self, base, mode):
        self.base = pathlib.Path(base)
        needed, space, install = self.install_case('overlay')
        space.return_value.free = needed
        finished = False

        def finish(argv, **kwargs):
            nonlocal finished
            self.assertEqual(argv[:2], ['cargo', 'install'])
            binary = pathlib.Path(argv[argv.index('--root') + 1]) / 'bin/akasha-otsuge'
            binary.parent.mkdir(parents=True)
            shutil.copyfile(self.base / 'candidate', binary)
            if mode == 'busy':
                self.enterContext(binary.open('rb'))
            signal.raise_signal(signal.SIGTERM)
            finished = True
            return subprocess.CompletedProcess(argv, 0)

        install.side_effect = finish
        suite = self.enterContext(patch.object(daemon, 'run_suite'))
        signal.signal(signal.SIGTERM, signal.SIG_DFL)
        try:
            daemon.cli()
        finally:
            self.doCleanups()
            self.assertTrue(finished)
            suite.assert_not_called()
            self.assertEqual(signal.getsignal(signal.SIGTERM), signal.SIG_DFL)
            (self.base / 'checked').touch()

    def test_sigterm_finishes_install_and_retires_only_idle_fixture(self):
        probe = ('import sys; from test_daemon_command import InstalledFixture; '
                 'InstalledFixture().interrupt_install(*sys.argv[1:])')
        for mode in ('idle', 'busy'):
            with self.subTest(mode=mode):
                base = self.parent / mode
                scratch = base / 'tmp'
                scratch.mkdir(parents=True)
                result = subprocess.run([sys.executable, '-B', '-c', probe, base, mode],
                                        cwd=pathlib.Path(__file__).parent, env=dict(os.environ, TMPDIR=str(scratch)),
                                        capture_output=True, text=True, timeout=10)
                self.assertTrue((base / 'checked').exists(), (result.returncode, result.stderr))
                self.assertEqual(result.stdout, '')
                if mode == 'idle':
                    self.assertEqual(result.returncode, 128 + signal.SIGTERM, result.stderr)
                    self.assertEqual(list(scratch.iterdir()), [])
                else:
                    self.assertGreater(result.returncode, 0)
                    [root] = scratch.iterdir()
                    self.assertIn(str(root), result.stderr)
                    self.assertEqual((root / 'install/bin/akasha-otsuge').read_bytes(), b'binary')

    def test_accessible_cwd_and_cleanup_after_success_or_command_failure(self):
        with daemon.installed_fixture() as (root, _):
            self.assertEqual(root.stat().st_mode & 0o777, 0o755)
            self.assertEqual(root.parent.stat().st_mode & 0o777, 0o700)
            (root / 'data').mkdir()
            (root / 'data/config').write_text('temporary')
            (root / 'link').symlink_to(self.parent)
        self.assertFalse(root.exists())
        with self.assertRaisesRegex(ValueError, 'original'), daemon.installed_fixture() as (root, _):
            raise ValueError('original')
        self.assertFalse(root.exists())

    def test_nonempty_replacement_before_first_open_is_never_adopted(self):
        replacement = self.base / 'existing'
        replacement.mkdir(mode=0o700)
        (replacement / 'keep').touch()
        mkdir = os.mkdir

        def replace(name, *args, **kwargs):
            mkdir(name, *args, **kwargs)
            path = self.parent / name
            path.rename(self.base / 'original')
            replacement.rename(path)

        with patch.object(os, 'mkdir', side_effect=replace), self.assertRaisesRegex(ValueError, 'empty'):
            with daemon.installed_fixture():
                pass
        [path] = self.parent.iterdir()
        self.assertTrue((path / 'keep').exists())
        self.assertEqual(path.stat().st_mode & 0o777, 0o700)

    def test_replaced_fixture_or_parent_keeps_both_trees_and_original_error(self):
        for swap_parent in (False, True):
            with self.subTest(parent=swap_parent), self.assertRaisesRegex(ValueError, 'original') as raised:
                with daemon.installed_fixture() as (root, _):
                    (root / 'data').write_text('keep')
                    target = self.parent if swap_parent else root
                    moved = target.rename(self.base / ('moved-' + target.name))
                    root.mkdir(parents=True)
                    (root / 'data').write_text('replacement')
                    raise ValueError('original')
            self.assertIn('identity changed', raised.exception.__notes__[0])
            self.assertIn(str(root), raised.exception.__notes__[0])
            self.assertEqual((root / 'data').read_text(), 'replacement')
            original = moved / root.name if swap_parent else moved
            self.assertEqual((original / 'data').read_text(), 'keep')

    def test_open_file_blocks_even_partial_cleanup(self):
        with self.assertRaisesRegex(RuntimeError, 'open, mapped or locked'):
            with daemon.installed_fixture() as (root, _):
                (root / 'first').write_text('keep')
                self.enterContext((root / 'busy').open('w'))
        self.assertEqual((root / 'first').read_text(), 'keep')
        self.assertTrue((root / 'busy').exists())

    def test_uncertain_daemon_exit_keeps_fixture_and_original_timeout(self):
        for owned in ([], [(123, 456)]):
            with self.subTest(owned=owned), patch.object(daemon, 'owned_daemons', return_value=owned), \
                    patch.object(daemon, 'identity', return_value=(456, 'S')), \
                    patch.object(daemon, 'kill_owned', side_effect=PermissionError('signal denied')) as kill, \
                    self.assertRaises(subprocess.TimeoutExpired) as raised:
                with daemon.installed_fixture() as (root, daemons):
                    daemons.append((['binary'], 123, (456, 'R')))
                    raise subprocess.TimeoutExpired('start', 1)
            self.assertTrue(root.exists())
            self.assertIn('signal denied' if owned else 'still running', raised.exception.__notes__[0])
            self.assertEqual(kill.call_count, len(owned))

    def test_uncertain_command_group_exit_retains_installation(self):
        with patch.object(subprocess, 'Popen') as popen, patch.object(os, 'killpg', side_effect=PermissionError()), \
                self.assertRaises(subprocess.TimeoutExpired) as raised:
            popen.return_value.pid = 123
            popen.return_value.communicate.side_effect = subprocess.TimeoutExpired('install', 1)
            with daemon.installed_fixture() as (root, _):
                command(['install'])
        self.assertTrue(root.exists())
        self.assertIn(str(root), raised.exception.__notes__[-1])

    def test_stop_during_start_still_collects_the_registered_daemon(self):
        result = subprocess.CompletedProcess([], 0, '{"data":{"pid":123}}')
        with patch.object(sys, 'argv', ['check', sys.executable]), \
                patch.object(daemon, 'command', return_value=result) as launch, \
                patch.object(daemon, 'identity', side_effect=[(456, 'S'), None]) as identity_check, \
                patch.object(daemon, 'owned_daemons', side_effect=[[(123, 456)], []]), \
                patch.object(daemon, 'kill_owned') as kill:
            self.assertIsNone(daemon.main(lambda: launch.called))
        launch.assert_called_once()
        kill.assert_called_once_with(123, 456, timeout=10)
        self.assertEqual(identity_check.call_count, 2)
        self.assertEqual(list(self.parent.iterdir()), [])

    def test_stop_during_uid_probe_skips_fallback_and_retires_fixture(self):
        with daemon.installed_fixture() as (root, _), patch.object(shutil, 'which', return_value=True), \
                patch.object(daemon, 'command', return_value=subprocess.CompletedProcess([], 1)) as probe:
            self.assertIsNone(daemon.another_uid(lambda: probe.called))
            probe.assert_called_once()
        self.assertFalse(root.exists())

    def test_timed_out_start_checks_for_detached_daemon_before_removal(self):
        for remaining in ([], [(124, 457)]):
            with self.subTest(remaining=remaining), patch.object(sys, 'argv', ['check', sys.executable]), \
                    patch.object(sys, 'stdout', new_callable=io.StringIO) as output, \
                    patch.object(daemon, 'command', side_effect=subprocess.TimeoutExpired('start', 1)) as launch, \
                    patch.object(daemon, 'owned_daemons', side_effect=[[(123, 456)], remaining]), \
                    patch.object(daemon, 'kill_owned') as kill, self.assertRaises(subprocess.TimeoutExpired) as raised:
                daemon.main()
            kill.assert_called_once_with(123, 456, timeout=10)
            root = pathlib.Path(launch.call_args.args[0][2]).parent
            self.assertEqual(root.exists(), bool(remaining))
            self.assertEqual(output.getvalue(), '')
            if remaining:
                self.assertIn(str(root), raised.exception.__notes__[0])

    def test_parent_sync_failure_after_removal_preserves_original_failure(self):
        def fail(fd):
            self.assertTrue(os.path.samestat(os.fstat(fd), self.parent.stat()))
            self.assertFalse(root.exists())
            raise OSError('parent sync failed')

        for original in (False, True):
            expected = (ValueError, 'original') if original else (RuntimeError, 'persistence unconfirmed')
            with self.subTest(original=original), patch.object(os, 'fsync', side_effect=fail), \
                    self.assertRaisesRegex(*expected) as raised, daemon.installed_fixture() as (root, _):
                if original:
                    raise ValueError('original')
            if original:
                self.assertIn('persistence unconfirmed', raised.exception.__notes__[0])


class CommandOwnership(unittest.TestCase):
    def test_suite_streams_both_outputs_and_keeps_running_with_progress(self):
        log = io.BytesIO()
        script = ('import sys,time\n'
                  'for i in range(6):\n'
                  ' print(i, file=sys.stderr if i % 2 else sys.stdout, flush=True)\n'
                  ' time.sleep(0.25)')
        run_suite([sys.executable, '-c', script], os.environ, log, idle_timeout=1, timeout=8)
        self.assertEqual(log.getvalue().splitlines(), [str(i).encode() for i in range(6)])

    def test_suite_checks_exit_status_and_absolute_limit_despite_output(self):
        log = io.BytesIO()
        with self.assertRaises(subprocess.CalledProcessError) as failed:
            run_suite([sys.executable, '-c', 'raise SystemExit(7)'], os.environ, log)
        self.assertEqual(failed.exception.returncode, 7)
        script = 'import time\nwhile True: print("running", flush=True); time.sleep(0.1)'
        with self.assertRaises(subprocess.TimeoutExpired) as expired:
            run_suite([sys.executable, '-c', script], os.environ, log, idle_timeout=5, timeout=1)
        self.assertEqual(expired.exception.timeout, 1)
        self.assertIn(b'running', log.getvalue())

    def test_owned_census_identity_survives_normal_scheduling_changes(self):
        with tempfile.TemporaryDirectory(prefix='akasha-command-census-') as root:
            proc = pathlib.Path(root) / '123'
            proc.mkdir()
            base = [sys.executable, '--config', str(pathlib.Path(root) / 'config')]
            (proc / 'cmdline').write_bytes(
                b'\0'.join(os.fsencode(arg) for arg in [*base, 'daemon', 'run']) + b'\0')
            (proc / 'exe').symlink_to(sys.executable)
            with patch('check_daemon_command.pathlib.Path.iterdir', return_value=[proc]), \
                    patch('check_daemon_command.identity', side_effect=[
                        (111, 'S'), (111, 'R'), (111, 'R'), (111, 'S'),
                        (111, 'S'), (112, 'S'), (111, 'Z'), None]):
                original = owned_daemons(base)
                self.assertEqual(len(original), 1)
                self.assertEqual(owned_daemons(base), original)
                self.assertEqual(owned_daemons(base), [])
                self.assertEqual(owned_daemons(base), [])
                self.assertEqual(owned_daemons(base), [])

            expected = (proc / 'cmdline').read_bytes()
            with patch('check_daemon_command.pathlib.Path.iterdir', return_value=[proc]), \
                    patch('check_daemon_command.identity', return_value=(112, 'S')):
                with patch('pathlib.Path.read_bytes', side_effect=[expected, PermissionError()]):
                    with self.assertRaises(PermissionError):
                        owned_daemons(base)
                with patch('pathlib.Path.read_bytes', side_effect=[expected, b'unrelated\0']):
                    self.assertEqual(owned_daemons(base), [])
                (proc / 'exe').unlink()
                self.assertEqual(owned_daemons(base), [])

    def test_proc_identity_disappearance_is_terminal_but_access_failure_is_not(self):
        for error in (FileNotFoundError(), ProcessLookupError()):
            with patch('check_daemon_command.pathlib.Path.read_text', side_effect=error):
                self.assertIsNone(identity(123))
        with patch('check_daemon_command.pathlib.Path.read_text', side_effect=PermissionError()):
            with self.assertRaises(PermissionError):
                identity(123)

    def test_timeout_collects_the_owned_subprocess_group(self):
        self.check_group_cleanup(lambda argv: command(argv, timeout=2))

    def test_cleanup_uses_the_witnessed_process_and_waits_for_exit(self):
        with subprocess.Popen([sys.executable, '-c', 'input()'], stdin=subprocess.PIPE) as child:
            started, _ = identity(child.pid)
            kill_owned(child.pid, started + 1, timeout=1)
            self.assertIsNone(child.poll())
            with patch('signal.pidfd_send_signal', side_effect=PermissionError()):
                with self.assertRaises(PermissionError):
                    kill_owned(child.pid, started, timeout=1)
            kill_owned(child.pid, started, timeout=2)
            self.assertEqual(child.poll(), -signal.SIGKILL)

    def test_cleanup_accepts_exit_between_identity_check_and_signal(self):
        with subprocess.Popen([sys.executable, '-c', 'input()'], stdin=subprocess.PIPE) as child:
            start, state = identity(child.pid)

            def exit_after_read(pid):
                self.assertEqual(pid, child.pid)
                child.stdin.write(b'\n')
                child.stdin.flush()
                self.assertEqual(child.wait(timeout=2), 0)
                return start, state

            with patch('check_daemon_command.identity', side_effect=exit_after_read):
                kill_owned(child.pid, start, timeout=1)
            kill_owned(child.pid, start, timeout=1)

    def test_suite_idle_timeout_collects_the_owned_subprocess_group(self):
        self.check_group_cleanup(lambda argv: run_suite(argv, os.environ, io.BytesIO(), idle_timeout=2))

    def check_group_cleanup(self, run):
        with tempfile.TemporaryDirectory(prefix='akasha-command-timeout-') as root:
            witness = pathlib.Path(root) / 'child.json'
            script = '''
import json,pathlib,subprocess,sys,time
p=subprocess.Popen([sys.executable,'-c','import time; time.sleep(60)'])
fields=pathlib.Path(f'/proc/{p.pid}/stat').read_text().rsplit(')',1)[1].split()
pathlib.Path(sys.argv[1]).write_text(json.dumps([p.pid,int(fields[19])]))
time.sleep(60)
'''
            try:
                with self.assertRaises(subprocess.TimeoutExpired):
                    run([sys.executable, '-c', script, str(witness)])
                pid, start = json.loads(witness.read_text())
                end = time.monotonic() + 2
                while (current := identity(pid)) and current[0] == start and current[1] != 'Z':
                    if time.monotonic() >= end:
                        self.fail('timed command left its child running')
                    time.sleep(0.01)
            finally:
                if witness.exists():
                    pid, start = json.loads(witness.read_text())
                    kill_owned(pid, start, timeout=2)


if __name__ == '__main__':
    unittest.main()
