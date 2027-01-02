#!/usr/bin/env python3
"""Real installed CLI, alternate kernel UID, and owned-socket acceptance."""
import hashlib
import json
import os
import pathlib
import runpy
import secrets
import selectors
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack, contextmanager

if __package__:
    from . import cleanup_scratch as scratch
else:
    import cleanup_scratch as scratch


def retire(root, parent_fd, fd, daemons, failure):
    def verify():
        if (scratch.identity(root.parent) != scratch.identity(parent_fd)
                or scratch.identity(root.name, dir_fd=parent_fd) != scratch.identity(fd)):
            raise ValueError('installation directory identity changed')

    verify()
    for base, pid, original in daemons:
        finish_daemons(base, pid, original)
    if getattr(failure, 'unconfirmed_group', None) is not None:
        raise RuntimeError(f'cannot confirm exit of process group {failure.unconfirmed_group}')
    if getattr(failure, 'unconfirmed_worker', None):
        raise RuntimeError(f'cannot confirm exit of {failure.unconfirmed_worker}')
    mount = scratch.active_mount(parent_fd)
    refs = scratch.guard_consumers(root, mount, deferred=False, owner_fd=fd)
    for remove in (False, True):
        verify()
        scratch.tree(fd, mount, os.fstat(parent_fd).st_dev, refs, remove)
    verify()
    os.rmdir(root.name, dir_fd=parent_fd)


@contextmanager
def installed_fixture(root=None, *, required_bytes=0):
    alternate_uid = root is None
    if alternate_uid:
        parent = pathlib.Path(tempfile.gettempdir()).resolve(strict=True)
        root = parent / ('akasha-installed-' + secrets.token_urlsafe(6))
    parent = root.parent
    with ExitStack() as files:
        parent_fd = os.open(parent, scratch.DIRECTORY)
        files.callback(os.close, parent_fd)
        os.mkdir(root.name, 0o700, dir_fd=parent_fd)
        fd = failure = None
        daemons = []
        try:
            fd = scratch.pin_empty(root, parent_fd, files)
            if required_bytes:
                free = shutil.disk_usage(root).free
                # Probe the pinned subvolume. Container installations may not see an overlay's upper path.
                if scratch.active_mount(fd).fstype == 'btrfs':
                    helper = pathlib.Path(__file__).resolve().parents[1] / 'spikes/data/scratch_space.py'
                    available = runpy.run_path(str(helper))['fd_available']
                    free = min(free, available(fd, pathlib.Path('/proc/self'), root, set()))
                if free < required_bytes:
                    raise SystemExit(f'Not enough space to install the candidate on {root}')
            if alternate_uid:
                os.fchmod(fd, 0o755)  # The alternate UID inherits this cwd.
            yield root, daemons
        except BaseException as error:
            failure = error
            raise
        finally:
            outcome = 'retained'
            try:
                if fd is None:
                    raise ValueError('installation directory identity not pinned')
                retire(root, parent_fd, fd, daemons, failure)
                outcome = 'removed, persistence unconfirmed'
                os.fsync(parent_fd)
            except Exception as error:
                message = f'installation {outcome}: {root}: {error}'
                if failure is None:
                    raise RuntimeError(message) from error
                failure.add_note(message)


def kill_group(child, failure):
    try:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.stdout.close()
        if child.stderr is not None:
            child.stderr.close()
        child.wait()
    except BaseException as error:
        failure.unconfirmed_group = child.pid
        failure.add_note(f'cannot collect command group {child.pid}: {error}')


def command(argv, **kwargs):
    timeout = kwargs.pop('timeout', 20)
    child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, text=True, start_new_session=True, **kwargs)
    try:
        stdout, stderr = child.communicate(timeout=timeout)
        return subprocess.CompletedProcess(argv, child.returncode, stdout, stderr)
    except BaseException as failure:
        kill_group(child, failure)
        raise


def run_suite(argv, env, output, idle_timeout=300, timeout=1800):
    child = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, start_new_session=True)
    deadline = time.monotonic() + timeout
    idle_deadline = time.monotonic() + idle_timeout
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(child.stdout, selectors.EVENT_READ)
            while True:
                remaining = min(deadline, idle_deadline) - time.monotonic()
                if remaining <= 0 or not selector.select(remaining):
                    raise subprocess.TimeoutExpired(argv, timeout if deadline <= idle_deadline else idle_timeout)
                chunk = os.read(child.stdout.fileno(), 8192)
                if not chunk:
                    break
                output.write(chunk)
                output.flush()
                idle_deadline = time.monotonic() + idle_timeout
        # A child can close its output before it exits.
        child.wait(timeout=max(0, min(deadline, idle_deadline) - time.monotonic()))
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, argv)
    except BaseException as failure:
        kill_group(child, failure)
        raise
    finally:
        child.stdout.close()


