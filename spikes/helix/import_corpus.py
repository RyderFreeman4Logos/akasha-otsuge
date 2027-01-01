#!/usr/bin/env python3
"""Reproduce a pinned corpus into a resumable import without a second JSONL copy."""

import argparse
from contextlib import ExitStack
import fcntl
import json
import os
import pathlib
import subprocess
import sys
import time
import uuid

from run_case import available_bytes, digest, observer_identity, scratch_environment, process_identity, publish

OWNER = "akasha-otsuge MVP-003 owned corpus import and database\n"


def require_stopped(state):
    owner = process_identity(state["controller"]["pid"])
    if owner and owner["state"] != "Z" and owner["start_ticks"] == state["controller"]["start_ticks"]:
        raise ValueError("previous import controller is live")
    for attempt in state["attempts"]:
        for unit in attempt["units"]:
            active = subprocess.run(["systemctl", "--user", "show", unit, "-p", "ActiveState", "--value"],
                                    check=True, capture_output=True, text=True, timeout=15).stdout.strip()
            if active not in {"inactive", "failed"}:
                raise ValueError("previous import unit is still live")


def recover_prefix(identity, manifest, documents, needed):
    # Historical verification could reset the byte count without losing rows.
    # Reproduce only the necessary committed prefix from checksum-verified shards.
    unit = "akasha-prefix-" + uuid.uuid4().hex
    reader_script = pathlib.Path(__file__).resolve().parents[1] / "data/frozen_prefix.py"
    command = ["systemd-run", "--user", "--quiet", "--wait", "--pipe", "--collect", "--unit=" + unit,
               "-p", "MemoryMax=8589934592", "-p", "MemorySwapMax=0", "-p", "RuntimeMaxSec=43200",
               "-p", "RuntimeDirectory=" + unit, "-p", "RuntimeDirectoryMode=0700",
               identity["data_python"], str(reader_script), identity["input"], str(manifest), identity["manifest_sha256"]]
    with subprocess.Popen(command, stdout=subprocess.PIPE) as reader:
        try:
            content = 0
            for count in range(1, documents + 1):
                line = reader.stdout.readline(512 * 1024 + 1)
                if not line.endswith(b"\n") or len(line) > 512 * 1024:
                    raise ValueError("incomplete or oversized frozen prefix record")
                content += len(json.loads(line)["body"].encode("utf-8"))
                if content >= needed:
                    return {"documents": count, "content_bytes": content}
        finally:
            try:
                stop(unit, reader)
            finally:
                reader.stdout.close()
    raise ValueError("durable input prefix does not cover required database headroom")


def check_controller_space(run, required, expected):
    if available_bytes(run) < required:
        raise ValueError("insufficient import controller headroom")
    if not os.path.samestat(expected, run.lstat()):
        raise ValueError("import directory changed during admission")


def check_resume_space(database, identity, corpus, prior=None, *, manifest=None):
    # Keep the full index, scratch and overhead budgets. Replay can rewrite
    # content_bytes to zero while the already committed prefix stays in place.
    prefix = {"documents": 0, "content_bytes": 0}
    replay_limit = 0
    checkpoint = database / "import-progress.json"
    if checkpoint.exists():
        progress = json.loads(checkpoint.read_bytes())
        content = progress.get("content_bytes")
        durable = progress.get("durable_documents")
        completed = progress.get("completed")
        if (progress.get("manifest_sha256") == identity["manifest_sha256"]
                and progress.get("phase") in {"verify_prefix", "import", "import_complete"}
                and type(durable) is int and type(completed) is int and 0 <= completed <= durable <= corpus["documents"]
                and type(content) is int and 0 <= content <= corpus["indexed_body_utf8_bytes"]):
            prefix = {"documents": completed, "content_bytes": content}
            if progress["phase"] == "verify_prefix":
                replay_limit = durable
            if (isinstance(prior, dict) and type(prior.get("documents")) is int
                    and 0 <= prior["documents"] <= durable and type(prior.get("content_bytes")) is int
                    and content < prior["content_bytes"] <= corpus["indexed_body_utf8_bytes"]):
                prefix = prior
    plan = identity["disk_plan"]
    required = sum(plan.values())
    shortfall = required - available_bytes(database)
    if (manifest is not None and replay_limit > prefix["documents"] and
            prefix["content_bytes"] < shortfall <= min(plan["authority_bytes"], corpus["indexed_body_utf8_bytes"])):
        prefix = recover_prefix(identity, manifest, replay_limit, shortfall)
        if prefix["content_bytes"] > corpus["indexed_body_utf8_bytes"]:
            raise ValueError("reproduced prefix exceeds the frozen manifest")
        shortfall = required - available_bytes(database)
    if shortfall > min(prefix["content_bytes"], plan["authority_bytes"]):
        raise ValueError("insufficient database headroom to resume the import")
    return prefix


