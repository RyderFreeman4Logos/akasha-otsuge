#!/usr/bin/env python3
"""Run real generation searches and durable text-only indexing under 100 clients."""
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import time
import uuid
from contextlib import ExitStack, contextmanager

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2]))
from scripts import cleanup_scratch as scratch
from spikes.helix.run_case import digest, scratch_environment, process_identity, publish, verify_requests


def completed_unit(database, directory):
    state = json.loads((directory / 'state.json').read_text())
    owner = json.loads((database / '.akasha-case-owner.json').read_text())
    runtime = state['runtime_id']
    if (state['phase'] != 'completed' or not re.fullmatch('[0-9a-f]{32}', runtime)
            or state['unit'] != 'akasha-case-' + runtime or owner['runtime_id'] != runtime
            or owner['output'] != str(directory) or state['identity']['database'] != str(database)
            or not isinstance(state['command'], list) or '--unit=' + state['unit'] not in state['command']):
        raise ValueError('nested case needs reconciliation before database cleanup')
    return state['unit']


def launch(units, command, log, samples, unit=None, *, timeout=None):
    units.append(None)  # An interrupted wait cannot attest that the controller returned.
    try:
        terminal = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, timeout=timeout)
    except (FileNotFoundError, PermissionError):
        units.pop()  # The launcher itself could not be executed.
        raise
    if terminal.returncode >= 0:
        units[-1] = (unit, samples, terminal.returncode)
    return terminal


@contextmanager
def direct_child(units, command, **options):
    # A direct probe needs no service check once reaped. Keep one outstanding
    # marker per child, including a contender running alongside its owner.
    units.append(None)
    try:
        child = subprocess.Popen(command, stderr=subprocess.PIPE, **options)
    except (FileNotFoundError, PermissionError):
        units.pop()
        raise
    failure = None
    try:
        yield child
    except BaseException as error:
        failure = error
        raise
    finally:
        try:
            if child.poll() is None:
                child.kill()
            child.communicate(timeout=10)
            units.pop()
        except Exception as error:
            if failure is None:
                raise
            failure.add_note(f'could not confirm exit of child {child.pid}: {error}')


def service_slice():
    group = subprocess.run(['systemctl', '--user', 'show', 'app.slice', '-p', 'ControlGroup', '--value'],
                           check=True, capture_output=True, text=True, timeout=10).stdout.strip()
    path = scratch.GROUPS / pathlib.Path(group).relative_to('/')
    if path.name != 'app.slice' or path.resolve(strict=True) != path:
        raise ValueError('invalid user service slice')
    return path


def check_services(database, units):
    if None in units:
        raise ValueError('launcher exit unknown')
    if not units:
        return
    parent = service_slice()
    for unit, samples, code in units:
        nested = unit is None
        if nested:
            unit = completed_unit(database, samples.parent)
        group = parent / (unit + '.service')
        # --collect can remove the unit and clear ControlGroup before we query it.
        # Only direct invocations pin app.slice before observer preflight.
        try:
            with samples.open() as stream:
                start = json.loads(stream.readline())
                child = json.loads(stream.readline())
        except FileNotFoundError:
            if nested or not code:
                raise
        else:
            if start['event'] != 'start' or start['command'][1] != str(database):
                raise ValueError('observer database changed')
            if child['event'] in {'executable', 'executable_unobserved'}:
                if child['cgroup'] != str(group):
                    raise ValueError('observer service cgroup changed')
            elif nested or not code or child['event'] != 'native_exit' or not child.get('spawn_error'):
                raise ValueError('missing observer service identity')
        status = subprocess.run(['systemctl', '--user', 'show', unit, '-p',
                                 'ActiveState,ControlGroup,MainPID,ControlPID,Job'],
                                check=True, capture_output=True, text=True, timeout=10)
        fields = dict(line.split('=', 1) for line in status.stdout.splitlines())
        if (fields['ActiveState'] not in {'inactive', 'failed'} or fields['Job']
                or fields['MainPID'] != '0' or fields['ControlPID'] != '0'
                or fields['ControlGroup'] not in {'', '/' + str(group.relative_to(scratch.GROUPS))}
                or scratch.live_members(group)):
            raise ValueError(f'{unit} has not stopped')


def retire(path, parent_fd, owner_fd, units):
    def verify_path():
        if (scratch.identity(path.parent) != scratch.identity(parent_fd)
                or scratch.identity(path.name, dir_fd=parent_fd) != scratch.identity(owner_fd)):
            raise ValueError('diagnostic database directory changed')
        scratch.private_directory(path)

    verify_path()
    check_services(path / 'database', units)
    mount = scratch.active_mount(parent_fd)
    # The creating controller still pins this private fixture and has reaped its
    # launchers and checked every service. Never apply this to a deferred run.
    refs = scratch.guard_consumers(path, mount, deferred=False, owner_fd=owner_fd)
    for remove in (False, True):
        verify_path()
        scratch.tree(owner_fd, mount, os.fstat(parent_fd).st_dev, refs, remove)
    verify_path()
    os.rmdir(path.name, dir_fd=parent_fd)


