"""Observe a controlled backfill interruption without terminating measure.py."""
import json
import os
from pathlib import Path
import signal
import subprocess
import time

from spikes.helix.check_generation_workload import direct_child
from spikes.helix.run_case import process_identity


def run_probe(units, command, *, timeout=180):
    # A direct native failure is safe to clean up once the probe is reaped.
    with direct_child(units, command, stdout=subprocess.PIPE, text=True) as child:
        stdout, stderr = child.communicate(timeout=timeout)
        return subprocess.CompletedProcess(command, child.returncode, stdout, stderr)


def run_command(units, command, expected, *, timeout=180, direct=False, refused_output=None, **options):
    # A lost controller may have left a service using this database.
    units.append(None)
    try:
        result = subprocess.run(command, timeout=timeout, **options)
    except (FileNotFoundError, PermissionError):
        units.pop()
        raise
    if direct:
        # A returned native probe has been reaped even when its exit code fails the check.
        units.pop()
    elif result.returncode == expected:
        # A failed generation can return the same code as a preflight refusal.
        # The runner creates its output before it can start a service.
        if refused_output is not None:
            try:
                refused_output.lstat()
            except FileNotFoundError:
                pass
            else:
                return result
        units.pop()
    return result


def stop_failed(controller, attempt, failure):
    # Emergency stops cannot substitute for the observer's terminal receipt.
    try:
        if controller.poll() is None:
            controller.kill()
            controller.wait(timeout=10)
    except Exception as error:
        failure.add_note(f'controller stop failed: {error}')
    if attempt:
        try:
            subprocess.run(['systemctl', '--user', 'stop', attempt['unit']], check=True,
                           capture_output=True, timeout=60)
        except Exception as error:
            failure.add_note(f'generation service stop failed: {error}')


def checkpoint_worker(attempt):
    log = Path(attempt['log'])
    if not log.exists() or 'PROBE_CHECKPOINT:after-backfill-commit' not in log.read_text():
        return None
    # The engine can reach the checkpoint before the observer flushes its first sample.
    with log.with_name('memory.jsonl').open() as samples:
        samples.readline()
        line = samples.readline()
    if not line.endswith('\n'):
        return None
    worker = json.loads(line)
    if (worker['event'] != 'executable' or Path(worker['cgroup']).name != attempt['unit'] + '.service'
            or type(worker['pid']) is not int or worker['pid'] <= 0):
        raise ValueError('unexpected backfill worker')
    return worker


def interrupt_worker(worker):
    # The controller checks can outlive the process reported by the observer.
    fd = os.pidfd_open(worker['pid'])
    try:
        live = process_identity(worker['pid'])
        if not live or live['state'] == 'Z' or live['start_ticks'] != worker['start_ticks']:
            raise ValueError('backfill worker changed')
        signal.pidfd_send_signal(fd, signal.SIGKILL)
    finally:
        os.close(fd)


def wait_interrupted(attempt, worker):
    # As in run_generation.stopped, --collect can leave an inactive or failed unit.
    deadline = time.monotonic() + 60
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('generation observer did not stop')
        status = subprocess.run(['systemctl', '--user', 'show', attempt['unit'], '-p', 'ActiveState', '--value'],
                                capture_output=True, text=True, check=True, timeout=remaining)
        if status.stdout.strip() in {'inactive', 'failed'}:
            break
        time.sleep(min(.2, remaining))

    samples = Path(attempt['log']).with_name('memory.jsonl')
    events = [json.loads(line) for line in samples.read_text().splitlines()]
    if (len(events) < 4 or events[0]['event'] != 'start' or events[1] != worker
            or any(row['event'] != 'sample' for row in events[2:-2])):
        raise ValueError(f'unexpected interrupted worker receipt: {samples}')
    native, terminal = events[-2:]
    if (native['event'] != 'native_exit' or native['native_code'] != -signal.SIGKILL
            or terminal['event'] != 'exit' or terminal['native_code'] != native['native_code']
            or terminal['code'] != native['native_code']):
        raise ValueError(f'missing matching SIGKILL exit receipts: {samples}')
    if any('observer_error' in row or 'scratch_error' in row for row in (native, terminal)):
        raise ValueError(f'interrupted run reported an observation or space failure: {samples}')
    cleanup = terminal.get('scratch_cleanup') or {}
    if (cleanup.get('removed') is not True or cleanup.get('lease_retirement_confirmed') is not True
            or cleanup.get('path') != events[0]['native_environment']['TMPDIR']):
        raise ValueError(f'interrupted worker scratch cleanup unconfirmed: {samples}')