def owned_daemons(base):
    expected = [os.fsencode(arg) for arg in [*base, 'daemon', 'run']]
    expected_exe = pathlib.Path(base[0]).resolve(strict=True)
    found = []
    for proc in pathlib.Path('/proc').iterdir():
        if not proc.name.isdigit():
            continue
        try:
            if (proc / 'cmdline').read_bytes().rstrip(b'\0').split(b'\0') != expected:
                continue
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        # Once the fixture-specific argv matches, an access failure is not proof of exit.
        try:
            pid = int(proc.name)
            before = identity(pid)
            if not before or before[1] == 'Z':
                continue
            # Recheck ownership between two reads of the candidate's start time.
            if (proc / 'cmdline').read_bytes().rstrip(b'\0').split(b'\0') != expected:
                continue
            if (proc / 'exe').resolve(strict=True) != expected_exe:
                continue
            after = identity(pid)
            if after and after[0] == before[0] and after[1] != 'Z':
                found.append((pid, before[0]))
        except (FileNotFoundError, ProcessLookupError):
            continue
    return found


def identity(pid):
    try:
        fields = pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
        return int(fields[19]), fields[0]
    except (FileNotFoundError, ProcessLookupError):
        return None


def kill_owned(pid, started_ticks, timeout):
    try:
        fd = os.pidfd_open(pid)
    except ProcessLookupError:
        return
    try:
        current = identity(pid)
        if current is None or current[0] != started_ticks or current[1] == 'Z':
            return
        try:
            signal.pidfd_send_signal(fd, signal.SIGKILL)
        except ProcessLookupError:
            return
        with selectors.DefaultSelector() as watcher:
            watcher.register(fd, selectors.EVENT_READ)
            if not watcher.select(timeout):
                raise RuntimeError('owned process did not exit after cleanup')
    finally:
        os.close(fd)


def finish_daemons(base, pid, original):
    # A timed out start may have detached before returning its PID. Only signal
    # exact matches, but also require the originally witnessed process to be gone.
    for owned_pid, started_ticks in owned_daemons(base):
        kill_owned(owned_pid, started_ticks, timeout=10)
    if pid is not None:
        current = identity(pid)
        if current and current[1] != 'Z' and (not original or current[0] == original[0]):
            raise RuntimeError(f'daemon {pid} still running')
    if owned_daemons(base):
        raise RuntimeError('detached daemon still running')


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def another_uid(stopping):
    choices = []
    if shutil.which('unshare') and shutil.which('setpriv'):
        choices.append(['unshare', '--map-auto', '--map-root-user', 'setpriv', '--reuid=1',
                        '--regid=1', '--clear-groups', '--bounding-set=-all'])
    if os.geteuid() == 0:
        choices.append(['setpriv', '--reuid=65534', '--regid=65534', '--clear-groups', '--bounding-set=-all'])
    elif shutil.which('sudo'):
        choices.append(['sudo', '-n', '-u', 'nobody', '--'])
    for prefix in choices:
        result = command([*prefix, sys.executable, '-c', 'import os; print(os.geteuid())'])
        if stopping():
            return
        if result.returncode == 0 and int(result.stdout) != os.geteuid():
            return prefix
    raise AssertionError('alternate UID fixture unavailable; no permission acceptance claimed')