@contextmanager
def diagnostic_database(output, units, *, prefix='akasha-generation-workload-'):
    if 'AKASHA_SCRATCH_ROOT' in os.environ:
        root = pathlib.Path(os.environ['AKASHA_SCRATCH_ROOT'])
        scratch.private_directory(root, create=True)
    else:
        root = pathlib.Path(tempfile.gettempdir()).resolve(strict=True)
    with ExitStack() as handles:
        parent = os.open(root, scratch.DIRECTORY)
        handles.callback(os.close, parent)
        path = root / (prefix + uuid.uuid4().hex)
        os.mkdir(path.name, 0o700, dir_fd=parent)
        outcome = dict(path=str(path), removed=False, removal_persistence_confirmed=False)
        owner = failure = None
        try:
            owner = scratch.pin_empty(path, parent, handles)
            yield path
        except BaseException as error:
            failure = error
            raise
        finally:
            try:
                if owner is None:
                    raise ValueError('diagnostic directory identity not pinned')
                retire(path, parent, owner, units)
                outcome['removed'] = True
                # The receipt may be on another filesystem. Persist the removal here first.
                os.fsync(parent)
                outcome['removal_persistence_confirmed'] = True
            except Exception as error:
                outcome['reason'] = str(error)
            try:
                publish(output / 'cleanup.json', outcome)
                if not outcome['removed']:
                    raise RuntimeError(f'diagnostic database retained: {outcome}')
                if not outcome['removal_persistence_confirmed']:
                    raise RuntimeError(f'diagnostic database removed, persistence unconfirmed: {outcome}')
            except Exception as error:
                if failure is None:
                    raise
                failure.add_note(str(error))


