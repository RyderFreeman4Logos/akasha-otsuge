"""Run one native 100-client interval; scale and offline byte oracles stay separate."""

import argparse
import asyncio
import collections
import datetime
import json
import math
import os
import pathlib
import re
import resource
import shutil
import sys
import time
import tomllib

from spikes.data.scratch_space import available_bytes, daemon_path
from spikes.helix.run_case import digest as sha
from spikes.helix.run_case import process_identity, publish

from .journal import Journal, finish_write, records
from .ipc import TransportError
from .operations import NativeOperations, OperationError
from .operations_by_role import NativeWorkload
from .schedule import clients, offers, run_schedule, summarize

MODULES = pathlib.Path(__file__).resolve().parent
REPO = MODULES.parents[1]
SEARCH_TABLE = re.compile(r"memory_(?:lexical_v1(?:_[0-9a-f]{64})?|vector_[0-9a-f]{64})\.lance")
LANCE_WRITE_DIRS = {"data", "_indices", "_versions", "_transactions", "_deletions"}
MINIMUMS = {
    "original_write": 10,
    "current": 2,
    "lexical": 1,
    "hybrid_vector": 0.2,
    "scoped_history": 0.2,
    "correction": 1 / 6,
}
P95 = {"original_write": 5, "current": 5, "lexical": 60, "hybrid_vector": 60, "scoped_history": 10}


def exact(identity):
    observed = process_identity(identity["pid"])
    if (
        not observed
        or observed["state"] == "Z"
        or str(observed["start_ticks"]) != str(identity["start_ticks"])
    ):
        raise RuntimeError("admitted native process exited or changed")


def check_transcript_directory(pid, directory, read_roots):
    root = pathlib.Path("/proc") / str(pid) / "root"
    visible = daemon_path(root, directory, existing_directory=True)
    if not directory.samefile(root / visible.relative_to("/")):
        raise ValueError("daemon sees a different workload transcript directory")
    for path in read_roots:
        try:
            allowed = daemon_path(root, pathlib.Path(path), existing_directory=True)
        except (OSError, ValueError):
            continue  # The daemon also skips roots it cannot canonicalize.
        if visible.is_relative_to(allowed):
            return
    raise ValueError("workload transcript directory is outside daemon access.read_roots")


def storage_free_bytes(pid, data, *, admission=False):
    if not data.is_absolute():
        raise ValueError("absolute daemon data directory required")
    proc = pathlib.Path("/proc") / str(pid)
    root = proc / "root"
    data = daemon_path(root, data)
    authority = daemon_path(root, data / "authority")
    kv = daemon_path(root, authority / "kv")
    search = daemon_path(root, data / "search")
    # The .pending-wal marker lives above kv, which may be on a separate mount.
    paths = {authority, kv}
    try:
        (root / search.relative_to("/")).stat()
    except FileNotFoundError:
        paths.add(data)  # The first search table will be created on its parent volume.
    else:
        paths.add(search)
    # Lance data and indexes can themselves be separate writable mounts.
    for line in (proc / "mountinfo").read_bytes().splitlines():
        fields = line.split()
        if b"rw" not in fields[5].split(b","):
            continue
        name = re.sub(rb"\\([0-7]{3})", lambda m: bytes([int(m[1], 8)]), fields[4])
        mount = pathlib.Path(os.fsdecode(name))
        if mount.is_relative_to(kv):
            parts = mount.relative_to(kv).parts
            if parts and parts[0] in {"sstables", "vlog", "wal", "manifest"}:
                paths.add(mount)
        elif mount.is_relative_to(search):
            parts = mount.relative_to(search).parts
            if parts and SEARCH_TABLE.fullmatch(parts[0]):
                if len(parts) == 1 or parts[1] in LANCE_WRITE_DIRS:
                    paths.add(mount)
    if admission:
        # Nested Btrfs subvolumes have independent quotas even without another mount entry.
        def add_directory(path):
            visible = daemon_path(root, path)
            if (root / visible.relative_to("/")).is_dir():
                paths.add(visible)
                return True
            return False

        for part in ("sstables", "vlog", "wal", "manifest"):
            add_directory(kv / part)
        if search in paths:
            for entry in (root / search.relative_to("/")).iterdir():
                if SEARCH_TABLE.fullmatch(entry.name) and add_directory(search / entry.name):
                    for part in LANCE_WRITE_DIRS:
                        add_directory(search / entry.name / part)
    # Project quotas can report different free bytes for paths on one device.
    return {
        str(path): available_bytes(root / path.relative_to("/")) if admission
        else shutil.disk_usage(root / path.relative_to("/")).free
        for path in sorted(paths)
    }


