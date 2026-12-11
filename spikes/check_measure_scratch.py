#!/usr/bin/env python3
"""Native scratch stays beside its receipts and is removed after success or failure."""
import json
import os
import pathlib
import subprocess
import sys
import uuid

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent / "helix"))
from run_case import scratch_environment


def main():
    output = pathlib.Path(sys.argv[1]).resolve()
    output.mkdir(mode=0o700)
    (output / 'OWNER').write_text('akasha-otsuge MVP-003 observer scratch regression\n')
    child = '''import json,pathlib,subprocess,sys,tempfile
scratch=pathlib.Path(tempfile.gettempdir())
assert scratch.parent==pathlib.Path(sys.argv[1]),str(scratch)
(scratch/'payload').write_bytes(b'x'*1048576)
reply=dict(scratch=str(scratch))
if sys.argv[2]=='descendant':
 process=subprocess.Popen([sys.executable,'-c','import time;time.sleep(30)'])
 reply['descendant']=process.pid
 reply['start_ticks']=pathlib.Path(f'/proc/{process.pid}/stat').read_text().rsplit(')',1)[1].split()[19]
 print(json.dumps(reply),flush=True)
 raise SystemExit(0)
print(json.dumps(reply),flush=True)
raise SystemExit(int(sys.argv[2]))
'''
    records = []
    for mode, expected in [('0', 0), ('7', 7), ('descendant', 1)]:
        root = output / ('configured-root' if mode == '7' else '.akasha-scratch')
        unit = 'akasha-scratch-test-' + uuid.uuid4().hex
        samples = output / f'{mode}.jsonl'
        os.environ["AKASHA_SCRATCH_TTL_SECONDS"] = "0"
        if mode == '7':
            os.environ["AKASHA_SCRATCH_ROOT"] = str(root)
        else:
            os.environ.pop("AKASHA_SCRATCH_ROOT", None)
        command = ['systemd-run', '--user', '--quiet', '--wait', '--pipe', '--collect',
                   '--unit=' + unit, *scratch_environment(), '-p', 'MemoryMax=134217728', '-p', 'MemorySwapMax=0',
                   '-p', 'RuntimeMaxSec=30', '-p', 'Environment=TMPDIR=/tmp',
                   sys.executable, str(pathlib.Path(__file__).with_name('measure.py')),
                   str(samples), sys.executable, '-c', child, str(root), mode]
        result = subprocess.run(command, capture_output=True, timeout=60)
        (output / f'{mode}.stdout').write_bytes(result.stdout)
        (output / f'{mode}.stderr').write_bytes(result.stderr)
        events = [json.loads(line) for line in samples.read_text().splitlines()]
        records.append(dict(unit=unit, command=command, exit=result.returncode, expected=expected))
        (output / 'commands.json').write_text(json.dumps(records, indent=2) + '\n')
        assert events[-1]['event'] == 'exit' and events[-1]['code'] == expected, events[-1]
        assert events[-2]['event'] == 'native_exit' and events[-2]['native_code'] == (7 if mode == '7' else 0)
        reply = json.loads(result.stdout)
        scratch = pathlib.Path(reply['scratch'])
        assert scratch.parent == root and scratch.parent.stat().st_dev == output.stat().st_dev, scratch
        assert events[0]['native_environment']['TMPDIR'] == str(scratch)
        state = subprocess.run(['systemctl', '--user', 'is-active', unit], capture_output=True, text=True)
        assert state.stdout.strip() in {'inactive', 'unknown', 'failed'}, state.stdout
        if mode == 'descendant':
            assert not events[-1]['scratch_cleanup']['removed'] and scratch.exists()
            assert reply['descendant'] in events[-1]['scratch_cleanup']['live_pids']
            stat = pathlib.Path(f"/proc/{reply['descendant']}/stat")
            if stat.exists():
                fields = stat.read_text().rsplit(')', 1)[1].split()
                assert fields[19] != reply['start_ticks'] or fields[0] in {'Z', 'X'}
            collector = pathlib.Path(__file__).resolve().parents[1] / 'scripts/cleanup_scratch.py'
            report = subprocess.check_output([sys.executable, str(collector), '--root', str(root)], text=True)
            row = next(row for row in map(json.loads, report.splitlines()) if row['path'] == str(scratch))
            assert not row['removed'] and scratch.exists(), row
            if row.get('eligible'):
                report = subprocess.check_output([sys.executable, str(collector), '--root', str(root),
                                                  '--apply'], text=True)
                assert any(json.loads(line)['removed'] for line in report.splitlines())
            else:
                # The host may hide unrelated same-UID descriptors. The fixture owns
                # this single known file and verifies its service stopped above.
                assert any(reason in row['reason'] for reason in ('Permission denied', 'without its owner')), row
                (scratch / 'payload').unlink()
                scratch.rmdir()
                (root / 'leases' / (scratch.name + '.json')).unlink()
        else:
            assert events[-1]['scratch_cleanup']['removed'] and not scratch.exists()
    # Model /proc/exe disappearing before exit_notify makes the child waitable.
    fast = output / 'fast-exit.jsonl'
    barrier = output / 'fast-exit-barrier'
    shim = """import builtins,pathlib,runpy,sys
barrier, observer = sys.argv[1:3]
sys.argv = sys.argv[2:]
original = builtins.open
def observe(name, *args, **kwargs):
    if str(name).startswith('/proc/') and str(name).endswith('/exe'):
        pathlib.Path(barrier).touch()
        raise FileNotFoundError(name)
    return original(name, *args, **kwargs)
builtins.open = observe
runpy.run_path(observer, run_name='__main__')
"""
    worker = """import pathlib,sys,time
while not pathlib.Path(sys.argv[1]).exists():
    time.sleep(0.01)
time.sleep(0.1)
raise SystemExit(7)
"""
    raced = subprocess.run(
        ['systemd-run', '--user', '--quiet', '--wait', '--pipe', '--collect',
         '-p', 'MemoryMax=134217728', '-p', 'MemorySwapMax=0', '-p', 'RuntimeMaxSec=12',
         sys.executable, '-c', shim, str(barrier), str(pathlib.Path(__file__).with_name('measure.py')),
         str(fast), sys.executable, '-c', worker, str(barrier)], capture_output=True, timeout=20)
    fast_events = [json.loads(line) for line in fast.read_text().splitlines()]
    assert raced.returncode == 7 and any(e['event'] == 'executable_unobserved' for e in fast_events), fast_events
    assert fast_events[-1]['native_code'] == 7 and fast_events[-1]['scratch_cleanup']['removed']
    records.append(dict(case="unobserved-executable-terminal-receipt", exit=raced.returncode))
    missing = output / 'missing-command.jsonl'
    failed = subprocess.run(
        ['systemd-run', '--user', '--quiet', '--wait', '--pipe', '--collect',
         '-p', 'MemoryMax=134217728', '-p', 'MemorySwapMax=0', sys.executable,
         str(pathlib.Path(__file__).with_name('measure.py')), str(missing), str(output / 'absent-command')],
        capture_output=True, timeout=60)
    outcome, terminal = map(json.loads, missing.read_text().splitlines()[-2:])
    assert outcome['event'] == 'native_exit' and outcome['spawn_error'] == terminal['spawn_error']
    assert failed.returncode == 1 and terminal['event'] == 'exit' and terminal['native_code'] is None, terminal
    assert terminal['scratch_cleanup']['removed'] and terminal['spawn_error']
    records.append(dict(case="spawn-failure-receipt", exit=failed.returncode))
    invalid_receipt = output / 'invalid-ttl.jsonl'
    invalid = subprocess.run(
        ['systemd-run', '--user', '--quiet', '--wait', '--pipe', '--collect',
         '-p', 'MemoryMax=134217728', '-p', 'MemorySwapMax=0',
         '--setenv=AKASHA_SCRATCH_TTL_SECONDS=-1', sys.executable,
         str(pathlib.Path(__file__).with_name('measure.py')), str(invalid_receipt), '/bin/true'],
        capture_output=True, timeout=60)
    assert invalid.returncode != 0 and b'TTL must be nonnegative' in invalid.stderr, invalid
    assert not invalid_receipt.exists()
    records.append(dict(case="invalid-ttl-before-receipt", exit=invalid.returncode))
    denied = output / 'denied.jsonl'
    sentinel = output / 'worker-started'
    blocked = subprocess.run(
        ['systemd-run', '--user', '--quiet', '--wait', '--pipe', '--collect',
         '-p', 'MemoryMax=134217728', '-p', 'MemorySwapMax=0',
         f'--setenv=AKASHA_SCRATCH_ROOT={output / "configured-root"}',
         '--setenv=AKASHA_SPIKE_DISK_RESERVE_BYTES=9223372036854775807', sys.executable,
         str(pathlib.Path(__file__).with_name('measure.py')), str(denied), 'touch', str(sentinel)],
        capture_output=True, timeout=60)
    assert blocked.returncode != 0 and b'planned native scratch' in blocked.stderr, blocked
    assert not sentinel.exists() and not denied.exists()
    assert not any((output / 'configured-root' / 'leases').iterdir())
    records.append(dict(case="denied-scratch-before-worker", exit=blocked.returncode))
    (output / 'result.json').write_text(json.dumps(dict(status='passed', cases=records), indent=2) + '\n')
    print(json.dumps(dict(status='passed', cases=len(records))))


if __name__ == '__main__':
    main()