def main():
    binary, source = [pathlib.Path(p).resolve(strict=True) for p in sys.argv[1:3]]
    output = pathlib.Path(sys.argv[3]).resolve()
    backend = sys.argv[4] if len(sys.argv) >= 5 else 'helix'
    rebuild = len(sys.argv) == 6
    assert backend in {'helix', 'fallback'} and len(sys.argv) in {4, 5, 6}
    assert not rebuild or (backend == 'fallback' and sys.argv[5] == '--rebuild')
    total = 11 if rebuild else 9
    output.mkdir(mode=0o700)
    (output / 'OWNER').write_text('akasha-otsuge MVP-003 generation workload receipts\n')
    assert source.stat().st_size < 4 * 1024**2
    rows = [json.loads(line) for line in source.read_text().splitlines()]
    assert len(rows) == 8 and {r['partition'] for r in rows} == {f'p{i}' for i in range(8)}
    rows += [dict(key=f'fixture:text:{i}', partition=f'p{i}', body=f'Synthetic unvectorized diagnostic {i}; excluded from corpus scale.') for i in range(8)]
    if rebuild:
        rows += [{**row, 'key':f'fixture:correction:{i}'} for i, row in enumerate(rows[8:16])]
    data = b''.join((json.dumps(row, separators=(',', ':')) + '\n').encode() for row in rows)
    prepared = output / 'input.jsonl'
    prepared.write_bytes(data)
    identity = dict(model='text-embedding-3-large', repository='Qdrant/dbpedia-entities-openai3-text-embedding-3-large-1536-1M', revision='4a9731217921bc476a0f03544f11f22ae4903fa5', precomputed_at='2024-02', precision='float32')
    fingerprint = hashlib.sha256(json.dumps(identity, sort_keys=True, separators=(',', ':')).encode()).hexdigest()
    bundle = dict(model=identity['model'], model_fingerprint=fingerprint, dimension=1536, chunker='source-document-v1', schema=1)
    manifest = output / 'manifest.json'
    manifest.write_text(json.dumps(dict(dimensions=1536, embedding_model=identity['model'], precomputed_at='2024-02 (publisher)', chunk_bytes=65536, synthetic_text_documents=len(rows)-8, corpus=dict(documents=len(rows), vectors=8, prepared_bytes=len(data), prepared_sha256=hashlib.sha256(data).hexdigest(), indexed_body_utf8_bytes=sum(len(r['body'].encode()) for r in rows), inputs=[dict(file='vectors-00000.parquet', repository=identity['repository'], revision=identity['revision'])]))))
    fixture = output / 'queries.json'
    fixture.write_text(json.dumps(dict(source_sha256=digest(manifest), corpus_manifest_sha256=digest(manifest), model=identity['model'], dimension=1536, queries=[dict(key=r['key'], partition=r['partition'], term=max(re.findall(r'[A-Za-z]{4,}', r['body']), key=len), memory=1_000_000+i, body_sha256=hashlib.sha256(r['body'].encode()).hexdigest(), embedding=r.get('embedding', []), text_only='embedding' not in r) for i, r in enumerate(rows[:16])])))
    corrections = output / 'corrections.json'
    if rebuild:
        corrections.write_text(json.dumps([dict(memory=1_000_016+i, scope=i, key=r['key'], body=r['body'], query_index=8+i) for i,r in enumerate(rows[16:])]))
    records, units = [], []
    started = time.monotonic()
    with diagnostic_database(output, units) as temporary:
        (temporary / 'OWNER').write_text('akasha-otsuge MVP-003 owned corpus import and database\n' if backend == 'fallback' else 'akasha-otsuge MVP-003 disposable generation workload database\n')
        database = temporary / 'database'
        observer = pathlib.Path(__file__).resolve().parents[1] / 'measure.py'
        admission = dict(binary_sha256=digest(binary), harness_sha256=digest(__file__), source_sha256=digest(source), temporary_root=str(temporary), controller=process_identity(os.getpid()))
        publish(output / 'admission.json', admission)

        def invoke(name, args):
            unit = 'akasha-gen-work-' + uuid.uuid4().hex
            samples = output / (name+'-memory.jsonl')
            command = ['systemd-run', '--user', '--quiet', '--wait', '--pipe', '--collect', '--slice=app.slice', '--unit='+unit, *scratch_environment(), '-p', 'MemoryMax=671088640', '-p', 'MemorySwapMax=0', '-p', 'RuntimeMaxSec=7200', '-p', 'Environment=AKASHA_SPIKE_PROFILE=low', '-p', 'Environment=AKASHA_SPIKE_DISK_RESERVE_BYTES=36212254720', sys.executable, str(observer), str(samples), str(binary), str(database), *args]
            if backend == 'fallback':
                position = command.index(sys.executable)
                command[position:position] = ['-p', 'LimitNOFILE=8192', '-p', 'Environment=LANCE_CPU_THREADS=2',
                    '-p', 'Environment=LANCE_FTS_NUM_SHARDS=1', '-p', 'Environment=LANCE_FTS_PARTITION_SIZE=32',
                    '-p', 'Environment=LANCE_DEFAULT_IO_BUFFER_SIZE=16777216', '-p', 'Environment=LANCE_SHUFFLE_BATCH_BYTES=16777216',
                    '-p', 'Environment=LANCE_SHUFFLE_MAX_PRELOADED_OFFSETS_BYTES=0']
            publish(output / 'progress.json', dict(phase=name, completed=len(records), total=total, elapsed_s=time.monotonic()-started, child_progress=str(database / 'generation-1-catch-up.json')))
            with (output / (name+'.log')).open('x') as log:
                terminal = launch(units, command, log, samples, unit)
            record = dict(name=name, command=command, exit=terminal.returncode)
            records.append(record)
            publish(output / 'commands.json', records)
            assert terminal.returncode == 0, (name, terminal.returncode)
            return json.loads((output / (name+'.log')).read_text().splitlines()[-1])

        def request(name, value):
            path = output / (name+'.json')
            path.write_text(json.dumps(value))
            return invoke(name, ['--generation', str(path)])

        invoke('load', ['--load', str(prepared), str(manifest)])
        invoke('seed-text', ['--oracle-seed-text', '4096'])
        request('begin', dict(op='begin_corpus', generation=1, bundle=bundle, manifest=str(manifest)))
        request('backfill', dict(op='backfill', generation=1, waves=2))
        request('build', dict(op='build', generation=1))
        caught = request('catch-up', dict(op='catch_up', generation=1, waves=4096))
        if backend == 'fallback':
            assert caught['text']['watermark'] == caught['vector']['watermark'] == 4096 and caught['done']
        else:
            assert caught['text'] == caught['vector'] == 4096 and caught['remaining'] == 0
        request('activate', dict(op='activate', generation=1))
        invoke('verify-text', ['--oracle-verify-text', '4096'])
        if rebuild:
            request('begin-next', dict(op='begin_corpus', generation=2, bundle={**bundle, 'schema': 2}, manifest=str(manifest)))
            request('backfill-next', dict(op='backfill', generation=2, waves=2))
        rebuild_setting = 'rebuild_generation = 2\n' if rebuild else ''
        correction_setting = 'corrections = ' + json.dumps(str(corrections)) + '\n' if rebuild else ''
        config = output / 'case.toml'
        config.write_text(f'''[run]
id = "generation-work-{uuid.uuid4().hex[:12]}"
profile = "low"
phase = "steady"
seconds = {160 if rebuild else 60}
diagnostic = true
generation = 1
{rebuild_setting}[paths]
binary = {json.dumps(str(binary))}
database = {json.dumps(str(database))}
fixture = {json.dumps(str(fixture))}
output = {json.dumps(str(output / 'case'))}
corpus_manifest = {json.dumps(str(manifest))}
{correction_setting}\
[disk]
start_bytes = 36212254720
reserve_bytes = 36212254720
[reliability]
max_attempts = 1
''')
        with (output / 'case-controller.log').open('x') as log:
            terminal = launch(units, [sys.executable, str(pathlib.Path(__file__).with_name('run_case.py')), str(config)],
                              log, output / 'case/memory.jsonl')
        assert terminal.returncode == 0, ('case', terminal.returncode)
        state = json.loads((output / 'case/state.json').read_text())
        oracle = state['result']['content_oracle']
        assert oracle['text_only_current_checks'] > 0 and oracle['text_only_bm25_checks'] > 0
        assert oracle['text_only_current_partitions'] == [f'p{i}' for i in range(8)]
        assert oracle['text_only_bm25_partitions'] == [f'p{i}' for i in range(8)]
        assert oracle['search_checks']['ann'] > 0
        derived = state['result']['engine']['snapshot']['derived']
        assert derived['remaining'] == 0 and derived['text'] == derived['vector'] == derived['committed']
        rebuild_controls = []
        if rebuild:
            assert oracle['corpus_correction_checks'] == 32
            assert oracle['corpus_correction_scopes'] == list(range(8))
            state_hash = digest(output/'case/state.json')
            for source, expected_error in [(corrections, 'immutable case identity changed'),
                    (output/'case/corrections.json', 'admitted correction source changed')]:
                original_source = source.read_bytes()
                try:
                    source.write_bytes(original_source+b'\n')
                    rejected = subprocess.run([sys.executable, str(pathlib.Path(__file__).with_name('run_case.py')),
                        str(config), '--resume'], capture_output=True, text=True, timeout=30)
                    assert rejected.returncode != 0 and expected_error in rejected.stderr
                    assert digest(output/'case/state.json') == state_hash
                    rebuild_controls.append(dict(mutation='correction source '+source.name, rejection=expected_error))
                finally:
                    source.write_bytes(original_source)
            reused = subprocess.run([sys.executable, str(pathlib.Path(__file__).with_name('run_case.py')),
                str(config), '--resume'], capture_output=True, text=True, timeout=30)
            assert reused.returncode == 0 and json.loads(reused.stdout) == state['result']
            assert digest(output/'case/state.json') == state_hash
            path = output / 'case/runtime/rebuild.json'
            original = path.read_bytes()
            report = json.loads(original)
            assert report['status'] == 'passed' and report['ready']
            for patch in [dict(generation=1), dict(active_generation=2), dict(ready=False),
                          dict(start_seq=report['end_seq']), dict(end_seq=report['start_seq']),
                          dict(start_seq=0), dict(status='failed', error='')]:
                try:
                    path.write_text(json.dumps({**report, **patch}))
                    try:
                        verify_requests(output / 'case')
                    except ValueError as error:
                        rebuild_controls.append(dict(mutation=patch, rejection=str(error)))
                    else:
                        raise AssertionError(('rebuild evidence mutation accepted', patch))
                finally:
                    path.write_bytes(original)
            assert digest(path) == state['result']['artifact_sha256']['runtime/rebuild.json']
            requests = output / 'case/runtime/requests.jsonl'
            original_requests = requests.read_bytes()
            try:
                rows = [json.loads(line) for line in original_requests.splitlines()]
                wrong = next(row for row in rows if row['status'] == 'success' and row['operation'] in {'bm25', 'ann'})
                wrong['receipt']['validation']['generation'] = 2
                requests.write_text(''.join(json.dumps(row) + '\n' for row in rows))
                try:
                    verify_requests(output / 'case')
                except ValueError as error:
                    rebuild_controls.append(dict(mutation='search claims candidate generation', rejection=str(error)))
                else:
                    raise AssertionError('foreign-generation search receipt accepted')
            finally:
                requests.write_bytes(original_requests)
            assert digest(requests) == state['result']['artifact_sha256']['runtime/requests.jsonl']
    publish(output / 'result.json', dict(status='passed_diagnostic_only', binary_sha256=admission['binary_sha256'], commands=records, case=state['result'], rebuild_controls=rebuild_controls, seconds=time.monotonic()-started, not_tested=['full scale', '30-minute profiles', 'vectorized candidate corrections'] + ([] if rebuild else ['concurrent rebuild', 'corpus corrections'])))
    publish(output / 'progress.json', dict(phase='completed', completed=total, total=total, elapsed_s=time.monotonic()-started, eta_s=0))
    print(json.dumps(dict(status='passed', seconds=time.monotonic()-started)))


if __name__ == '__main__':
    main()
