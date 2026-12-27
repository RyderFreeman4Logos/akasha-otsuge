from contextlib import nullcontext
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

from spikes.helix import check_generation_workload as workload
from spikes.helix import check_visibility as visibility
from spikes.helix import run_case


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

    def test_direct_probes_reap_on_identity_failure_before_cleanup(self):
        source = self.output / 'source.jsonl'
        source.write_text(''.join(json.dumps(dict(partition=f'p{i}', key=str(i), body='sample',
                                                 embedding=[i])) + '\n' for i in range(8)))
        for name in ('helix/check_generations.py', 'fallback/check_lifecycle.py'):
            script = Path(workload.__file__).resolve().parents[1] / name
            self.output = source.parent / script.stem
            argv = [str(script), str(source), str(source), str(self.output)]
            with self.subTest(script=name), patch.object(sys, 'argv', argv), \
                    patch.object(run_case, 'process_identity', side_effect=[{}, OSError('identity failed')]), \
                    patch.object(subprocess, 'Popen') as spawn:
                child = spawn.return_value
                child.poll.return_value = None

                def confirm_exit(path, *args, **kwargs):
                    child.communicate.assert_called_once_with(timeout=10)
                    self.assertTrue((path / 'OWNER').is_file())
                    return set()

                self.guard.side_effect = confirm_exit
                with self.assertRaisesRegex(OSError, 'identity failed'):
                    runpy.run_path(str(script), run_name='__main__')
                child.kill.assert_called_once()
                self.guard.assert_called_once()
                self.guard.reset_mock()
                root = Path(json.loads((self.output / 'admission.json').read_text())['temporary_root'])
                self.assertEqual(root.parent, self.root)
                self.assertFalse(root.exists())
                self.assertTrue(self.receipt()['removal_persistence_confirmed'])

    def test_unreaped_contender_retains_database_and_original_timeout(self):
        owner, contender = Mock(pid=11), Mock(pid=12)
        owner.poll.return_value = contender.poll.return_value = None
        contender.communicate.side_effect = [subprocess.TimeoutExpired('probe', t) for t in (30, 10)]
        units = []
        with patch.object(subprocess, 'Popen', side_effect=[owner, contender]), \
                self.assertRaises(subprocess.TimeoutExpired) as raised, \
                workload.diagnostic_database(self.output, units) as root:
            (root / 'database').mkdir()
            with workload.direct_child(units, ['probe']), workload.direct_child(units, ['probe']) as other:
                other.communicate(timeout=30)
        self.assertEqual(raised.exception.timeout, 30)
        self.assertIn('child 12', raised.exception.__notes__[0])
        contender.kill.assert_called_once()
        owner.kill.assert_called_once()
        owner.communicate.assert_called_once_with(timeout=10)
        self.assertTrue((root / 'database').exists())
        self.assertIn('launcher exit unknown', self.receipt()['reason'])
        self.guard.assert_not_called()

    def test_visibility_requires_stopped_services_before_removing_its_database(self):
        rows = [dict(key=str(i), embedding=[i]) for i in range(8)]
        source = self.output / 'source.jsonl'
        source.write_text(''.join(json.dumps(row) + '\n' for row in rows))
        source.with_suffix('.manifest.json').write_text(json.dumps(
            dict(prepared_sha256=workload.digest(source), prepared_bytes=source.stat().st_size)))
        fixture = self.output / 'queries.json'
        fixture.write_text(json.dumps(dict(queries=rows)))
        for scenario in ('timeout', 'active', 'passed'):
            self.output = source.parent / scenario
            argv = [visibility.__file__, str(source), str(fixture), str(source), str(self.output)]
            stops = []

            def run(command, **kwargs):
                if command[0] == 'systemctl':
                    if command[2] == 'stop':
                        self.assertEqual(kwargs['timeout'], 30)
                        stops.append(command[3])
                        return subprocess.CompletedProcess(command, int(scenario != 'passed'))
                    self.assertEqual(command[2], 'show')
                    self.assertIn(command[3], stops)
                    status = self.stopped.replace('inactive', 'active') if scenario == 'active' else self.stopped
                    return subprocess.CompletedProcess(command, 0, stdout=status)
                self.assertEqual(command[0], 'systemd-run')
                self.assertIn('--slice=app.slice', command)
                self.assertEqual(kwargs['timeout'], 630)
                unit, = [arg.removeprefix('--unit=') for arg in command if arg.startswith('--unit=')]
                samples, binary, db, *_ = command[command.index(sys.executable) + 2:]
                Path(db).mkdir(exist_ok=True)
                if scenario == 'timeout':
                    raise subprocess.TimeoutExpired(command, 630)
                Path(samples).write_text(json.dumps(dict(event='start', command=[binary, db])) + '\n'
                                         + json.dumps(dict(event='executable', cgroup=str(self.slice / (unit + '.service')))))
                kwargs['stdout'].write('{}\n')
                return subprocess.CompletedProcess(command, 0)

            with self.subTest(scenario=scenario), patch.object(sys, 'argv', argv), \
                    patch.object(subprocess, 'run', side_effect=run), patch('builtins.print'):
                if scenario == 'passed':
                    runpy.run_path(visibility.__file__, run_name='__main__')
                elif scenario == 'timeout':
                    with self.assertRaises(subprocess.TimeoutExpired):
                        visibility.main()
                    self.assertIn('launcher exit unknown', self.receipt()['reason'])
                else:
                    with self.assertRaisesRegex(RuntimeError, 'has not stopped'):
                        visibility.main()
                self.assertEqual(len(stops), 1 if scenario == 'timeout' else 4)
                receipt = self.receipt()
                root = Path(json.loads((self.output / 'admission.json').read_text())['temporary_root'])
                self.assertEqual(root.parent, self.root)
                self.assertEqual(receipt['path'], str(root))
                self.assertEqual(receipt['removed'], scenario == 'passed')
                self.assertEqual(receipt['removal_persistence_confirmed'], scenario == 'passed')
                self.assertEqual((root / 'database').exists(), scenario != 'passed')
                self.assertEqual((self.output / 'result.json').exists(), scenario == 'passed')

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