def adopt_database(run, state, corpus, source=None, *, manifest=None, destination=None):
    """Journal the exact prior run before a same-filesystem directory transfer."""
    record = state.get("adoption")
    source = pathlib.Path(record["run"] if record else source).resolve(strict=True)
    if source == run or source.is_relative_to(run) or run.is_relative_to(source):
        raise ValueError("adoption requires separate run directories")
    destination = destination or run.lstat()
    if (source / "OWNER").read_text() != OWNER or source.stat().st_dev != destination.st_dev:
        raise ValueError("adoption requires an owned run on the same filesystem")
    with (source / "controller.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        previous = json.loads((source / "state.json").read_text())
        require_stopped(previous)
        if previous["phase"] == "completed":
            raise ValueError("adoption is only for an incomplete import")
        if digest(source / "probe") != previous["binary_sha256"]:
            raise ValueError("prior import binary changed")
        for name in ("input", "manifest_sha256", "preparer_sha256", "data_python", "disk_plan"):
            if previous["identity"][name] != state["identity"][name]:
                raise ValueError("adoption corpus or reservation differs")
        old, new = source / "database", run / "database"
        if old.is_symlink() or new.is_symlink():
            raise ValueError("adoption database must not be a symlink")
        if old.is_dir() and not new.exists():
            state["resume_prefix"] = check_resume_space(old, state["identity"], corpus, previous.get("resume_prefix"),
                                                       manifest=manifest)
            # Prefix recovery can take hours. Recheck before transferring ownership.
            plan = state["identity"]["disk_plan"]
            check_controller_space(run, sum(plan.values()) - plan["authority_bytes"], destination)
        if not record:
            if not old.is_dir() or new.exists():
                raise ValueError("adoption requires exactly one original database")
            for original, archived in [(source / "state.json", "origin-state.json"),
                                       (old / "import-progress.json", "origin-progress.json")]:
                with (run / archived).open("xb") as output:
                    output.write(original.read_bytes())
                    output.flush()
                    os.fsync(output.fileno())
            record = {"run": str(source), "state_sha256": digest(source / "state.json"),
                      "binary_sha256": previous["binary_sha256"],
                      "progress_sha256": digest(old / "import-progress.json"), "complete": False}
            state.update(adoption=record, phase="adoption_prepared")
            publish(run / "state.json", state)
        if (digest(source / "state.json") != record["state_sha256"]
                or digest(run / "origin-state.json") != record["state_sha256"]
                or digest(run / "origin-progress.json") != record["progress_sha256"]):
            raise ValueError("adoption origin evidence changed")
        if old.exists() == new.exists():
            raise ValueError("adoption must have exactly one database location")
        if old.exists():
            if digest(old / "import-progress.json") != record["progress_sha256"]:
                raise ValueError("original database progress changed before transfer")
            os.rename(old, new)
        elif digest(new / "import-progress.json") != record["progress_sha256"]:
            raise ValueError("transferred database changed before adoption completion")
        for directory in (source, run):
            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        record["complete"] = True
        state["phase"] = "adopted"
        publish(run / "state.json", state)


def stop(unit, child, *, failed=False):
    # The systemd-run client can exit before its transient unit.
    if failed or child.poll() is None:
        try:
            subprocess.run(["systemctl", "--user", "stop", unit], check=failed, timeout=60)
        finally:
            child.wait(timeout=60)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=pathlib.Path)
    parser.add_argument("manifest", type=pathlib.Path)
    parser.add_argument("run", type=pathlib.Path)
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("python", type=pathlib.Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--resume", action="store_true")
    mode.add_argument("--adopt-run", type=pathlib.Path, help="explicitly transfer a stopped partial import to this new binary/run")
    with ExitStack() as locks:
        return _run(parser.parse_args(), locks)


def _run(args, locks):
    inputs, manifest_path, run = args.input.resolve(strict=True), args.manifest.resolve(strict=True), args.run.resolve()
    # Preserve the venv invocation path; resolving its symlink discards PyArrow.
    data_python = args.python.absolute()
    if not data_python.is_file():
        raise ValueError("missing corpus Python interpreter")
    if manifest_path.stat().st_size > 1024**2:
        raise ValueError("corpus manifest exceeds 1 MiB")
    manifest = json.loads(manifest_path.read_text())
    repo = pathlib.Path(__file__).resolve().parents[2]
    prepare = repo / "spikes/data/prepare_corpus.py"
    observer = repo / "spikes/measure.py"
    if manifest["code_sha256"] != {name: digest(prepare.with_name(name)) for name in
                                   ("download.py", "prepare_corpus.py", "sources.json")}:
        raise ValueError("corpus preparer differs from frozen manifest")
    # Planning envelopes are reservations, not measured index sizes or acceptance.
    plan = {"authority_bytes": 75_000_000_000, "current_index_bytes": 45_000_000_000,
            "next_index_bytes": 45_000_000_000, "scratch_bytes": 4_000_000_000,
            "free_reserve_bytes": 30 * 1024**3}
    reserved_during_import = sum(plan.values()) - plan["authority_bytes"]
    identity = {"input": str(inputs), "manifest_sha256": digest(manifest_path),
                "preparer_sha256": digest(prepare), "prefix_reader_sha256": digest(prepare.with_name("frozen_prefix.py")),
                **observer_identity(observer),
                "controller_sha256": digest(__file__), "data_python": str(data_python),
                "profile": "high", "producer_memory_max": 8 * 1024**3,
                "engine_memory_max": 2 * 1024**3, "runtime_max_seconds": 43200,
                "disk_plan": plan}
    state_path = run / "state.json"
    if not args.resume:
        required = reserved_during_import + 1024**3 if args.adopt_run else sum(plan.values())
        if available_bytes(run.parent) < required:
            raise ValueError("insufficient disk for authority, two index generations, scratch and reserve")
        run.mkdir(mode=0o700)
    run_fd = os.open(run, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    locks.callback(os.close, run_fd)
    destination = os.fstat(run_fd)
    if args.resume:
        if (run / "OWNER").read_text() != OWNER or not state_path.is_file():
            raise ValueError("resume requires an owned import run and its state")
        owner_lock = locks.enter_context((run / "controller.lock").open("rb"))
        fcntl.flock(owner_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        state = json.loads(state_path.read_text())
        if state["identity"] != identity or digest(run / "probe") != state["binary_sha256"]:
            raise ValueError("import identity changed")
        require_stopped(state)
        if state["phase"] == "completed":
            for name, expected in state["result"]["artifact_sha256"].items():
                if digest(run / name) != expected:
                    raise ValueError("completed import artifact changed")
            print(json.dumps(state["result"]))
            return 0
        check_controller_space(run, reserved_during_import, destination)
        if state.get("adoption") and not state["adoption"]["complete"]:
            adopt_database(run, state, manifest["corpus"], manifest=manifest_path, destination=destination)
        if not (run / "database").exists():
            raise ValueError("no import database to resume; inspect the failed admission")
    else:
        try:
            check_controller_space(run, required, destination)
        except Exception as error:
            try:
                if os.path.samestat(destination, run.lstat()):
                    run.rmdir()
            except OSError as cleanup_error:
                error.add_note(f"could not remove refused import directory: {cleanup_error}")
            raise
        owner_lock = locks.enter_context((run / "controller.lock").open("a"))
        fcntl.flock(owner_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        (run / "OWNER").write_text(OWNER)
        subprocess.run(["cp", "--reflink=auto", "--", args.binary.resolve(strict=True), run / "probe"], check=True)
        (run / "probe").chmod(0o700)
        with (run / "probe").open("rb") as executable:
            os.fsync(executable.fileno())
        state = {"identity": identity, "binary_sha256": digest(run / "probe"), "attempts": [],
                 "controller": process_identity(os.getpid()), "phase": "prepared"}
        if args.adopt_run:
            adopt_database(run, state, manifest["corpus"], args.adopt_run, manifest=manifest_path, destination=destination)
    database = run / "database"
    database_ready = bool(args.resume or args.adopt_run)
    if database_ready:
        state["resume_prefix"] = check_resume_space(database, identity, manifest["corpus"],
                                                   state.get("resume_prefix"), manifest=manifest_path)
    # Copying the probe or reconciling the database can change the control volume's headroom.
    check_controller_space(run, reserved_during_import if database_ready else sum(plan.values()), destination)
    attempt_id = uuid.uuid4().hex
    attempt_dir = run / attempt_id
    attempt_dir.mkdir()
    units = ["akasha-stream-" + attempt_id, "akasha-import-" + attempt_id]
    attempt = {"id": attempt_id, "units": units, "phase": "admitted", "started_unix_s": time.time()}
    state.update(controller=process_identity(os.getpid()), phase="running")
    state["attempts"].append(attempt)
    publish(state_path, state)
    common = ["systemd-run", "--user", "--quiet", "--wait", "--pipe", "--collect", "-p", "MemorySwapMax=0", "-p", "RuntimeMaxSec=43200"]
    producer_command = common + ["--unit=" + units[0], "-p", "MemoryMax=8589934592", str(data_python), str(prepare), "stream", str(inputs), str(manifest_path)]
    consumer_command = common + [*scratch_environment(plan["scratch_bytes"] + plan["free_reserve_bytes"]), "--unit=" + units[1], "-p", "MemoryMax=2147483648", "-p", "Environment=AKASHA_SPIKE_PROFILE=high",
                                 sys.executable, str(observer), str(attempt_dir / "memory.jsonl"), str(run / "probe"),
                                 str(database), "--resume-load" if database_ready else "--load", "/dev/stdin", str(manifest_path)]
    attempt.update(producer_command=producer_command, consumer_command=consumer_command)
    publish(state_path, state)
    started = time.monotonic()
    failure = None
    producer = consumer = None
    with (attempt_dir / "producer.log").open("x") as producer_log, (attempt_dir / "consumer.log").open("x") as consumer_log:
        try:
            producer = subprocess.Popen(producer_command, stdout=subprocess.PIPE, stderr=producer_log)
            consumer = subprocess.Popen(consumer_command, stdin=producer.stdout, stdout=consumer_log, stderr=subprocess.STDOUT)
            producer.stdout.close()
            while True:
                free = available_bytes(run)
                # A fresh loader creates the database. Once present, its own
                # quota must remain observable even if the controller has room.
                if not database_ready:
                    try:
                        database.lstat()
                    except FileNotFoundError:
                        pass
                    else:
                        database_ready = True
                if database_ready and free >= reserved_during_import:
                    free = min(free, available_bytes(database))
                if free < reserved_during_import:
                    raise RuntimeError("disk reservation reached; stop before consuming next-generation or safety reserve")
                progress_path = database / "import-progress.json"
                progress = json.loads(progress_path.read_text()) if progress_path.exists() else {"completed": 0, "total": manifest["corpus"]["documents"]}
                progress.update(controller=process_identity(os.getpid()), elapsed_controller_s=time.monotonic() - started,
                                free_bytes=free, reserved_bytes=reserved_during_import, active_attempt=attempt_id)
                publish(run / "progress.json", progress)
                codes = [producer.poll(), consumer.poll()]
                if any(code is not None and code != 0 for code in codes):
                    raise RuntimeError(f"stream/import process failed: {codes}")
                if all(code == 0 for code in codes):
                    break
                time.sleep(2)
        except Exception as error:
            failure = str(error) or type(error).__name__
        finally:
            for unit, child in zip(units, [producer, consumer]):
                if child is not None:
                    try:
                        stop(unit, child, failed=failure is not None)
                    except (OSError, subprocess.SubprocessError) as error:
                        failure = f"{failure or 'cleanup failed'}; {unit}: {error}"
    attempt.update(producer_exit=producer.returncode if producer else None, consumer_exit=consumer.returncode if consumer else None,
                   elapsed_seconds=time.monotonic() - started)
    if failure is None:
        try:
            events = [json.loads(line) for line in (attempt_dir / "memory.jsonl").read_text().splitlines()]
            executed = [row for row in events if row["event"] == "executable"]
            terminal = [row for row in events if row["event"] == "exit"]
            verified = any(json.loads(line).get("stream_verified") == manifest["corpus"]["prepared_sha256"]
                           for line in (attempt_dir / "producer.log").read_text().splitlines() if line.startswith("{"))
            progress = json.loads((run / "database/import-progress.json").read_text())
            if len(executed) != 1 or executed[0]["sha256"] != state["binary_sha256"] or len(terminal) != 1 or terminal[0]["code"] != 0 or not verified or progress["phase"] != "import_complete":
                failure = "terminal executable, stream or import receipt mismatch"
        except (OSError, ValueError, KeyError) as error:
            failure = str(error)
    attempt["phase"] = "completed" if failure is None else "failed"
    attempt["failure"] = failure
    state.update(phase=attempt["phase"], result={"status": "passed" if failure is None else "failed", "failure": failure,
                 "documents": manifest["corpus"]["documents"], "manifest_sha256": identity["manifest_sha256"],
                 "binary_sha256": state["binary_sha256"], "attempt": attempt_id,
                 "elapsed_seconds": attempt["elapsed_seconds"], "indexes": "not_built", "acceptance": "not_run"})
    state["result"]["artifact_sha256"] = {str(path.relative_to(run)): digest(path) for path in
        [attempt_dir / "producer.log", attempt_dir / "consumer.log", attempt_dir / "memory.jsonl", run / "database/import-progress.json"] if path.exists()}
    publish(state_path, state)
    print(json.dumps(state["result"]))
    return int(failure is not None)


if __name__ == "__main__":
    raise SystemExit(main())
