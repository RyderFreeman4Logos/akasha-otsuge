from contextlib import nullcontext
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from spikes.helix import check_generation_workload as workload


class GenerationCleanup(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.output = Path(fixture.name).resolve()
        self.root = self.output / 'scratch'
        self.enterContext(patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(self.root)))
        # Only process visibility and transient services are synthetic. File checks use real descriptors.
        self.guard = self.enterContext(patch.object(workload.scratch, 'guard_consumers', return_value=set()))
        self.slice = workload.scratch.GROUPS / 'mock-user.slice/app.slice'
        self.enterContext(patch.object(workload, 'service_slice', return_value=self.slice))
        self.members = self.enterContext(patch.object(workload.scratch, 'live_members', return_value=[]))
        self.stopped = 'ActiveState=inactive\nMainPID=0\nControlPID=0\nJob=\nControlGroup=\n'

    def receipt(self):
        return json.loads((self.output / 'cleanup.json').read_text())

    def test_failure_before_launch_and_rejected_command(self):
        source = self.output / 'source.jsonl'
        source.write_text(''.join(json.dumps(dict(partition=f'p{i}', key=str(i), body='sample')) + '\n'
                                  for i in range(8)))
        for before in (True, False):
            self.output = source.parent / str(before)
            argv = ['check_generation_workload.py', str(source), str(source), str(self.output)]

            def run(command, **kwargs):
                if command[0] == 'systemctl':
                    return subprocess.CompletedProcess(command, 0, stdout=self.stopped)
                self.assertEqual(command[0], 'systemd-run')
                self.assertIn('--slice=app.slice', command)
                kwargs['stdout'].write('native error')
                return subprocess.CompletedProcess(command, 19)

            with self.subTest(before=before), patch.object(sys, 'argv', argv), \
                    patch.object(subprocess, 'run', side_effect=run):
                if before:
                    with patch.object(workload, 'process_identity', side_effect=OSError('identity failed')), \
                            self.assertRaisesRegex(OSError, 'identity failed'):
                        workload.main()
                else:
                    with self.assertRaisesRegex(AssertionError, 'load.*19'):
                        workload.main()
                    self.assertEqual((self.output / 'load.log').read_text(), 'native error')
                    record = json.loads((self.output / 'commands.json').read_text())[0]
                    self.assertEqual(record['exit'], 19)
                    unit, = [arg.removeprefix('--unit=') for arg in record['command'] if arg.startswith('--unit=')]
                    self.members.assert_called_once_with(self.slice / (unit + '.service'))
                self.assertTrue(self.receipt()['removed'])
                self.assertFalse(list(self.root.iterdir()))
                self.assertFalse((self.output / 'result.json').exists())

    def test_nested_case_requires_matching_terminal_state_and_stopped_unit(self):
        case = self.output / 'case'
        case.mkdir()
        runtime = 'a' * 32
        unit = 'akasha-case-' + runtime
        group = self.slice / (unit + '.service')
        for scenario in ('missing', 'interrupted', 'mismatch', 'wrong-group', 'live', 'active', 'inactive'):
            with self.subTest(scenario=scenario), patch.object(subprocess, 'run') as run:
                run.return_value.stdout = self.stopped.replace('inactive', 'active') if scenario == 'active' else self.stopped
                self.members.return_value = [2345] if scenario == 'live' else []
                samples = case / 'memory.jsonl'
                with (self.assertRaisesRegex(RuntimeError, 'retained') if scenario != 'inactive'
                      else nullcontext()):
                    with workload.diagnostic_database(self.output, [(None, samples, 0)]) as path:
                        db = path / 'database'
                        db.mkdir()
                        samples.write_text(json.dumps(dict(event='start', command=['binary', str(db)])) + '\n'
                                           + json.dumps(dict(event='executable',
                                                             cgroup='other' if scenario == 'wrong-group' else str(group))))
                        (db / '.akasha-case-owner.json').write_text(json.dumps(
                            dict(runtime_id=runtime, output=str(case))))
                        if scenario != 'missing':
                            (case / 'state.json').write_text(json.dumps(dict(
                                phase='interrupted' if scenario == 'interrupted' else 'completed',
                                runtime_id=runtime, unit=unit, command=['--unit=' + unit],
                                identity=dict(database='other' if scenario == 'mismatch' else str(db)))))
                self.assertEqual(path.exists(), scenario != 'inactive')
                self.assertEqual(self.receipt()['removed'], scenario == 'inactive')
                self.assertEqual(self.receipt()['removal_persistence_confirmed'], scenario == 'inactive')
                if scenario in {'active', 'inactive'}:
                    self.assertIn(unit, run.call_args.args[0])
                if scenario in {'live', 'inactive'}:
                    self.members.assert_called_with(group)

    def test_parent_sync_failure_reports_removal_and_preserves_original_failure(self):
        fsync = os.fsync

        def sync(fd):
            if os.path.samestat(os.fstat(fd), self.root.stat()):
                self.assertFalse(path.exists())
                raise OSError('parent sync failed')
            fsync(fd)

        for original in (False, True):
            expected = (ValueError, 'original') if original else (RuntimeError, 'persistence unconfirmed')
            with self.subTest(original=original), patch.object(os, 'fsync', side_effect=sync):
                with self.assertRaisesRegex(*expected) as raised, workload.diagnostic_database(self.output, []) as path:
                    if original:
                        raise ValueError('original')
                self.assertFalse(path.exists())
                self.assertEqual(self.receipt(), dict(path=str(path), removed=True,
                                                      removal_persistence_confirmed=False, reason='parent sync failed'))
                if original:
                    self.assertIn('persistence unconfirmed', raised.exception.__notes__[0])

    def test_interrupted_launcher_retains_database_without_trying_owner_cleanup(self):
        units = []
        with self.assertRaisesRegex(RuntimeError, 'launcher exit unknown'):
            with workload.diagnostic_database(self.output, units) as path:
                with patch.object(subprocess, 'run', return_value=subprocess.CompletedProcess([], -9)):
                    workload.launch(units, ['systemd-run'], None, self.output / 'memory.jsonl', 'direct')
        self.assertTrue(path.exists())
        self.guard.assert_not_called()

    def test_mount_change_keeps_database_and_reports_cleanup_failure(self):
        active = workload.scratch.active_mount
        with self.assertRaisesRegex(RuntimeError, 'mount boundary'):
            with patch.object(workload.scratch, 'active_mount', lambda fd: active(fd)._replace(id='different')):
                with workload.diagnostic_database(self.output, []) as path:
                    (path / 'sample').write_bytes(b'keep')
        self.assertEqual((path / 'sample').read_bytes(), b'keep')
        self.assertFalse(self.receipt()['removed'])

    def test_replacement_and_unknown_consumers_preserve_original_failure(self):
        for reason in ('directory changed', 'cannot inspect', 'open, mapped or locked'):
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, 'original'):
                with workload.diagnostic_database(self.output, []) as path:
                    payload = path / 'data'
                    payload.write_text('keep')
                    if reason == 'directory changed':
                        path.rename(self.output / 'old')
                        path.mkdir()
                        payload.write_text('replacement')
                    elif reason == 'cannot inspect':
                        self.guard.side_effect = PermissionError(reason)
                    else:
                        self.guard.side_effect = None
                        (path / 'sibling').write_text('keep')
                        busy = list(path.iterdir())[-1]
                        self.guard.return_value = {busy.stat().st_ino}
                    raise ValueError('original')
            self.assertIn(reason, self.receipt()['reason'])
            self.assertTrue(payload.exists())
            if reason == 'open, mapped or locked':
                self.assertTrue((path / 'sibling').exists())
        self.assertFalse(self.guard.call_args.kwargs['deferred'])
