#!/usr/bin/env python3
"""Measure one engine command inside its dedicated cgroup; never touch other jobs."""

from contextlib import ExitStack
import hashlib
import json
import os
import pathlib
import resource
import signal
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from scripts.cleanup_scratch import allocate
from spikes.data.scratch_space import available_bytes


def exited(pid):
    try:
        return pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] in {"Z", "X", "x"}
    except (FileNotFoundError, ProcessLookupError):
        return True


def read_process_file(pid, name):
    path = pathlib.Path(f"/proc/{pid}/{name}")
    try:
        return path.read_text()
    except PermissionError:
        if exited(pid):
            raise ProcessLookupError(pid) from None
        # procfs access can briefly fail during exec/exit credential transitions.
        time.sleep(0.01)
        try:
            return path.read_text()
        except PermissionError:
            if exited(pid):
                raise ProcessLookupError(pid) from None
            raise


def memory(pid):
    values = {}
    try:
        for line in read_process_file(pid, "smaps_rollup").splitlines():
            key, _, value = line.partition(":")
            if key in ("Rss", "Pss"):
                values[key] = int(value.split()[0]) * 1024
    except (FileNotFoundError, ProcessLookupError):
        return {"Rss": 0, "Pss": 0}
    except PermissionError:
        if not exited(pid):
            raise
        return {"Rss": 0, "Pss": 0}
    return values


def process_io(pid):
    try:
        return {key: int(value) for key, value in
                (line.split(":", 1) for line in read_process_file(pid, "io").splitlines())}
    except (FileNotFoundError, ProcessLookupError):
        return None
    except PermissionError:
        if not exited(pid):
            raise
        return None


def read_sample(cgroup, started):
    pids = {int(pid) for pid in (cgroup / "cgroup.procs").read_text().split()}
    stats = [memory(pid) for pid in pids if pid != os.getpid()]
    try:
        io_stat = {parts[0]: dict(field.split("=", 1) for field in parts[1:])
                   for parts in (line.split() for line in (cgroup / "io.stat").read_text().splitlines())}
    except FileNotFoundError:
        io_stat = None
    return {
        "event": "sample", "seconds": time.monotonic() - started,
        "engine_rss_bytes": sum(item["Rss"] for item in stats),
        "engine_pss_bytes": sum(item["Pss"] for item in stats),
        "observer_rss_bytes": memory(os.getpid())["Rss"],
        "cgroup_current_bytes": int((cgroup / "memory.current").read_text()),
        "cgroup_peak_bytes": int((cgroup / "memory.peak").read_text()),
        "memory_events": dict(line.split() for line in (cgroup / "memory.events").read_text().splitlines()),
        "host_load_average": os.getloadavg(),
        "host_pressure": {name: path.read_text() if path.exists() else None
                          for name in ("cpu", "memory", "io")
                          for path in [pathlib.Path("/proc/pressure") / name]},
        "io_stat": io_stat,
        "engine_process_io": {str(pid): process_io(pid) for pid in pids if pid != os.getpid()},
        "io_coverage": "currently sampled processes; cgroup controller unavailable" if io_stat is None else "cgroup and sampled processes",
    }


