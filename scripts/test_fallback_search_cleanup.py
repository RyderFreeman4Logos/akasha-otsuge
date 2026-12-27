"""Lifecycle checks for direct fallback probes, using only disposable fixtures."""
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from spikes.fallback import check_legacy_binding as legacy, check_real_search as real, check_search as search
from spikes.helix import check_generation_workload as workload
from spikes.helix.run_case import publish


class SearchCleanup(unittest.TestCase):
    def setUp(self):
        self.base = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.scratch = self.base / 'scratch'
        self.enterContext(patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(self.scratch)))

    def test_command_publication_failure(self):
        def fail_record(path, value):
            if path.name == 'commands.json':
                self.assertEqual(value[0]['phase'], 'running')
                raise OSError(errno.ENOSPC, 'command receipt')
            publish(path, value)

        for module, runner, prefix in [(legacy, real, 'akasha-legacy-binding-'),
                                      (search, search, 'akasha-fallback-search-')]:
            for stalled in (False, True):
                output = self.base / (prefix + str(stalled))
                argv = [module.__file__, __file__, str(output)]
                if module is legacy:
                    argv.insert(2, __file__)
                with self.subTest(script=prefix, stalled=stalled), patch.object(sys, 'argv', argv), \
                        patch.object(search, 'range', return_value=range(1), create=True), \
                        patch.object(runner, 'publish', side_effect=fail_record), \
                        patch.object(runner, 'process_identity', return_value={'pid': 42}), \
                        patch.object(workload.scratch, 'guard_consumers') as guard, \
                        patch.object(subprocess, 'Popen') as spawn:
                    child = spawn.return_value
                    child.pid = 42
                    child.poll.return_value = None
                    if stalled:
                        child.communicate.side_effect = subprocess.TimeoutExpired('probe', 10)

                    def stopped(*args, **kwargs):
                        child.communicate.assert_called_once_with(timeout=10)
                        return set()

                    guard.side_effect = stopped
                    with self.assertRaises(OSError) as caught:
                        module.main()
                    self.assertEqual(caught.exception.errno, errno.ENOSPC)
                    child.kill.assert_called_once()
                    child.communicate.assert_called_once_with(timeout=10)
                    root = Path(json.loads((output/'admission.json').read_text())['temporary_root'])
                    self.assertEqual(root.parent, self.scratch)
                    self.assertTrue(root.name.startswith(prefix))
                    proof = json.loads((output/'cleanup.json').read_text())
                    self.assertEqual(proof['path'], str(root))
                    self.assertEqual(proof['removed'], not stalled)
                    self.assertEqual(proof['removal_persistence_confirmed'], not stalled)
                    self.assertEqual(root.exists(), stalled)
                    self.assertFalse((output/'result.json').exists())
                    if stalled:
                        guard.assert_not_called()
                        self.assertIn('launcher exit unknown', proof['reason'])
                        self.assertIn('child 42', caught.exception.__notes__[0])
                    else:
                        guard.assert_called_once()

    def test_probe_inherits_owner_and_omits_body(self):
        records = []
        with (self.base/'owner.lock').open('a') as owner:
            fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
            # Only a descriptor sharing the original lock can reacquire it here.
            command = [sys.executable, '-IB', '-c',
                       'import fcntl,sys; fcntl.flock(int(sys.argv[1]), fcntl.LOCK_EX|fcntl.LOCK_NB); print("body")',
                       str(owner.fileno())]
            stdout, stderr = real.run_native(command, self.base, records, timeout=5,
                                             retain_stdout=False, owner=owner)
            self.assertEqual((stdout, stderr), (b'body\n', b''))
            self.assertFalse((self.base/'000.stdout').exists())
            self.assertEqual((self.base/'000.stderr').read_bytes(), stderr)
            record, = json.loads((self.base/'commands.json').read_text())
            self.assertEqual(record['phase'], 'completed')
            self.assertEqual(record['exit'], 0)
            self.assertFalse(record['timed_out'])
            self.assertEqual(record['stdout_sha256'], hashlib.sha256(stdout).hexdigest())


if __name__ == '__main__':
    unittest.main()
