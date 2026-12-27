#!/usr/bin/env python3
"""Verify owned text-history seeding, exact replay, validation and preflight refusal."""
import json
import pathlib
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2]))
from spikes.helix import generation_interruption as interruption
from spikes.helix.check_generation_workload import diagnostic_database
from spikes.helix.run_case import digest, publish


def main():
    binary, source, output = [pathlib.Path(p).resolve() for p in sys.argv[1:4]]
    backend = sys.argv[4] if len(sys.argv) == 5 else 'helix'
    assert backend in {'helix', 'fallback'} and len(sys.argv) in {4, 5}
    runner = pathlib.Path(__file__).with_name('run_generation.py').resolve()
    output.mkdir(mode=0o700)
    (output/'OWNER').write_text('akasha-otsuge MVP-003 owned oracle runner evidence\n')
    records, started = [], time.monotonic()
    units = []
    with diagnostic_database(output, units, prefix='akasha-oracle-runner-') as root:
        database=root/'database'
        (root/'OWNER').write_text('akasha-otsuge MVP-003 owned corpus import and database\n')
        publish(output/'admission.json',dict(binary_sha256=digest(binary),runner_sha256=digest(runner),
            harness_sha256=digest(__file__),interruption_sha256=digest(interruption.__file__),temporary_root=str(root)))
        def run(name, command, *, expected=0, direct=False, refused_output=None):
            if direct:
                result = interruption.run_probe(units, command, timeout=300)
            else:
                result = interruption.run_command(units, command, expected, timeout=300,
                    refused_output=refused_output, capture_output=True, text=True)
            (output/(name+'.log')).write_text(result.stdout+result.stderr)
            records.append(dict(name=name,command=command,exit=result.returncode))
            publish(output/'progress.json',dict(phase=name,completed=len(records),total=22 if backend=='fallback' else 10,elapsed_s=time.monotonic()-started))
            assert result.returncode==expected,(name,result.stderr)
            return result.stdout
        def config(name,op,count,verification_id=None):
            value=dict(op=op,generation=1,count=count)
            if verification_id is not None:value['verification_id']=verification_id
            request=output/(name+'.json');publish(request,value)
            path=output/(name+'.toml')
            path.write_text(f'''[run]
id = "{name}"
profile = "low"
seconds = 300
[paths]
binary = {json.dumps(str(binary))}
database = {json.dumps(str(database))}
request = {json.dumps(str(request))}
output = {json.dumps(str(output/name))}
[disk]
start_bytes = 81212254720
reserve_bytes = 36212254720
[reliability]
max_attempts = 1
''')
            return path
        run('load',[str(binary),str(database),'--load',str(source/'input.jsonl'),str(source/'manifest.json')],direct=True)
        for i,count in enumerate([0,1_000_001,True,'2048']):
            name='invalid-'+str(i)
            run(name,[sys.executable,str(runner),str(config(name,'seed_text',count))],
                expected=1, refused_output=output/name)
            assert not (output/name).exists()
        seed=config('seed','seed_text',2048)
        run('seed',[sys.executable,str(runner),str(seed)])
        checkpoint=json.loads((database/'oracle-seed-text-2048.json').read_text())
        state=json.loads((output/'seed/state.json').read_text())
        events=[json.loads(line) for line in pathlib.Path(state['attempts'][0]['log']).with_name('memory.jsonl').read_text().splitlines()]
        execution=next(row for row in events if row['event']=='executable')
        assert checkpoint['completed']==checkpoint['total']==2048
        assert checkpoint['pid']==execution['pid'] and checkpoint['start_ticks']==execution['start_ticks']
        publish(output/'seed-checkpoint.json',checkpoint)
        before=digest(output/'seed/state.json')
        run('completed-reuse',[sys.executable,str(runner),str(seed),'--resume'])
        assert digest(output/'seed/state.json')==before
        run('native-replay',[sys.executable,str(runner),str(config('native-replay','seed_text',2048))])
        run('verify',[sys.executable,str(runner),str(config('verify','verify_text',2048))])
        checkpoint=json.loads((database/'oracle-verify-text-2048.json').read_text())
        assert checkpoint['completed']==checkpoint['total'] and checkpoint['completed']>4000
        publish(output/'verify-checkpoint.json',checkpoint)
        if backend == 'fallback':
            status = output/'status.json';publish(status,dict(op='status'))
            count=run('count',[str(binary),str(database),'--authority',str(status)],direct=True)
            assert json.loads(count)['commit_seq']==2048
        else:
            count=run('count',[str(binary),str(database),"MATCH (c:Counter {key:'global'}) RETURN c.seq"],direct=True)
            assert json.loads(count)['rows']==[[2048]]
        assert len(records)==10
        if backend == 'fallback':
            identity = 'post-index-r1'
            verify = [str(binary),str(database),'--oracle-verify-text','2048',identity]
            first = json.loads(run('identified-native', verify, direct=True))
            second = json.loads(run('identified-native-reuse', verify, direct=True))
            assert first['operation'] == '--oracle-verify-text-' + identity
            assert first['deadline_unix_ms'] == second['deadline_unix_ms']
            identified = config('identified-controller','verify_text',2048,identity)
            run('identified-controller',[sys.executable,str(runner),str(identified)])
            checkpoint=json.loads((database/f'oracle-verify-text-{identity}-2048.json').read_text())
            assert checkpoint['completed']==checkpoint['total'] and checkpoint['completed']>4000
            publish(output/'identified-checkpoint.json',checkpoint)
            for value in ['', '../escape', 'has space', 123, 'a'*65]:
                name='invalid-identity-'+str(len(records))
                run(name,[sys.executable,str(runner),str(config(name,'verify_text',2048,value))],
                    expected=1, refused_output=output/name)
                assert 'invalid verification identity' in (output/(name+'.log')).read_text()
                assert not (output/name).exists()
            for value in ['', '../escape', 'has space', 'a'*65]:
                name='invalid-native-identity-'+str(len(records))
                run(name,[str(binary),str(database),'--oracle-verify-text','2048',value],expected=1,direct=True)
                assert 'invalid verification identity' in (output/(name+'.log')).read_text()
            assert len(records)==22
    publish(output/'result.json',dict(status='passed',records=records,seconds=time.monotonic()-started,
        exact_commits=2048,temporary_database_removed=True,not_tested=['full database history performance','power loss']))
    print(json.dumps(dict(status='passed',checks=len(records),seconds=time.monotonic()-started)))


if __name__ == '__main__':
    main()