def main(stopping=lambda: False):
    candidate = pathlib.Path(sys.argv[1]).resolve()
    install = '--install' in sys.argv[2:]
    # Keep the same closeout reserve as src/storage/disk.rs on the install volume.
    required = candidate.stat().st_size + 8 * 1024 * 1024 if install else 0
    with installed_fixture(required_bytes=required) as (root, daemons):
        if stopping():
            return
        binary = candidate
        if install:
            result = command(['cargo', 'install', '--path', '.', '--locked', '--offline',
                              '--root', str(root / 'install')], timeout=600)
            assert result.returncode == 0, result.stderr
            if stopping():
                return
            binary = root / 'install/bin/akasha-otsuge'
            assert sha256(binary) == sha256(candidate), 'installed binary differs from release artifact'
            environment = dict(os.environ, AKASHA_ACCEPTANCE_BINARY=str(binary))
            if stopping():
                return
            run_suite(['cargo', 'test', '--locked', '--test', 'daemon', '--', '--test-threads=1'],
                      environment, sys.stdout.buffer)
        config = root / 'config.toml'
        endpoint = root / 'run/service.sock'
        data = root / 'data'
        config.write_text(f'[paths]\ndata_dir={json.dumps(str(data))}\nsocket_path={json.dumps(str(endpoint))}\n')
        base = [str(binary), '--config', str(config), '--socket', str(endpoint)]
        pid = None
        original = None
        if stopping():
            return
        try:
            started = command([*base, 'daemon', 'start'], env=dict(
                os.environ, MALLOC_ARENA_MAX='8', LANCE_FTS_NUM_SHARDS='7',
                LANCE_FTS_PARTITION_SIZE='64'))
            assert started.returncode == 0, started.stderr
            status = json.loads(started.stdout)
            pid = status['data']['pid']
            original = identity(pid)
            assert original and original[1] != 'Z'
            if stopping():
                return
            owned = owned_daemons(base)
            assert owned == [(pid, original[0])], {'expected': [(pid, original[0])], 'observed': owned}
            assert pathlib.Path(f'/proc/{pid}/exe').resolve() == binary.resolve()
            native_environment = pathlib.Path(f'/proc/{pid}/environ').read_bytes().split(b'\0')
            for setting in (b'MALLOC_ARENA_MAX=2', b'LANCE_FTS_NUM_SHARDS=1',
                            b'LANCE_FTS_PARTITION_SIZE=32'):
                assert setting in native_environment, setting
            assert endpoint.stat().st_mode & 0o777 == 0o600
            assert endpoint.parent.stat().st_mode & 0o777 == 0o700
            assert data.stat().st_mode & 0o777 == 0o700
            inodes = set()
            for fd in pathlib.Path(f'/proc/{pid}/fd').iterdir():
                try:
                    target = os.readlink(fd)
                except FileNotFoundError:
                    continue
                if target.startswith('socket:['):
                    inodes.add(target[8:-1])
            for table in ('tcp', 'tcp6'):
                for line in pathlib.Path(f'/proc/{pid}/net/{table}').read_text().splitlines()[1:]:
                    assert line.split()[9] not in inodes, 'daemon owns an unexpected TCP socket'
            if stopping():
                return
            prefix = another_uid(stopping)
            if stopping():
                return
            control_path = root / 'control.sock'
            with socket.socket(socket.AF_UNIX) as control:
                control.bind(str(control_path))
                control_path.chmod(0o666)
                control.listen(2)
                control.settimeout(10)
                script = r'''
import errno,json,os,pathlib,socket,sys
control,endpoint,data=sys.argv[1:]
with socket.socket(socket.AF_UNIX) as s:
 s.settimeout(3);s.connect(control);s.sendall(b'control')
assert pathlib.Path(control).exists()
for path,kind in [(endpoint,'socket'),(data,'data')]:
 try:
  if kind=='socket':
   with socket.socket(socket.AF_UNIX) as s: s.settimeout(3);s.connect(path)
  else: pathlib.Path(path).read_bytes()
 except PermissionError as e: assert e.errno in (errno.EACCES,errno.EPERM)
 else: raise AssertionError(kind+' was accessible')
print(json.dumps({'private_paths_denied':True,'uid':os.geteuid()}))
'''
                # Inherit this accessible cwd; TMPDIR's ancestors may be private.
                if stopping():
                    return
                denied = command([*prefix, sys.executable, '-c', script, 'control.sock',
                                  str(endpoint.relative_to(root)),
                                  str((data / 'authority/format.json').relative_to(root))],
                                 cwd=root)
                assert denied.returncode == 0, denied.stderr
                if stopping():
                    return
                with control.accept()[0] as connection:
                    _, peer_uid, _ = struct.unpack('3i', connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
                    assert peer_uid != os.geteuid(), 'control did not reach a different kernel UID'
                    assert connection.recv(7) == b'control'
                # The same accessible control proves this is the peer-credential check,
                # after deliberately relaxing only the disposable fixture's socket modes.
                if stopping():
                    return
                endpoint.parent.chmod(0o755)
                endpoint.chmod(0o666)
                peer_script = r'''
import socket,sys
with socket.socket(socket.AF_UNIX) as s:
 s.settimeout(3);s.connect(sys.argv[1]);assert s.recv(1)==b''
print('peer_denied')
'''
                try:
                    if stopping():
                        return
                    peer = command([*prefix, sys.executable, '-c', peer_script,
                                    str(endpoint.relative_to(root))], cwd=root)
                    assert peer.returncode == 0 and peer.stdout.strip() == 'peer_denied', peer.stderr
                finally:
                    endpoint.chmod(0o600)
                    endpoint.parent.chmod(0o700)
            if stopping():
                return
            stopped = command([*base, 'daemon', 'stop'])
            assert stopped.returncode == 0, stopped.stderr
            end = time.monotonic() + 15
            while (current := identity(pid)) and current[0] == original[0] and current[1] != 'Z':
                assert time.monotonic() < end, 'detached daemon failed to stop'
                time.sleep(0.02)
            assert not endpoint.exists()
            if stopping():
                return
            unavailable = command([*base, 'daemon', 'status'])
            assert unavailable.returncode == 3
            assert json.loads(unavailable.stderr)['error']['code'] == 'DAEMON_UNAVAILABLE'
            report = {'installed': install, 'binary_sha256': sha256(binary),
                      'lifecycle': 'passed', 'private_uid_denial': 'passed', 'peer_uid_denial': 'passed',
                      'tcp_sockets': 0, 'kernel_control_uid': peer_uid}
        finally:
            daemons.append((base, pid, original))
    return report


def cli():
    # Do not interrupt child collection, daemon registration or fixture retirement.
    stopping = False

    def stop(_signum, _frame):
        nonlocal stopping
        stopping = True

    previous = signal.signal(signal.SIGTERM, stop)
    try:
        report = main(lambda: stopping)
    finally:
        signal.signal(signal.SIGTERM, previous)
    if stopping:
        raise SystemExit(128 + signal.SIGTERM)
    print(json.dumps(report))


if __name__ == '__main__':
    cli()
