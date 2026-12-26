from contextlib import ExitStack
import io
import os
from pathlib import Path
import runpy
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import call, patch

import check_daemon_command as daemon


class ClaudeFixture(unittest.TestCase):
    def setUp(self):
        base = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.root, self.socket = base / 'caller', base / 'socket'
        fixture = daemon.installed_fixture

        def isolated(path):
            if path == self.root:
                return fixture(path)
            self.assertEqual(path, Path('/tmp') / f'akasha-caller-{os.getpid()}')
            return fixture(self.socket)

        self.enterContext(patch.object(daemon, 'installed_fixture', isolated))
        self.enterContext(patch.object(sys, 'argv', ['check', sys.executable, sys.executable, str(self.root)]))
        self.output = self.enterContext(patch.object(sys, 'stdout', new_callable=io.StringIO))
        self.enterContext(patch('subprocess.check_output', return_value='2.1.322 (Claude Code)'))
        self.enterContext(patch('shutil.which', return_value=None))
        self.server = self.enterContext(patch('http.server.HTTPServer')).return_value
        self.thread = self.enterContext(patch('threading.Thread')).return_value
        self.thread.is_alive.return_value = False
        self.child = self.enterContext(patch('subprocess.Popen')).return_value
        self.child.pid = 123
        self.kill = self.enterContext(patch('os.killpg', side_effect=ProcessLookupError))
        self.command = self.enterContext(patch('subprocess.run', side_effect=[
            ValueError('validation failed'), subprocess.CompletedProcess(['stop'], 0)]))

    def check(self, message, retained, error=ValueError):
        with self.assertRaisesRegex(error, message) as raised:
            runpy.run_path(str(Path(__file__).with_name('check-claude-caller.py')))
        self.assertEqual(self.output.getvalue(), '')
        for root in (self.root, self.socket):
            self.assertEqual(root.exists(), retained)
            if retained:
                self.assertEqual(root.stat().st_mode & 0o777, 0o700)
                self.assertIn(str(root), str(raised.exception.__notes__))
        return raised.exception

    def test_setup_failure_cleans_both_roots(self):
        with patch('shutil.copyfile', side_effect=ValueError('setup failed')):
            self.check('setup failed', False)
        self.thread.start.assert_not_called()

    def test_collected_workers_allow_cleanup_after_validation_failure(self):
        self.child.poll.return_value = 0
        original = self.check('validation failed', False)
        self.assertIn('exited before stop', original.__notes__[0])
        self.kill.assert_called_once_with(self.child.pid, 0)
        self.thread.join.assert_called_once()

    def test_stop_error_still_collects_the_daemon_and_keeps_the_primary_failure(self):
        self.command.side_effect = [ValueError('validation failed'), OSError('stop unavailable')]
        self.child.poll.return_value = None
        original = self.check('validation failed', False)
        self.assertIn('stop unavailable', original.__notes__[0])
        self.kill.assert_has_calls([call(123, signal.SIGKILL), call(123, 0)])
        self.child.wait.assert_called_once_with(timeout=5)

    def test_clean_body_cannot_pass_after_failed_stop_or_abnormal_exit(self):
        for stop, exit_code, message in [(1, -9, 'stop failed'), (0, 7, 'exited abnormally')]:
            workers = ExitStack()

            def command(args, **kwargs):
                if args[-2:] == ['daemon', 'stop']:
                    return subprocess.CompletedProcess(args, stop)
                # Model normal exit at the first native validation without launching a host.
                workers.close()
                self.fail('shutdown error ignored')

            self.command.side_effect = command
            self.child.poll.side_effect = [None, None if stop else exit_code]
            self.child.wait.return_value = exit_code
            with self.subTest(stop=stop), patch('contextlib.ExitStack', return_value=workers):
                self.check(message, False, RuntimeError)

    def test_stalled_http_thread_retains_both_roots(self):
        self.child.poll.side_effect = [None, 0]
        self.child.wait.return_value = 0
        self.thread.is_alive.return_value = True
        self.check('validation failed', True)
        self.server.server_close.assert_called_once()

    def test_uncollected_daemon_preserves_error_and_still_joins_thread(self):
        self.child.poll.return_value = None
        self.child.wait.side_effect = subprocess.TimeoutExpired('daemon', 15)
        self.kill.side_effect = PermissionError('denied')
        original = self.check('validation failed', True)
        self.assertIn('timed out', original.__notes__[0])
        self.thread.join.assert_called_once()


if __name__ == '__main__':
    unittest.main()
