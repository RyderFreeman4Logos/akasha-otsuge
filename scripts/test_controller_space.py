import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

from spikes.helix import run_case

with patch.dict(sys.modules, run_case=run_case):
    from spikes.helix import import_corpus, run_generation


class ControllerSpace(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.binary = self.root / 'probe'
        self.binary.write_bytes(b'fixture')
        self.output = self.root / 'run'
        self.stopped = []
        self.unit_collected = False
        self.polls = None
        self.wait_timeout = False

        def command(args, **kwargs):
            if args[0] == 'cp':
                return shutil.copyfile(*args[-2:])
            self.assertEqual(args[:3], ['systemctl', '--user', 'stop'])
            self.stopped.append(args[3])
            if self.unit_collected:
                raise subprocess.CalledProcessError(1, args)

        self.enterContext(patch.object(subprocess, 'run', side_effect=command))
        self.spawn = self.enterContext(patch.object(subprocess, 'Popen'))
        self.enterContext(patch.object(shutil, 'disk_usage', return_value=Mock(free=1 << 50)))
        self.sleep = self.enterContext(patch.object(time, 'sleep'))
        self.enterContext(patch('builtins.print'))

    def run_controller(self, script, args, probe, reason, reserve):
        children = [Mock(returncode=1) for _ in range(2 if script is import_corpus else 1)]
        for child in children:
            child.poll.return_value = None
            if self.polls:
                child.poll.side_effect = self.polls
            if self.wait_timeout:
                child.wait.side_effect = subprocess.TimeoutExpired('systemd-run', 120)
        self.spawn.side_effect = children
        with (patch.object(sys, 'argv', ['controller', *map(str, args)]),
              patch.object(script, 'available_bytes', side_effect=probe)):
            self.assertEqual(script.main(), 1)
        state = json.loads((self.output / 'state.json').read_text())
        self.assertIn(reason, state['result']['failure'])
        if self.wait_timeout:
            self.assertIn('timed out', state['result']['failure'])
        self.assertEqual(state['result']['status'], 'failed')
        attempt, = state['attempts']
        self.assertEqual(self.stopped, attempt['units'] if script is import_corpus else [attempt['unit']])
        for child in children:
            child.wait.assert_called_once()
        progress = json.loads((self.output / 'progress.json').read_text())
        self.assertEqual(progress['free_bytes'], reserve)

    def import_args(self):
        data = Path(import_corpus.__file__).resolve().parents[1] / 'data'
        hashes = {name: run_case.digest(data / name) for name in ('download.py', 'prepare_corpus.py', 'sources.json')}
        manifest = self.root / 'manifest.json'
        manifest.write_text(json.dumps({'code_sha256': hashes, 'corpus': {'documents': 1}}))
        return [self.root, manifest, self.output, self.binary, sys.executable]

    def check_import(self, constrained, last, reason, *, remove_database=False):
        reserve = 2 * 45_000_000_000 + run_generation.MIN_RESERVE
        database = self.output / 'database'

        def tick(_):
            if self.sleep.call_count == 1:
                database.mkdir()  # The loader creates this directory after launch.
            if self.sleep.call_count == 2 and remove_database:
                database.rmdir()
            if self.sleep.call_count > 2:
                raise RuntimeError('continued after quota failure')

        self.sleep.side_effect = tick
        limited = Mock(side_effect=[reserve, last])

        def probe(path):
            if not path.is_dir():
                raise FileNotFoundError(path)
            if self.sleep.call_count and path == constrained:
                return limited()
            return 1 << 50

        self.run_controller(import_corpus, self.import_args(), probe, reason, reserve)

    def interrupted_import(self):
        self.check_import(self.output, 0, 'disk reservation reached')
        self.spawn.reset_mock()
        self.enterContext(patch.object(import_corpus, 'require_stopped'))
        self.enterContext(patch.object(sys, 'argv', ['controller', *map(str, self.import_args()), '--resume']))
        return self.output / 'state.json'

    def test_import_new_directory_quota_applies_before_copy_or_adoption(self):
        self.spawn.side_effect = OSError('unexpected launch')
        reserve = 2 * 45_000_000_000 + run_generation.MIN_RESERVE
        for extra, options in [(75_000_000_000, []), (1024**3, ['--adopt-run', 'prior'])]:
            self.output = self.root / f'run-{extra}'

            def probe(path):
                return reserve + extra - 1 if path == self.output else 1 << 50

            with (self.subTest(options=options),
                  patch.object(sys, 'argv', ['controller', *map(str, self.import_args()), *options]),
                  patch.object(import_corpus, 'available_bytes', side_effect=probe),
                  patch.object(import_corpus, 'adopt_database') as adopt):
                with self.assertRaisesRegex(ValueError, 'controller headroom'):
                    import_corpus.main()
                self.assertFalse(self.output.exists())
                adopt.assert_not_called()
                self.spawn.assert_not_called()

    def test_import_still_needs_authority_space_after_copy(self):
        reserve = 2 * 45_000_000_000 + run_generation.MIN_RESERVE

        def probe(path):
            return reserve + 1 if path == self.output and (path / 'probe').exists() else 1 << 50

        self.spawn.side_effect = OSError('unexpected launch')
        with (patch.object(sys, 'argv', ['controller', *map(str, self.import_args())]),
              patch.object(import_corpus, 'available_bytes', side_effect=probe),
              self.assertRaisesRegex(ValueError, 'controller headroom')):
            import_corpus.main()
        self.spawn.assert_not_called()

    def test_import_quota_probe_cannot_transfer_ownership_to_a_replacement(self):
        def probe(path):
            if path == self.output:
                path.rename(self.root / f'original-{free}')
                path.mkdir()
                return free
            return 1 << 50

        self.spawn.side_effect = OSError('unexpected launch')
        for free, reason in ((0, 'controller headroom'), (1 << 50, 'directory changed')):
            self.output = self.root / f'run-{free}'
            with (self.subTest(free=free),
                  patch.object(sys, 'argv', ['controller', *map(str, self.import_args())]),
                  patch.object(import_corpus, 'available_bytes', side_effect=probe),
                  self.assertRaisesRegex(ValueError, reason)):
                import_corpus.main()
            self.assertEqual(list(self.output.iterdir()), [])
            self.spawn.assert_not_called()

    def test_import_new_directory_probe_failure_preserves_unexpected_files(self):
        other = self.output / 'other'

        def probe(path):
            if path == self.output:
                other.write_text('keep')
                raise OSError('quota unavailable')
            return 1 << 50

        with (patch.object(sys, 'argv', ['controller', *map(str, self.import_args())]),
              patch.object(import_corpus, 'available_bytes', side_effect=probe),
              self.assertRaisesRegex(OSError, 'quota unavailable')):
            import_corpus.main()
        self.assertEqual(other.read_text(), 'keep')
        self.spawn.assert_not_called()

    def test_import_resume_checks_control_quota_before_recovering_adoption_or_prefix(self):
        state_path = self.interrupted_import()
        state = json.loads(state_path.read_text())
        for adoption in (None, {'complete': False}):
            state['adoption'] = adoption
            state_path.write_text(json.dumps(state))
            with (self.subTest(adoption=adoption),
                  patch.object(import_corpus, 'available_bytes', return_value=0) as free,
                  patch.object(import_corpus, 'adopt_database') as adopt,
                  patch.object(import_corpus, 'check_resume_space', return_value={}) as prefix):
                with self.assertRaisesRegex(ValueError, 'controller headroom'):
                    import_corpus.main()
                free.assert_called_once_with(self.output)
                adopt.assert_not_called()
                prefix.assert_not_called()
                self.assertEqual(json.loads(state_path.read_text()), state)
                self.spawn.assert_not_called()

    def test_import_control_quota_can_drop_during_database_check(self):
        self.check_import_after_database_probe(replace=False)

    def test_import_rejects_replaced_directory_before_transfer_or_launch(self):
        self.check_import_after_database_probe(replace=True)

    def check_import_after_database_probe(self, *, replace):
        state_path = self.interrupted_import()
        saved = state_path.read_bytes()
        database = self.output / 'database'
        destination = self.root / 'new'
        destination.mkdir()
        prior = json.loads(saved)
        (database / 'import-progress.json').write_text('{}')
        for target in (destination, self.output):
            checked = False
            moved = self.root / ('old-' + target.name)

            def probe(path):
                nonlocal checked
                if path == database:
                    checked = True
                if path == target and checked:
                    if not replace:
                        return 0
                    path.rename(moved)
                    path.mkdir()
                return 1 << 50

            with self.subTest(target=target), patch.object(import_corpus, 'available_bytes', side_effect=probe):
                with self.assertRaisesRegex(ValueError, 'directory changed' if replace else 'controller headroom'):
                    if target == self.output:
                        import_corpus.main()
                    else:
                        import_corpus.adopt_database(target, dict(identity=prior['identity']), {}, self.output)
                if replace:
                    self.assertEqual(list(target.iterdir()), [])
                source = moved if replace and target == self.output else self.output
                self.assertTrue((source / 'database').is_dir())
                self.assertEqual((source / 'state.json').read_bytes(), saved)
                self.spawn.assert_not_called()

    def test_completed_import_rechecks_artifacts_without_space_probe(self):
        state_path = self.interrupted_import()
        state = json.loads(state_path.read_text())
        state['phase'] = 'completed'
        state['result']['status'] = 'passed'
        state_path.write_text(json.dumps(state))
        with patch.object(import_corpus, 'available_bytes', side_effect=AssertionError('unexpected probe')):
            self.assertEqual(import_corpus.main(), 0)
            self.assertEqual(json.loads(state_path.read_text()), state)
            log = self.output / state['attempts'][0]['id'] / 'producer.log'
            log.write_text('altered')
            with self.assertRaisesRegex(ValueError, 'completed import artifact changed'):
                import_corpus.main()
        self.spawn.assert_not_called()

    def test_import_new_database_quota(self):
        self.check_import(self.output / 'database', 0, 'disk reservation reached')

    def test_import_controller_quota(self):
        self.check_import(self.output, 0, 'disk reservation reached')

    def test_import_existing_database_probe_error(self):
        self.check_import(self.output / 'database', FileNotFoundError('quota counter missing'), 'quota counter missing')

    def test_import_launchers_exit_during_quota_probe(self):
        self.polls = [None, None, 1]
        self.check_import(self.output / 'database', 0, 'disk reservation reached')

    def test_import_collected_unit_preserves_quota_failure(self):
        self.unit_collected = True
        self.check_import(self.output, 0, 'disk reservation reached')

    def test_import_database_disappears_after_creation(self):
        database = self.output / 'database'
        self.check_import(database, 0, str(database), remove_database=True)

    def check_generation(self, last, reason):
        (self.root / 'OWNER').write_text(import_corpus.OWNER)
        database = self.root / 'database'
        database.mkdir()
        request = self.root / 'request.json'
        request.write_text('{"op":"backfill","generation":1}')
        config = self.root / 'config.toml'
        reserve = run_generation.MIN_RESERVE
        config.write_text(f'''[run]
id="fixture"
profile="low"
seconds=30
[paths]
binary="{self.binary}"
database="{database}"
request="{request}"
output="{self.output}"
[disk]
start_bytes={reserve + 1}
reserve_bytes={reserve}
[reliability]
max_attempts=1
''')
        self.sleep.side_effect = [None, RuntimeError('continued after quota failure')]
        readings = Mock(side_effect=[1 << 50, reserve, last])

        def probe(path):
            self.assertEqual(path, database)
            return readings()

        self.run_controller(run_generation, [config], probe, reason, reserve)

    def test_generation_quota(self):
        self.check_generation(run_generation.MIN_RESERVE - 1, 'generation disk reservation reached')

    def test_generation_probe_error(self):
        self.check_generation(ValueError('qgroup unavailable'), 'qgroup unavailable')

    def test_generation_exits_while_stopping_after_probe_error(self):
        self.unit_collected = True
        self.check_generation(ValueError('qgroup unavailable'), 'qgroup unavailable')

    def test_generation_launcher_exits_during_quota_probe(self):
        self.polls = [None, None, 1]
        self.check_generation(ValueError('qgroup unavailable'), 'qgroup unavailable')

    def test_generation_launcher_fails_before_second_probe(self):
        self.polls = [None, 1]
        self.check_generation(run_generation.MIN_RESERVE, 'generation process failed: 1')

    def test_generation_wait_timeout_preserves_probe_error(self):
        self.wait_timeout = True
        self.check_generation(ValueError('qgroup unavailable'), 'qgroup unavailable')

    def test_generation_resume_seals_late_logs_after_confirming_stop(self):
        self.unit_collected = self.wait_timeout = True
        self.check_generation(ValueError('qgroup unavailable'), 'qgroup unavailable')
        state_path = self.output / 'state.json'
        state = json.loads(state_path.read_text())
        attempt, = state['attempts']
        log = Path(attempt['log'])
        log.write_text('late write')
        memory = log.with_name('memory.jsonl')
        memory.write_text('{"event":"exit","code":1}\n')
        config = str(self.root / 'config.toml')
        child = Mock(returncode=1)
        child.poll.return_value = 1
        self.spawn.side_effect = [child]
        self.unit_collected = False
        with (patch.object(sys, 'argv', ['controller', config, '--resume']),
              patch.object(run_generation, 'process_identity', return_value=dict(pid=1, start_ticks='0', state='Z')),
              patch.object(run_generation, 'available_bytes', return_value=1 << 50),
              patch.object(subprocess, 'run') as systemctl):
            systemctl.return_value.stdout = 'active'
            with self.assertRaisesRegex(ValueError, 'unit is still live'):
                run_generation.main()
            self.assertEqual(self.spawn.call_count, 1)
            systemctl.return_value.stdout = 'inactive'
            self.assertEqual(run_generation.main(), 1)
            resumed = json.loads(state_path.read_text())
            self.assertEqual(len(resumed['attempts']), 2)
            for path in (log, memory):
                key = str(path.relative_to(self.output))
                self.assertEqual(resumed['result']['artifact_sha256'][key], run_case.digest(path))
            log.write_text('changed after stop')
            with self.assertRaisesRegex(ValueError, 'operation artifact changed'):
                run_generation.main()
