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
from unittest.mock import Mock, patch

from spikes.fallback import check_authority, check_corruption, check_import, check_primitives
from spikes.fallback import check_legacy_binding as legacy, check_real_search as real, check_search as search
from spikes.helix import check_generation_workload as workload
from spikes.helix.run_case import publish


class SearchCleanup(unittest.TestCase):
    def setUp(self):
        self.base = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.scratch = self.base / 'scratch'
        self.enterContext(patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(self.scratch)))

    def test_command_publication_or_child_identity_failure(self):
        def fail_record(path, value):
            if path.name == 'commands.json':
                self.assertEqual(value[0]['phase'], 'running')
                raise OSError(errno.ENOSPC, 'command receipt')
            publish(path, value)

        cases = [(legacy, real, 'akasha-legacy-binding-'), (search, search, 'akasha-fallback-search-'),
                 (check_authority, check_authority, 'akasha-fallback-authority-'),
                 (check_corruption, check_corruption, 'akasha-fallback-corruption-'),
                 (check_import, check_import, 'akasha-fallback-import-'),
                 (check_primitives, check_primitives, 'akasha-fallback-primitives-')]
        for module, runner, prefix in cases:
            for stalled in (False, True):
                output = self.base / (prefix + str(stalled))
                argv = [module.__file__, __file__, str(output)]
                if module is legacy:
                    argv.insert(2, __file__)
                identity_error = None if module in (legacy, search) else OSError(errno.EIO, 'child identity')
                with self.subTest(script=prefix, stalled=stalled), patch.object(sys, 'argv', argv), \
                        patch.object(search, 'range', return_value=range(1), create=True), \
                        patch.object(check_import, 'range', return_value=range(1), create=True), \
                        patch.object(runner, 'publish', side_effect=fail_record), \
                        patch.object(runner, 'process_identity', return_value={'pid': 42},
                                     side_effect=[{}, identity_error] if identity_error else None), \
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
                    if identity_error:
                        self.assertIs(caught.exception, identity_error)
                    else:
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

    def test_corruption_checkpoint_and_nested_fixture_cleanup(self):
        probe = """
import json, sys, time
from pathlib import Path
root, op = Path(sys.argv[1]), sys.argv[2]
values = root / 'fixture.vlog'
if op == 'write':
    (root / 'fixture.wal').write_bytes(b'one')
    print(json.dumps(dict(committed=True, reused=False)), flush=True)
    print('PROBE_CHECKPOINT:after-reply', file=sys.stderr, flush=True)
    time.sleep(10)
elif op == 'disk-full':
    assert sys.stdin.readline().strip() == 'go'
    values.write_bytes(b'x' * 16384)
    print(json.dumps(dict(committed=True)))
elif not values.exists():
    sys.exit('WalCorruption')
elif values.read_bytes() == b'x' * 16384:
    print(json.dumps(dict(values=['x' * 16384] * 5)))
else:
    sys.exit('Key+Value CRC32 mismatch')
"""
        spawn = subprocess.Popen
        pending = Mock(pid=42)
        pending.poll.return_value = None
        pending.communicate.side_effect = [subprocess.TimeoutExpired('nested', t) for t in (60, 10)]

        def launch(command, **options):
            if stalled and command[2] == 'disk-full':
                return pending
            return spawn([sys.executable, '-IB', '-c', probe, *command[1:]], **options)

        for stalled in (True, False):
            output = self.base / ('corruption-' + str(stalled))
            argv = [check_corruption.__file__, __file__, str(output)]
            with self.subTest(stalled=stalled), patch.object(sys, 'argv', argv), \
                    patch.object(subprocess, 'Popen', launch), patch('builtins.print'), \
                    patch.object(workload.scratch, 'guard_consumers', return_value=set()):
                if stalled:
                    with self.assertRaises(subprocess.TimeoutExpired) as caught:
                        check_corruption.main()
                    self.assertEqual(caught.exception.timeout, 60)
                    pending.kill.assert_called_once()
                    proof = json.loads((output / 'cleanup.json').read_text())
                    self.assertIn('launcher exit unknown', proof['reason'])
                    self.assertTrue((Path(proof['path']) / 'large-value/OWNER').is_file())
                    self.assertFalse((output / 'result.json').exists())
                else:
                    check_corruption.main()
                    proof = json.loads((output / 'cleanup.json').read_text())
                    result = json.loads((output / 'result.json').read_text())
                    self.assertTrue(proof['removed'] and proof['removal_persistence_confirmed'])
                    self.assertFalse(Path(proof['path']).exists())
                    self.assertTrue(result['temporary_root_removed'])
                    self.assertEqual(result['kill_exit'], -9)
                    self.assertEqual(result['artifact_sha256']['cleanup.json'], workload.digest(output / 'cleanup.json'))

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