def process_sample(identity):
    exact(identity)
    root = pathlib.Path("/proc") / str(identity["pid"])
    values = {}
    for name, keys in [
        ("status", ("VmRSS", "VmHWM", "RssAnon", "RssFile", "RssShmem", "VmSwap")),
        ("smaps_rollup", ("Pss", "Private_Clean", "Private_Dirty")),
    ]:
        for line in (root / name).read_text().splitlines():
            key, _, raw = line.partition(":")
            if key in keys:
                values[key] = int(raw.split()[0]) * 1024
    values["io"] = {
        key.rstrip(":"): int(value)
        for key, value in (line.split() for line in (root / "io").read_text().splitlines())
    }
    return values


def validate_config(config):
    if set(config) != {"execution", "reliability", "resources"}:
        raise ValueError("unknown run settings")
    if any(type(v) is not int for group in config.values() for v in group.values()):
        raise ValueError("integer settings required")
    if set(config["execution"]) != {"seconds"} or set(config["resources"]) != {
        "target_mib",
        "peak_mib",
        "service_total_mib",
    }:
        raise ValueError("unknown execution or resource setting")
    seconds = config["execution"]["seconds"]
    if type(seconds) is not int or not 1 <= seconds <= 1800:
        raise ValueError("interval must be 1..1800 seconds")
    if config["reliability"] != dict(max_attempts=1, request_timeout_s=10, job_timeout_s=600):
        raise ValueError("unqualified reliability policy")
    target, peak = config["resources"]["target_mib"], config["resources"]["peak_mib"]
    if [target, peak] not in ([512, 640], [1024, 1280], [2048, 2048]):
        raise ValueError("unknown memory profile")
    if config["resources"]["service_total_mib"] != 2048:
        raise ValueError("service budget changed")
    return seconds, target, peak


def daemon_rss(resources):
    measurement = resources["measurement"]
    if measurement["complete"] is not True:
        raise ValueError("incomplete native process tree measurement")
    rss = measurement["daemon_group"]["rss_bytes"]
    if type(rss) is not int or rss <= 0:
        raise ValueError("invalid daemon group RSS")
    return rss


def backlog_sample(index):
    queue = index["queue"]
    seq = queue["storage_seq"]
    fields = ("queued", "running", "queued_json_bytes", "storage_seq")
    if any(type(queue[k]) is not int or queue[k] < 0 for k in fields):
        raise ValueError("invalid durable queue measurement")

    def progress(generation, watermark):
        if not generation or type(watermark) is not int or not 0 <= watermark <= seq:
            raise ValueError("invalid generation watermark")
        return dict(generation=generation, watermark=watermark, lag=seq - watermark)

    vector = index["vector"]
    result = {k: queue[k] for k in fields}
    result["lexical"] = progress(index["generation"], index["lexical_watermark"])
    result["vector"] = progress(vector["generation"], vector["watermark"])
    active = index["active_vector"]
    result["active_vector"] = (
        progress(active["generation"], index["active_vector_watermark"])
        if active is not None
        else None
    )
    return result


