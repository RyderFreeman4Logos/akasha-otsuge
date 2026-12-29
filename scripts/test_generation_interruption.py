import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

from spikes.helix import check_generation_abandon as abandon
from spikes.helix import check_generation_runner as runner
from spikes.helix import check_generation_workload as workload
from spikes.helix import check_index_abort as abort
from spikes.helix import check_oracle_runner as oracle
from spikes.helix import generation_interruption as interruption


class GenerationInterruption(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        log = Path(directory) / 'engine.log'
        log.write_text('PROBE_CHECKPOINT:after-backfill-commit\n')
        self.attempt = dict(unit='akasha-generation-test', log=str(log))
        self.samples = log.with_name('memory.jsonl')
        scratch = str(log.parent / 'scratch')
        self.start = dict(event='start', native_environment=dict(TMPDIR=scratch))
        self.worker = dict(event='executable', pid=42, start_ticks='111', cgroup='/test/akasha-generation-test.service')
        self.native = dict(event='native_exit', native_code=-9)
        self.exit = dict(event='exit', native_code=-9, code=-9,
                         scratch_cleanup=dict(path=scratch, removed=True, lease_retirement_confirmed=True))
        self.show = self.enterContext(patch.object(interruption.subprocess, 'run'))
        self.show.return_value.stdout = 'inactive\n'
        self.enterContext(patch.object(interruption.time, 'sleep'))

    def write(self, *events):
        self.samples.write_text(''.join(json.dumps(row) + '\n' for row in events))

    def test_interrupt_only_the_observed_worker(self):
        self.enterContext(patch.object(interruption.os, 'pidfd_open', return_value=91))
        close = self.enterContext(patch.object(interruption.os, 'close'))
        send = self.enterContext(patch.object(interruption.signal, 'pidfd_send_signal'))
        live = self.enterContext(patch.object(interruption, 'process_identity'))
        live.return_value = dict(start_ticks='112', state='R')
        with self.assertRaises(ValueError):
            interruption.interrupt_worker(self.worker)
        send.assert_not_called()
        close.assert_called_once_with(91)
        live.return_value = dict(start_ticks='111', state='R')
        interruption.interrupt_worker(self.worker)
        send.assert_called_once_with(91, interruption.signal.SIGKILL)
        self.assertEqual(close.call_count, 2)

    def test_waits_for_its_observer_to_finish_after_native_exit(self):
        self.write(self.start)
        self.assertIsNone(interruption.checkpoint_worker(self.attempt))
        self.write(self.start, self.worker, dict(event='sample'), self.native)
        worker = interruption.checkpoint_worker(self.attempt)
        self.assertEqual(worker, self.worker)

        def show(command, **options):
            self.assertEqual(command[:4], ['systemctl', '--user', 'show', self.attempt['unit']])
            self.assertTrue(0 < options['timeout'] <= 60)
            if self.show.call_count == 1:
                return interruption.subprocess.CompletedProcess(command, 0, stdout='active\n')
            with self.samples.open('a') as stream:
                stream.write(json.dumps(self.exit) + '\n')
            return interruption.subprocess.CompletedProcess(command, 0, stdout='failed\n')

        self.show.side_effect = show
        interruption.wait_interrupted(self.attempt, worker)
        self.assertEqual(self.show.call_count, 2)

    def test_inactivity_alone_cannot_prove_matching_cleanup(self):
        cleanup = self.exit['scratch_cleanup']
        for tail in [
            [], [self.native], [self.native, self.exit, self.exit],
            [dict(self.native, native_code=0), self.exit],
            [self.native, dict(self.exit, native_code=0)],
            [self.native, dict(self.exit, code=1)],
            [dict(self.native, observer_error='sample unavailable'), self.exit],
            [self.native, dict(self.exit, observer_error='sample unavailable')],
            [dict(self.native, scratch_error='low space'), dict(self.exit, scratch_error='low space')],
            [self.native, dict(self.exit, scratch_cleanup=None)],
            [self.native, dict(self.exit, scratch_cleanup=dict(removed=True, path=cleanup['path']))],
            [self.native, dict(self.exit, scratch_cleanup=dict(cleanup, removed=False))],
            [self.native, dict(self.exit, scratch_cleanup=dict(cleanup, path='another'))],
            [self.native, dict(self.exit, scratch_cleanup=dict(cleanup, lease_retirement_confirmed=False))],
        ]:
            with self.subTest(tail=tail), self.assertRaises(ValueError):
                self.write(self.start, self.worker, *tail)
                interruption.wait_interrupted(self.attempt, self.worker)
        self.write(self.start, dict(self.worker, pid=43), self.native, self.exit)
        with self.assertRaises(ValueError):
            interruption.wait_interrupted(self.attempt, self.worker)

    def test_receipt_alone_cannot_prove_inactivity(self):
        self.write(self.start, self.worker, self.native, self.exit)
        self.show.return_value.stdout = 'deactivating\n'
        with patch.object(interruption.time, 'monotonic', side_effect=[0, 1, 60]):
            with self.assertRaises(TimeoutError):
                interruption.wait_interrupted(self.attempt, self.worker)
        self.assertEqual(self.show.call_args.kwargs['timeout'], 59)

    def test_unknown_nested_controller_keeps_both_databases(self):
        source = self.samples.parent
        (source / 'begin.json').write_text('{}')
        self.enterContext(patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(source / 'scratch')))
        for driver, prefix in [(runner, 'runner'), (abandon, 'abandon')]:
            output = source / prefix
            argv = [driver.__file__, __file__, str(source), str(output)]
            self.show.side_effect = [subprocess.CompletedProcess([], 0, '', ''), subprocess.TimeoutExpired([], 180)]
            with self.subTest(prefix=prefix), patch.object(sys, 'argv', argv):
                with self.assertRaises(subprocess.TimeoutExpired) as raised:
                    driver.main()
                self.assertIn('launcher exit unknown', raised.exception.__notes__[-1])
                receipt = json.loads((output / 'cleanup.json').read_text())
                root = Path(json.loads((output / 'admission.json').read_text())['temporary_root'])
                self.assertEqual(receipt['path'], str(root))
                self.assertTrue(root.name.startswith('akasha-generation-' + prefix + '-'))
                self.assertTrue(root.is_dir())
                self.assertFalse(receipt['removed'])

    def test_reaped_load_error_preserves_logs_and_releases_partial_import(self):
        source = self.samples.parent
        self.enterContext(patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(source / 'scratch')))
        guard = self.enterContext(patch.object(workload.scratch, 'guard_consumers', return_value=set()))
        for driver in (runner, abandon):
            output = source / driver.__name__
            argv = [driver.__file__, __file__, str(source), str(output)]

            def fail_load(command, **options):
                self.assertEqual(command[2], '--load')
                self.assertEqual(options['timeout'], 180)
                database = Path(command[1])
                database.mkdir()
                (database / 'partial').write_text('partial import')
                if driver is runner:
                    self.assertEqual(options['stderr'], subprocess.STDOUT)
                    options['stdout'].write('progress\nfailed\n')
                    return subprocess.CompletedProcess(command, 1)
                return subprocess.CompletedProcess(command, 1, 'progress\n', 'failed\n')

            guard.reset_mock()
            self.show.side_effect = fail_load
            with self.subTest(driver=driver.__name__), patch.object(sys, 'argv', argv):
                with self.assertRaises(AssertionError) as raised:
                    driver.main()
                self.assertEqual(raised.exception.args, ('load',) if driver is runner else (('load', 'failed\n'),))
                self.assertEqual((output / 'load.log').read_text(), 'progress\nfailed\n')
                receipt = json.loads((output / 'cleanup.json').read_text())
                self.assertTrue(receipt['removed'] and receipt['removal_persistence_confirmed'])
                self.assertFalse(Path(receipt['path']).exists())
                self.assertFalse((output / 'result.json').exists())
                guard.assert_called_once()

    def test_oracle_and_abort_require_confirmed_controller_exit(self):
        source = self.samples.parent
        self.write(self.worker)
        self.enterContext(patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(source / 'scratch')))
        guard = self.enterContext(patch.object(workload.scratch, 'guard_consumers', return_value=set()))
        probe = self.enterContext(patch.object(subprocess, 'Popen'))
        # Probe and interpreter paths may coincide. The call site decides which can launch a service.
        self.enterContext(patch.object(sys, 'executable', str(Path(__file__).resolve())))
        self.enterContext(patch('builtins.print'))
        for driver, backend, timeout in [(oracle, 'helix', 300), (oracle, 'fallback', 300), (abort, 'abort', 180)]:
            for case in ['load-failed', 'timeout', 'failed', 'admitted-invalid', 'signaled-invalid', 'passed']:
                output = source / (backend + '-' + case)
                argv = [driver.__file__, __file__, str(source), str(output)]
                if driver is abort:
                    argv.insert(2, runner.__file__)
                else:
                    argv.append(backend)

                def spawn(command, **options):
                    self.assertNotEqual(Path(command[1]).name, 'run_generation.py')

                    def reply(code=0, data=None, error=''):
                        child = Mock(returncode=code)
                        child.poll.return_value = code
                        child.communicate.return_value = json.dumps(data), error
                        return child

                    if command[2] == '--load':
                        Path(command[1]).mkdir()
                        if case == 'load-failed':
                            (Path(command[1]) / 'partial').write_text('partial import')
                            return reply(1, error='native load failed')
                    if command[2] == '--generation':
                        blocked = dict(operation=dict(status='blocked', operation_id='11111111-1111-1111-1111-111111111111'))
                        return reply(1, error='INDEX_PROGRESS:' + json.dumps(blocked))
                    if command[2] == '--abort-index':
                        return reply(1)
                    if command[2] == '--oracle-verify-text':
                        if command[-1] != 'post-index-r1':
                            return reply(1, error='invalid verification identity')
                        return reply(data=dict(operation='--oracle-verify-text-post-index-r1', deadline_unix_ms=1))
                    return reply(data=dict(rows=[[8 if driver is abort else 2048]], commit_seq=2048))

                def run(command, **options):
                    self.assertEqual(Path(command[1]).name, 'run_generation.py')
                    self.assertEqual(options['timeout'], timeout)

                    def reply(code=0, error=''):
                        return subprocess.CompletedProcess(command, code, '', error)

                    name = Path(command[2]).stem
                    request = json.loads((output / (name + '.json')).read_text())
                    target = output / name
                    if name.startswith('invalid-') or request.get('operation_id') == 'invalid':
                        if case == 'admitted-invalid':
                            target.mkdir()
                        return reply(-9 if case == 'signaled-invalid' else 1, error='invalid verification identity')
                    if '--resume' in command:
                        return reply()
                    target.mkdir()
                    if case == 'timeout':
                        raise subprocess.TimeoutExpired(command, timeout)
                    if case == 'failed':
                        return reply(1, error='failed after admission')
                    database = Path(json.loads((output / 'admission.json').read_text())['temporary_root']) / 'database'
                    (target / 'state.json').write_text(json.dumps(dict(attempts=[self.attempt])))
                    if name == 'seed':
                        checkpoint = dict(completed=2048, total=2048, pid=42, start_ticks='111')
                        (database / 'oracle-seed-text-2048.json').write_text(json.dumps(checkpoint))
                    if name in {'verify', 'identified-controller'}:
                        identity = '-' + request['verification_id'] if 'verification_id' in request else ''
                        (database / f'oracle-verify-text{identity}-2048.json').write_text('{"completed":4096,"total":4096}')
                    if name == 'abort':
                        (database / 'index-abort-progress.json').write_text('{"status":{"operation":{"status":"aborted"}}}')
                    return reply()

                guard.reset_mock()
                probe.side_effect = spawn
                self.show.side_effect = run
                with self.subTest(backend=backend, case=case), patch.object(sys, 'argv', argv):
                    passed = case == 'passed'
                    if passed:
                        driver.main()
                        guard.assert_called_once()
                    elif case == 'load-failed':
                        with self.assertRaisesRegex(AssertionError, 'native load failed') as raised:
                            driver.main()
                        self.assertEqual(raised.exception.args, (('load', 'native load failed'),))
                        self.assertIn('native load failed', (output / 'load.log').read_text())
                        guard.assert_called_once()
                    else:
                        with self.assertRaises(subprocess.TimeoutExpired if case == 'timeout' else AssertionError) as raised:
                            driver.main()
                        self.assertIn('launcher exit unknown', raised.exception.__notes__[-1])
                        guard.assert_not_called()
                    receipt = json.loads((output / 'cleanup.json').read_text())
                    removed = passed or case == 'load-failed'
                    self.assertEqual(receipt['removed'], removed)
                    self.assertEqual(receipt['removal_persistence_confirmed'], removed)
                    self.assertEqual(Path(receipt['path']).exists(), not removed)
                    self.assertEqual((Path(receipt['path']) / 'database').exists(), not removed)
                    self.assertEqual((output / 'result.json').exists(), passed)

    def test_abandonment_cleanup_requires_a_confirmed_interruption(self):
        source = self.samples.parent
        (source / 'begin.json').write_text('{}')
        self.enterContext(patch.dict(os.environ, AKASHA_SCRATCH_ROOT=str(source / 'scratch')))
        self.enterContext(patch.object(workload.scratch, 'guard_consumers', return_value=set()))
        self.enterContext(patch.object(interruption, 'interrupt_worker'))
        self.enterContext(patch('builtins.print'))
        process = self.enterContext(patch.object(subprocess, 'Popen')).return_value
        process.wait.return_value = process.poll.return_value = -9
        for case in ['interrupted', 'coverage-failed', 'passed']:
            confirmed = case != 'interrupted'
            output = source / case
            argv = [abandon.__file__, __file__, str(source), str(output)]
            self.write(self.start, self.worker, self.native, *([self.exit] if confirmed else []))
            codes = iter([0, 0, 1, 1, 1, 0, 0, 1, 0, 1, 1, int(case == 'coverage-failed')])

            def run(command, **options):
                if command[0] == 'systemctl':
                    if command[2] == 'stop':
                        raise subprocess.TimeoutExpired(command, 60)
                    return subprocess.CompletedProcess(command, 0, 'inactive\n')
                if '--load' in command:
                    Path(command[1]).mkdir()
                    (output / 'interrupted').mkdir()
                    (output / 'interrupted/state.json').write_text(json.dumps(dict(attempts=[self.attempt])))
                reply = json.dumps(dict(effects='unknown', status='failed', rows=[[8]]))
                return subprocess.CompletedProcess(command, next(codes), reply, '')

            self.show.side_effect = run
            with self.subTest(case=case), patch.object(sys, 'argv', argv):
                if case == 'passed':
                    abandon.main()
                elif case == 'coverage-failed':
                    with self.assertRaisesRegex(AssertionError, 'coverage'):
                        abandon.main()
                else:
                    with self.assertRaisesRegex(ValueError, 'receipt') as raised:
                        abandon.main()
                    self.assertIn('generation service stop failed', raised.exception.__notes__[0])
                receipt = json.loads((output / 'cleanup.json').read_text())
                self.assertEqual(receipt['removed'], confirmed)
                self.assertEqual(receipt['removal_persistence_confirmed'], confirmed)
                self.assertEqual((Path(receipt['path']) / 'database').exists(), not confirmed)
                self.assertEqual((output / 'result.json').exists(), case == 'passed')