def executable_event(child, cgroup):
    try:
        with open(f"/proc/{child.pid}/exe", "rb") as executable:
            digest = hashlib.file_digest(executable, "sha256").hexdigest()
        ticks = pathlib.Path(f"/proc/{child.pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
    except (FileNotFoundError, ProcessLookupError, PermissionError) as error:
        # The task can lose /proc/PID/exe slightly before it becomes waitable.
        try:
            child.wait(timeout=0.5)
        except subprocess.TimeoutExpired:
            raise error
        return {"event": "executable_unobserved", "pid": child.pid, "cgroup": str(cgroup)}
    return {"event": "executable", "sha256": digest, "pid": child.pid,
            "start_ticks": ticks, "cgroup": str(cgroup)}


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def record_exit(samples, release, started, *, result, **details):
    outcome = dict(native_code=result, **details)
    samples.write(json.dumps(dict(event="native_exit", seconds=time.monotonic() - started, **outcome)) + "\n")
    samples.flush()
    os.fsync(samples.fileno())
    directory = os.open(pathlib.Path(samples.name).parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)
    cleanup = release()
    code = result if result is not None and cleanup["removed"] else 1
    if code == 0 and ("scratch_error" in details or "observer_error" in details):
        code = 1
    samples.write(json.dumps(dict(event="exit", code=code, scratch_cleanup=cleanup,
                                  seconds=time.monotonic() - started, **outcome)) + "\n")
    samples.flush()
    os.fsync(samples.fileno())
    return code


def main():
    if len(sys.argv) < 3:
        raise SystemExit("usage: measure.py NEW_JSONL COMMAND [ARG ...]")

    cgroup = pathlib.Path("/sys/fs/cgroup" + pathlib.Path("/proc/self/cgroup").read_text().strip().split("::")[1])
    # Running this in a shared login scope would count unrelated processes.
    members = {int(pid) for pid in (cgroup / "cgroup.procs").read_text().split()}
    if members != {os.getpid()}:
        raise SystemExit("requires a fresh dedicated service cgroup containing only this observer")
    limits = {name: (cgroup / name).read_text().strip() for name in ("memory.high", "memory.max", "memory.swap.max")}
    if limits["memory.max"] == "max" or limits["memory.swap.max"] != "0":
        raise SystemExit("requires a memory hard limit and disabled cgroup swap")
    started = time.monotonic()
    receipt = pathlib.Path(sys.argv[1])
    if receipt.exists():
        raise FileExistsError(receipt)

    # Keep the lease and owner descriptor alive until the worker has been reaped.
    stopping = False

    def request_stop(_signal, _frame):
        nonlocal stopping
        stopping = True

    with ExitStack() as run:
        previous = signal.signal(signal.SIGTERM, request_stop)
        run.callback(signal.signal, signal.SIGTERM, previous)
        scratch, release = run.enter_context(allocate(receipt, cgroup))
        try:
            required = int(os.environ.get("AKASHA_MEASURE_SCRATCH_MIN_BYTES",
                                          os.environ.get("AKASHA_SPIKE_DISK_RESERVE_BYTES", 0)))
            if required < 0:
                raise ValueError("scratch space requirement must be nonnegative")
            if required and available_bytes(scratch) < required:
                raise ValueError("insufficient space for the planned native scratch and reserve")
            samples = run.enter_context(receipt.open("x", encoding="utf-8"))
        except BaseException as error:
            try:
                cleanup = release()
                if not cleanup["removed"] or cleanup.get("lease_retirement_confirmed") is False:
                    error.add_note(f"scratch cleanup incomplete for {scratch}: {cleanup}")
            except Exception as cleanup_error:
                error.add_note(f"scratch cleanup failed for {scratch}: {cleanup_error}")
            raise
        child = None
        try:
            env = dict(os.environ, TMPDIR=str(scratch))
            samples.write(json.dumps({"event": "start", "limits": limits,
                                      "nofile_soft_hard": resource.getrlimit(resource.RLIMIT_NOFILE),
                                      "native_environment": {name: env.get(name) for name in (
                                          "TMPDIR", "MALLOC_MMAP_THRESHOLD_", "GLIBC_TUNABLES",
                                          "LANCE_FTS_NUM_SHARDS", "LANCE_FTS_PARTITION_SIZE",
                                          "LANCE_CPU_THREADS", "LANCE_DEFAULT_IO_BUFFER_SIZE",
                                          "LANCE_SHUFFLE_BATCH_BYTES",
                                          "LANCE_SHUFFLE_MAX_PRELOADED_OFFSETS_BYTES")},
                                      "command": sys.argv[2:]}) + "\n")
            if stopping:
                raise SystemExit(record_exit(samples, release, started, result=None, observer_error="SIGTERM"))
            try:
                child = subprocess.Popen(sys.argv[2:], env=env)
            except OSError as error:
                record_exit(samples, release, started, result=None, spawn_error=str(error))
                raise

            def observe(read, *args):
                # Receipt failures must leave the worker's scratch available for recovery.
                try:
                    return read(*args)
                except Exception as error:
                    stop(child)
                    record_exit(samples, release, started, result=child.poll(), observer_error=str(error))
                    raise

            samples.write(json.dumps(observe(executable_event, child, cgroup)) + "\n")
            failure = {}
            while not stopping:
                sample = observe(read_sample, cgroup, started)
                if required:
                    # The startup envelope includes workspace that the worker is allowed to use.
                    try:
                        free = sample["scratch_available_bytes"] = available_bytes(scratch)
                        if free < min(required, 30 * 1024**3):
                            raise ValueError("scratch free space fell below reserve")
                    except (OSError, ValueError, subprocess.SubprocessError) as error:
                        failure["scratch_error"] = str(error)
                        stop(child)
                samples.write(json.dumps(sample) + "\n")
                samples.flush()
                if child.poll() is not None or stopping:
                    break
                time.sleep(1)
            if stopping:
                failure["observer_error"] = "SIGTERM"
                stop(child)
            code = record_exit(samples, release, started, result=child.poll(), **failure)
            raise SystemExit(code if code >= 0 else 128 - code)
        finally:
            if child is not None:
                stop(child)


if __name__ == "__main__":
    main()