def has_backlog_sample(row, *, require_status=True):
    try:
        info = row["backlog"]
        seq = info["storage_seq"]
        return (
            (
                not require_status
                or (
                    type(row.get("status_storage_seq")) is int
                    and 0 <= row["status_storage_seq"] <= seq
                )
            )
            and (info["queued"] == 0) == (info["queued_json_bytes"] == 0)
            and all(
                type(info[k]) is int and info[k] >= 0
                for k in ("queued", "running", "queued_json_bytes", "storage_seq")
            )
            and all(
                isinstance(info[k]["generation"], str)
                and info[k]["generation"]
                and type(info[k]["watermark"]) is int
                and 0 <= info[k]["watermark"] <= seq
                and info[k]["lag"] == seq - info[k]["watermark"]
                for k in (
                    ("lexical", "vector", "active_vector")
                    if info["active_vector"] is not None
                    else ("lexical", "vector")
                )
            )
        )
    except (KeyError, TypeError):
        return False


def next_sample_tick(previous, elapsed_s):
    # A slow observation can finish while the next sampling window is still open.
    return max(previous + 1, math.floor(elapsed_s))


def assess(report, samples, seconds, target, peak, interval):
    gaps = []
    if not report["complete"]:
        gaps.append("incomplete request journal")
    for kind, minimum in MINIMUMS.items():
        counts = report["kinds"].get(kind, {}).get("counts", {})
        if counts.get("success_within_interval", 0) < math.ceil(seconds * minimum):
            gaps.append(kind + " throughput")
        if counts.get("error", 0):
            gaps.append(kind + " errors")
        latency = report["kinds"].get(kind, {}).get("success_offered_latency_s", {}).get("95")
        if kind in P95 and (latency is None or latency > P95[kind]):
            gaps.append(kind + " p95")
    races = report.get("correction_races", {})
    if races.get("invalid") or (
        report["kinds"].get("correction", {}).get("counts", {}).get("offered")
        and not races.get("counts", {}).get("contested")
    ):
        gaps.append("correction race outcomes")
    # One minute covers the slowest specified aggregate cadence (ten corrections/minute).
    # The final partial minute remains visible but is judged with the whole interval.
    windows = report.get("progress_windows", [])
    if [(w["start_s"], w["end_s"]) for w in windows] != [
        (start, min(start + 60, seconds)) for start in range(0, math.ceil(seconds), 60)
    ]:
        gaps.append("progress window coverage")
    for kind, minimum in MINIMUMS.items():
        if any(
            w["end_s"] - w["start_s"] == 60
            and w["successes"].get(kind, 0) < math.ceil(60 * minimum)
            for w in windows
        ):
            gaps.append(kind + " sustained throughput")
    start = interval["started_monotonic_s"]
    end = start + seconds
    valid = [r for r in samples if "daemon" in r and start <= r["observed_monotonic_s"] < end]
    ticks = {
        r["number"]
        for r in valid
        if 0 <= r["number"] < seconds
        and start + r["number"] <= r["observed_monotonic_s"] < start + r["number"] + 1
    }
    measured = [r for r in valid if "status_error" not in r]
    complete_ticks = len(ticks) == seconds
    if not complete_ticks or len(measured) != len(valid) or any("error" in r for r in samples):
        gaps.append("resource sample coverage")
    # Retain independent queue observations even when the sequence comparison is unavailable.
    observed = [
        r["backlog"] for r in valid
        if has_backlog_sample(r, require_status="status_error" not in r or r.get("resources") is not None)
    ]
    if not complete_ticks or not all(has_backlog_sample(r) for r in valid):
        gaps.append("queue and index sample coverage")
    rss = sorted(daemon_rss(r["resources"]) for r in measured)
    if not rss or rss[math.ceil(0.99 * len(rss)) - 1] > target * 1024**2:
        gaps.append("RSS p99")
    if not rss or max(rss) > peak * 1024**2:
        gaps.append("RSS maximum")
    if any(r["daemon"]["VmHWM"] > peak * 1024**2 or r["events"].get("oom_kill", 0) for r in valid):
        gaps.append("native peak or OOM")
    return dict(
        gaps=gaps,
        interval_thresholds_pass=not gaps,
        kernel_samples=len(valid),
        resource_samples=len(measured),
        backlog_samples=len(observed),
        queue_high_water={
            k: max((r[k] for r in observed), default=None)
            for k in ("queued", "running", "queued_json_bytes")
        },
        sampled_rss_p99_bytes=rss[math.ceil(0.99 * len(rss)) - 1] if rss else None,
        sampled_rss_max_bytes=max(rss) if rss else None,
        required_duration_executed=seconds >= 1800,
        full_native_acceptance=False,
    )


class SampleWriter:
    def __init__(self, metrics, path):
        self.metrics = metrics
        self.path = path
        self.slots = asyncio.BoundedSemaphore(4)
        self.pending = asyncio.Queue()
        self.broken = False

    async def save(self, row, progress):
        try:
            await self.metrics.append(row)
        except BaseException:
            # A failed append can leave a partial line or an uncertain chain head.
            self.broken = True
            raise
        if progress is not None:
            await asyncio.to_thread(publish, self.path, progress)

    async def consume(self, *, draining=False):
        errors = []
        while (item := await self.pending.get()) is not None:
            try:
                await finish_write(self.save(*item))
            except Exception as error:
                if self.broken or not draining:
                    raise
                # Even a failed progress file must not discard later journal rows.
                errors.append(error)
            self.slots.release()
        if errors:
            raise ExceptionGroup("sample progress publication failed", errors)


async def run(plan_path, config_path, root):
    plan = json.loads(plan_path.read_text())
    config = tomllib.loads(config_path.read_text())
    seconds, target, peak = validate_config(config)
    concurrent = plan.get("concurrent_index", False)
    if type(concurrent) is not bool:
        raise ValueError("concurrent_index must be a boolean")
    if not plan["run_id"] or any(
        c not in "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_"
        for c in plan["run_id"]
    ):
        raise ValueError("invalid run namespace")
    if len(plan["run_id"]) > 64:
        raise ValueError("run namespace too long")
    exact(plan["daemon"])
    exact(plan["lookup"])
    daemon_exe = pathlib.Path("/proc") / str(plan["daemon"]["pid"]) / "exe"
    if sha(daemon_exe) != plan["daemon_sha256"]:
        raise ValueError("native executable mismatch")
    if sha(pathlib.Path(plan["daemon_config"])) != plan["daemon_config_sha256"]:
        raise ValueError("daemon configuration mismatch")
    if sha(pathlib.Path(plan["scale_receipt"])) != plan["scale_receipt_sha256"]:
        raise ValueError("scale evidence changed")
    if root.parent != (REPO / ".spike-work").resolve() or not root.name.startswith(
        "native-workload-"
    ):
        raise ValueError("output must be an owned SSD workload directory")
    ops = NativeOperations(plan["socket"], 10, 600)
    effective = await ops.request({"op": "config_show"}, f"{plan['run_id']}/storage-volumes")
    data = pathlib.Path(effective["config"]["paths"]["data_dir"])
    storage_free = await asyncio.to_thread(storage_free_bytes, plan["daemon"]["pid"], data, admission=True)
    if min(available_bytes(root.parent), *storage_free.values()) < 30 * 1024**3:
        raise ValueError("free reserve on workload output or daemon storage volume")
    root.mkdir(mode=0o700)
    (root / "OWNER").write_text("akasha-otsuge:native-workload-interval\n")
    with (root / "OWNER").open("rb") as owner:
        os.fsync(owner.fileno())
    directory = os.open(root.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)
    source_names = [
        "__main__.py",
        "journal.py",
        "operations_by_role.py",
        "operations.py",
        "ipc.py",
        "schedule.py",
    ]
    if concurrent:
        from . import index_sync

        source_names.append("index_sync.py")
    admission = dict(
        utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
        process=process_identity(os.getpid()),
        plan_sha256=sha(plan_path),
        config_sha256=sha(config_path),
        source_sha256={name: sha(MODULES / name) for name in source_names},
        plan=plan,
        config=config,
        storage_free_bytes=storage_free,
        space_probe_sha256=sha(MODULES.parents[1] / "spikes/data/scratch_space.py"),
        planned=sum(sum(1 for _ in offers(c, seconds)) for c in clients()),
        recovery="Existing interval roots are refused. Adopt the recorded live process or reconcile uncertain effects; never replay an interrupted continuous interval.",
        acceptance="Native interval only. Offline accepted-event, full corpus, ANN recall and recovery oracles are separate.",
    )
    publish(root / "admission.json", admission)
    counts = collections.Counter()
    done = asyncio.Event()
    ready = asyncio.Event()
    started = time.monotonic()
    failure = None
    bounds = {}

    def count_request(row):
        counts[row["event"]] += 1
        if row["event"] == "interval":
            bounds.update(row)
            ready.set()
        if row["event"] == "outcome":
            counts[row["outcome"]["status"]] += 1

    async def interval():
        try:
            await run_schedule(plan["run_id"], seconds, work, requests.append)
        finally:
            done.set()

    def progress_snapshot():
        elapsed = time.monotonic() - started
        completed = counts["outcome"] + counts["not_dispatched"]
        return dict(
            phase="interval_or_drain",
            completed=completed,
            total=admission["planned"],
            elapsed_s=elapsed,
            rate_per_s=completed / elapsed if completed else None,
            eta_s=max(0, bounds["started_monotonic_s"] + seconds - time.monotonic()),
            counts=dict(counts),
            process=admission["process"],
            config_epoch=admission["config_sha256"],
        )

    async def sample(number, group_path=None, slot_wait_s=None):
        timing = dict(slot_wait_s=slot_wait_s, status_started=time.monotonic())
        status_error = None
        try:
            status = await ops.request(dict(op="status"), f"{plan['run_id']}/metrics/{number}")
        except OperationError as error:
            if group_path is None or error.code != "RESOURCE_BUSY":
                raise
            status = None
            status_error = {"code": error.code, "observed_monotonic_s": time.monotonic()}
        except TransportError as error:
            if group_path is None or error.cause != "TimeoutError":
                raise
            status = None
            status_error = {
                "code": error.cause,
                "phase": error.phase,
                "observed_monotonic_s": time.monotonic(),
            }
        else:
            if status["pid"] != plan["daemon"]["pid"]:
                raise RuntimeError("status daemon identity changed")
            # A raced process census invalidates coverage. Keep the kernel checks
            # and let already admitted writes reach a recorded outcome.
            measurement = status["resources"]["measurement"]
            if (
                group_path is not None
                and measurement["complete"] is False
                and measurement.get("error") == "RESOURCE_MEASUREMENT_UNAVAILABLE"
                and all(measurement[k] is None for k in ("daemon_group", "runner_group", "service_total"))
            ):
                status_error = {
                    "code": measurement["error"],
                    "observed_monotonic_s": time.monotonic(),
                }
        timing["index_started"] = time.monotonic()
        # The authenticated index observer reads only the bounded active-job index.
        try:
            index = await ops.request(
                dict(op="index_status", include_queue=True),
                f"{plan['run_id']}/metrics/{number}/indexes",
            )
            backlog = backlog_sample(index)
            backlog_error = None
        except (ValueError, TypeError, KeyError, OperationError, TransportError) as error:
            backlog = None
            backlog_error = str(error)[:500]
        timing["local_started"] = time.monotonic()
        if status is not None:
            native = status["resources"]["cgroup"]
            group = native["daemon_group"]
            group_path = pathlib.Path(group["path"])
            group_rss = None if status_error else daemon_rss(status["resources"])
        daemon, lookup, storage_free, output_disk = await asyncio.gather(
            asyncio.to_thread(process_sample, plan["daemon"]),
            asyncio.to_thread(process_sample, plan["lookup"]),
            asyncio.to_thread(storage_free_bytes, plan["daemon"]["pid"], data),
            asyncio.to_thread(shutil.disk_usage, root),
        )
        events = {
            key: int(value)
            for key, value in (
                line.split() for line in (group_path / "memory.events").read_text().splitlines()
            )
        }
        row = dict(
            event="sample",
            number=number,
            sample_timing=timing,
            elapsed_s=time.monotonic() - started,
            observed_monotonic_s=time.monotonic(),
            utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
            daemon=daemon,
            lookup=lookup,
            resources=status["resources"] if status is not None else None,
            status_storage_seq=status["storage_seq"] if status is not None else None,
            backlog=backlog,
            backlog_error=backlog_error,
            events=events,
            client_peak_bytes=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * 1024,
            filesystem_free_bytes=output_disk.free,
            storage_free_bytes=storage_free,
        )
        if status_error is not None:
            row["status_error"] = status_error
        if number < 0:
            await finish_write(writer.save(row, None))
        else:
            # The slot was reserved before sampling. Record a fatal observation too,
            # then check all stop conditions without yielding to the writer.
            writer.pending.put_nowait((row, progress_snapshot()))
        if status is not None:
            if not native["enforced"] or not native["complete"]:
                raise RuntimeError("missing owned kernel limits")
            if (
                group["high_bytes"],
                group["max_bytes"],
                native["service_total"]["max_bytes"],
            ) != (
                target * 1024**2,
                peak * 1024**2,
                2048 * 1024**2,
            ):
                raise RuntimeError("native resource profile changed")
            if group_rss is not None and group_rss > peak * 1024**2:
                raise RuntimeError("native peak or OOM")
        if events.get("oom_kill", 0) or daemon["VmHWM"] > peak * 1024**2:
            raise RuntimeError("native peak or OOM")
        if row["client_peak_bytes"] > 512 * 1024**2 or lookup["VmHWM"] > 512 * 1024**2:
            raise RuntimeError("external helper ceiling")
        if min(row["filesystem_free_bytes"], *row["storage_free_bytes"].values()) < 30 * 1024**3:
            raise RuntimeError("free reserve crossed on workload output or daemon storage volume")
        return group_path

    requests = preparations = metrics = writer = None
    try:
        requests = Journal(root / "requests.jsonl", on_commit=count_request)
        preparations = Journal(root / "preparations.jsonl")
        metrics = Journal(root / "metrics.jsonl")
        work = NativeWorkload(root, plan["run_id"], plan["oracles"], ops, preparations.append)
        writer = SampleWriter(metrics, root / "progress.json")
        check_transcript_directory(
            plan["daemon"]["pid"], root / "transcripts", effective["config"]["access"]["read_roots"]
        )
        group_path = await sample(-1)
        async with asyncio.TaskGroup() as running:
            running.create_task(writer.consume())
            running.create_task(interval())
            await ready.wait()
            if concurrent:
                index_task = running.create_task(
                    index_sync.observe(
                        ops, plan["run_id"], root, bounds["started_monotonic_s"], seconds,
                        lambda: exact(plan["daemon"]),
                    )
                )
            number = None
            while not done.is_set():
                # Include the active write in the bound. Skip windows closed under
                # backpressure just as for a slow observation.
                requested = time.monotonic()
                await writer.slots.acquire()
                acquired = time.monotonic()
                number = 0 if number is None else next_sample_tick(
                    number, acquired - bounds["started_monotonic_s"]
                )
                due = bounds["started_monotonic_s"] + number
                try:
                    await asyncio.wait_for(done.wait(), timeout=max(0.001, due - time.monotonic()))
                except TimeoutError:
                    pass
                if done.is_set():
                    break
                group_path = await sample(number, group_path, acquired - requested)
            writer.pending.put_nowait(None)
        if (
            sha(plan_path) != admission["plan_sha256"]
            or sha(config_path) != admission["config_sha256"]
        ):
            raise RuntimeError("interval input changed")
        if sha(plan["scale_receipt"]) != plan["scale_receipt_sha256"]:
            raise RuntimeError("scale receipt changed during workload")
        if (
            sha(daemon_exe) != plan["daemon_sha256"]
            or sha(pathlib.Path(plan["daemon_config"])) != plan["daemon_config_sha256"]
        ):
            raise RuntimeError("native runtime identity changed")
        for name, digest in admission["source_sha256"].items():
            if sha(MODULES / name) != digest:
                raise RuntimeError("executing workload source changed")
    except BaseException as error:
        failure = dict(type=type(error).__name__, message=str(error)[:4000])
        try:
            # TaskGroup has stopped dispatch and joined any in-flight write.
            if writer is not None and not writer.broken and not writer.pending.empty():
                writer.pending.put_nowait(None)
                await finish_write(writer.consume(draining=True))
        except asyncio.CancelledError:
            # The drain completed. Preserve the original reason for stopping.
            pass
        except Exception as write_error:
            raise BaseExceptionGroup("interval and sample drain failed", [error, write_error]) from None
        raise
    finally:
        primary = sys.exception() if failure else None
        errors = []
        for journal in (requests, preparations, metrics):
            if journal is None:
                continue
            try:
                journal.close()
            except OSError as error:
                errors.append(error)
        if errors and failure is None:
            failure = dict(type="OSError", message=str(errors[0])[:4000])
        if failure:
            try:
                publish(root / "failure.json", failure)
            except OSError as error:
                errors.append(error)
        try:
            publish(
                root / "state.json",
                dict(
                    phase="failed" if failure else "awaiting_oracle",
                    failure=failure,
                    counts=counts,
                    process=admission["process"],
                    elapsed_s=time.monotonic() - started,
                    admission_sha256=sha(root / "admission.json"),
                ),
            )
        except OSError as error:
            if not failure:
                raise
            errors.append(error)
        if errors:
            if primary is not None:
                errors.insert(0, primary)
            raise BaseExceptionGroup("workload finalization failed", errors) from None
    report = summarize(
        records(root / "requests.jsonl"),
        seconds,
        records(root / "preparations.jsonl"),
        plan["oracles"]["corrections"],
    )
    assessed = assess(report, list(records(root / "metrics.jsonl")), seconds, target, peak, bounds)
    if concurrent:
        observation = index_task.result()
        writes = index_sync.completed_writes(observation, records(root / "requests.jsonl"))
        assessed["concurrent_index"] = dict(observation=observation, writes=writes)
        if "error" in observation or not any(writes["counts"].values()):
            assessed["gaps"].append("index build overlapping a confirmed write")
            assessed["interval_thresholds_pass"] = False
    result = dict(
        status="INTERVAL_EXECUTED_PENDING_OFFLINE_ORACLES"
        if assessed["interval_thresholds_pass"]
        else "INTERVAL_THRESHOLDS_FAILED",
        requests=report,
        assessment=assessed,
        elapsed_s=time.monotonic() - started,
        journal_sha256={
            name: sha(root / name)
            for name in ("requests.jsonl", "preparations.jsonl", "metrics.jsonl")
        },
        full_native_acceptance=False,
    )
    publish(root / "result.json", result)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=pathlib.Path)
    parser.add_argument("config", type=pathlib.Path)
    parser.add_argument("output", type=pathlib.Path)
    args = parser.parse_args()
    result = asyncio.run(
        run(args.plan.resolve(strict=True), args.config.resolve(strict=True), args.output.resolve())
    )
    print(json.dumps(dict(status=result["status"], assessment=result["assessment"])))
    raise SystemExit(0 if result["assessment"]["interval_thresholds_pass"] else 1)
