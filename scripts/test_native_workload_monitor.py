import asyncio
import json
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, patch

from scripts.native_workload import __main__ as runner
from scripts.native_workload.journal import JournalError, records
from scripts.native_workload.operations import OperationError

UNAVAILABLE = {
    "complete": False,
    "error": "RESOURCE_MEASUREMENT_UNAVAILABLE",
    "daemon_group": None,
    "runner_group": None,
    "service_total": None,
}


class WorkloadMonitor(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        work = self.root / ".spike-work"
        work.mkdir()
        self.output = work / "native-workload-test"
        self.data = self.root / "daemon data"
        (self.data / "authority" / "kv").mkdir(parents=True)
        (self.data / "search").mkdir()
        self.config = self.root / "settings.toml"
        self.config.write_text(
            "[execution]\nseconds=2\n[resources]\ntarget_mib=512\npeak_mib=640\n"
            "service_total_mib=2048\n[reliability]\nmax_attempts=1\nrequest_timeout_s=10\njob_timeout_s=600\n"
        )
        # Sample a small process even when the surrounding Python test suite has a large HWM.
        observer = self.enterContext(subprocess.Popen(["sleep", "30"]))
        self.addCleanup(observer.terminate)
        self.pid = observer.pid
        identity = runner.process_identity(self.pid)
        self.plan = self.root / "plan.json"
        self.plan.write_text(
            json.dumps(
                {
                    "run_id": "test",
                    "daemon": identity,
                    "lookup": identity,
                    "socket": "unused",
                    "daemon_sha256": runner.sha(Path(f"/proc/{self.pid}/exe")),
                    "daemon_config": str(self.config),
                    "scale_receipt": str(self.config),
                    "daemon_config_sha256": runner.sha(self.config),
                    "scale_receipt_sha256": runner.sha(self.config),
                    "oracles": {"corrections": []},
                }
            )
        )
        self.events = self.root / "memory.events"
        self.events.write_text("oom_kill 0\nhigh 3\n")
        self.read_roots = [self.output / "transcripts"]
        self.execute = AsyncMock(return_value={"status": "error", "code": "RESOURCE_BUSY"})

    def test_slow_sample_skips_only_closed_windows(self):
        for previous, elapsed, expected in [
            (0, 0.95, 1),
            (0, 1.25, 1),
            (0, 3.25, 3),
            (3, 3.25, 4),
        ]:
            with self.subTest(previous=previous, elapsed=elapsed):
                self.assertEqual(runner.next_sample_tick(previous, elapsed), expected)

    async def run_fixture(self, code, *, tick=0, oom=0, available=None, native=False):
        seen = set()

        async def request(_, command, request_id):
            self.assertNotIn(request_id, seen)
            seen.add(request_id)
            if command["op"] == "config_show":
                return {
                    "config": {
                        "paths": {"data_dir": str(self.data)},
                        "access": {"read_roots": [str(root) for root in self.read_roots]},
                    }
                }
            if command["op"] == "status":
                measurement = {
                    "complete": True,
                    "daemon_group": {"rss_bytes": 80 * 2**20},
                }
                if request_id == f"test/metrics/{tick}":
                    self.events.write_text(f"oom_kill {oom}\nhigh 7\n")
                    if isinstance(code, runner.TransportError):
                        raise code
                    if not isinstance(code, dict):
                        raise OperationError(code)
                    measurement = code
                return {
                    "pid": self.pid,
                    "storage_seq": 10,
                    "resources": {
                        "measurement": measurement,
                        "cgroup": {
                            "enforced": True,
                            "complete": True,
                            "daemon_group": {
                                "path": str(self.root),
                                "high_bytes": 512 * 2**20,
                                "max_bytes": 640 * 2**20,
                            },
                            "service_total": {"max_bytes": 2048 * 2**20},
                        },
                    },
                }
            if command["op"] == "job_show":
                self.assertEqual(command["id"], "test/concurrent-index-sync")
                return {"id": command["id"]}
            if command["op"] == "memory_show":
                return self.correction_snapshot
            self.assertEqual(command, {"op": "index_status", "include_queue": True})
            queued = 2 if request_id == "test/metrics/0/indexes" else 0
            return {
                "generation": "g",
                "lexical_watermark": 10,
                "vector": {"generation": "v", "watermark": 9},
                "active_vector": None,
                "queue": {
                    "storage_seq": 10,
                    "queued": queued,
                    "running": 1,
                    "queued_json_bytes": queued * 97,
                },
            }

        def workload(root, *_):
            (root / "transcripts").mkdir()
            return self.execute

        with (
            patch.object(runner, "REPO", self.root),
            patch.object(runner.NativeOperations, "request", request),
            patch.object(runner, "NativeWorkload", runner.NativeWorkload if native else workload),
            patch.object(runner, "available_bytes", side_effect=available or (lambda path: 32 * 1024**3)),
            patch.object(runner.shutil, "disk_usage") as disk,
            patch.object(runner.resource, "getrusage") as usage,
        ):
            usage.return_value.ru_maxrss = 1024
            disk.return_value.free = 32 * 1024**3
            if available:
                disk.side_effect = lambda path: SimpleNamespace(free=available(Path(path)))
            return await runner.run(self.plan, self.config, self.output)

    async def test_progress_publish_allows_offers_and_keeps_counts_frozen(self):
        loop = asyncio.get_running_loop()
        publishing = asyncio.Event()
        offered = threading.Event()
        publish, append = runner.publish, runner.Journal.append
        snapshots = []

        def block_first_progress(path, value):
            if path.name == "progress.json" and not snapshots:
                loop.call_soon_threadsafe(publishing.set)
                self.assertTrue(offered.wait(5), "progress publication blocked the event loop")
                snapshots.append(dict(value["counts"]))
            publish(path, value)

        async def offer_during_publish(journal, row, *following):
            if row["event"] == "offered":
                await publishing.wait()
            await append(journal, row, *following)
            if row["event"] == "offered":
                # The request counter is committed before this callback runs.
                loop.call_soon(offered.set)

        with (
            patch.object(runner, "publish", block_first_progress),
            patch.object(runner.Journal, "append", offer_during_publish),
        ):
            await self.run_fixture("RESOURCE_BUSY")
        self.assertEqual(snapshots, [{"interval": 1}])
        self.execute.assert_awaited()

    async def test_cancel_during_request_fsync_counts_the_durable_row(self):
        loop = asyncio.get_running_loop()
        writing, release = asyncio.Event(), threading.Event()
        fsync = runner.os.fsync
        requests = self.output / "requests.jsonl"

        def blocked(fd):
            if Path(f"/proc/self/fd/{fd}").readlink() == requests.resolve():
                loop.call_soon_threadsafe(writing.set)
                self.assertTrue(release.wait(5))
            fsync(fd)

        async def schedule(run_id, seconds, work, emit):
            await emit(dict(event="outcome", outcome={"status": "error"}))
            self.fail("continued dispatch after cancellation")

        with patch.object(runner.os, "fsync", blocked), patch.object(runner, "run_schedule", schedule):
            task = asyncio.create_task(self.run_fixture("RESOURCE_BUSY"))
            try:
                await asyncio.wait_for(writing.wait(), 5)
                task.cancel()
                await asyncio.sleep(0)
                task.cancel()
                await asyncio.sleep(0)
                self.assertFalse(task.done())
            finally:
                release.set()
                with self.assertRaises(asyncio.CancelledError):
                    await asyncio.wait_for(task, 5)
        self.assertEqual(list(records(requests)), [dict(event="outcome", outcome={"status": "error"})])
        state = self.assert_failed("CancelledError")
        self.assertEqual(state["counts"], {"outcome": 1, "error": 1})

    async def test_failed_fsync_stops_waiting_append_even_after_repeated_cancellation(self):
        loop = asyncio.get_running_loop()
        writing, release = asyncio.Event(), threading.Event()
        committed = []
        path = self.root / "journal"
        journal = runner.Journal(path, on_commit=committed.append)
        self.addCleanup(journal.close)

        def fail(fd):
            loop.call_soon_threadsafe(writing.set)
            self.assertTrue(release.wait(5))
            raise OSError("failed sync")

        with patch.object(runner.os, "fsync", fail):
            first = asyncio.create_task(journal.append(1))
            try:
                await asyncio.wait_for(writing.wait(), 5)
                second = asyncio.create_task(journal.append(2))
                for _ in range(2):
                    first.cancel()
                    await asyncio.sleep(0)
                    self.assertFalse(first.done() or second.done())
            finally:
                release.set()
            with self.assertRaisesRegex(JournalError, "failed sync"):
                await first
            with self.assertRaisesRegex(JournalError, "previously failed"):
                await second
        self.assertEqual(committed, [])
        self.assertEqual(list(records(path)), [1])

    async def test_ready_client_syncs_offer_and_admission_once_before_dispatch(self):
        path = self.root / "requests.jsonl"
        committed = []
        journal = runner.Journal(path, on_commit=lambda row: committed.append(row["event"]))
        self.addCleanup(journal.close)
        client = dict(client=1, kind="original_write", period_s=1, offset_s=0)
        sync = runner.os.fsync
        batches = []

        async def execute(*args):
            self.assertEqual(committed, ["interval", "offered", "admitted"])
            return dict(status="success")

        def record(fd):
            batches.append([r["event"] for r in records(path)][len(committed):])
            sync(fd)

        with patch.object(runner.os, "fsync", record):
            await runner.run_schedule("ready", 0.2, execute, journal.append, [client])
        self.assertEqual(batches, [["interval"], ["offered", "admitted"], ["outcome"], ["drained"]])
        self.assertEqual(committed, [r["event"] for r in records(path)])
        self.assertEqual(list(records(path))[3]["outcome"], {"status": "success"})

    async def test_paired_admission_cannot_overflow_or_straddle_a_batch(self):
        path = self.root / "journal"
        journal = runner.Journal(path)
        self.addCleanup(journal.close)
        with self.assertRaises(JournalError):
            await journal.append(*range(9))
        with patch.object(runner.os, "fsync", side_effect=[None, OSError("admission sync")]):
            with self.assertRaisesRegex(JournalError, "admission sync"):
                await asyncio.gather(journal.append(*range(7)), journal.append(7, 8))
        self.assertEqual(journal.sequence, 7)
        self.assertEqual(list(records(path)), list(range(9)))

    async def test_concurrent_records_share_sync_and_commit_before_cancellation(self):
        path = self.root / "journal"
        committed = []
        journal = runner.Journal(path, on_commit=committed.append)
        self.addCleanup(journal.close)
        loop = asyncio.get_running_loop()
        writing, release = asyncio.Event(), threading.Event()
        sync = runner.os.fsync

        def hold(fd):
            loop.call_soon_threadsafe(writing.set)
            self.assertTrue(release.wait(5))
            sync(fd)

        with patch.object(runner.os, "fsync", side_effect=hold) as calls:
            tasks = [asyncio.create_task(journal.append(i)) for i in range(10)]
            try:
                await asyncio.wait_for(writing.wait(), 5)
                for _ in range(2):
                    tasks[1].cancel()
                    await asyncio.sleep(0)
                self.assertFalse(any(task.done() for task in tasks))
                self.assertEqual(committed, [])
            finally:
                release.set()
                results = await asyncio.gather(*tasks, return_exceptions=True)
        self.assertEqual(calls.call_count, 2)
        self.assertIsInstance(results.pop(1), asyncio.CancelledError)
        self.assertEqual(results, [None] * 9)
        self.assertEqual(committed, list(range(10)))
        self.assertEqual(list(records(path)), committed)

    async def test_shared_sync_failure_acknowledges_no_records_and_stops_later_batches(self):
        path = self.root / "journal"
        committed = []
        journal = runner.Journal(path, on_commit=committed.append)
        self.addCleanup(journal.close)
        with patch.object(runner.os, "fsync", side_effect=OSError("uncertain sync")) as sync:
            errors = await asyncio.gather(
                *(journal.append(i) for i in range(9)), return_exceptions=True
            )
        self.assertEqual(sync.call_count, 1)
        self.assertTrue(all(isinstance(e, JournalError) for e in errors))
        self.assertEqual(
            [str(e) for e in errors], ["uncertain sync"] * 8 + ["journal previously failed"]
        )
        self.assertEqual(committed, [])
        self.assertEqual(list(records(path)), list(range(8)))

    async def test_invalid_record_rejects_batch_before_any_write(self):
        path = self.root / "journal"
        journal = runner.Journal(path)
        self.addCleanup(journal.close)
        errors = await asyncio.gather(
            journal.append(1), journal.append(float("nan")), return_exceptions=True
        )
        self.assertTrue(all(isinstance(e, JournalError) for e in errors))
        await journal.append(3)
        self.assertEqual(list(records(path)), [3])

    async def test_short_writes_complete_the_record_before_commit(self):
        path = self.root / "journal"
        journal = runner.Journal(path)
        self.addCleanup(journal.close)
        write = journal.file.write
        with patch.object(journal.file, "write", lambda b: write(b[:7])):
            await journal.append(1)
            await journal.append(2)
        self.assertEqual(list(records(path)), [1, 2])

    def assert_failed(self, reason):
        state = json.loads((self.output / "state.json").read_bytes())
        failure = json.loads((self.output / "failure.json").read_bytes())
        self.assertEqual(state["phase"], "failed")
        self.assertEqual(state["failure"], failure)
        self.assertEqual(failure["type"], reason)
        self.assertFalse((self.output / "result.json").exists())
        return state

    async def assert_setup_failure(self, error, message, count, *, native=False):
        opened = []
        open_file = Path.open

        def track(path, *args, **kwargs):
            file = open_file(path, *args, **kwargs)
            if path.suffix == ".jsonl":
                opened.append(file)
                self.addCleanup(file.close)
            return file

        with (
            patch.object(Path, "open", track),
            patch.object(runner, "run_schedule", side_effect=AssertionError("dispatched")) as schedule,
            self.assertRaisesRegex(error, message),
        ):
            await self.run_fixture("RESOURCE_BUSY", native=native)
        schedule.assert_not_called()
        self.assertEqual([file.closed for file in opened], [True] * count)
        state = self.assert_failed(error.__name__)
        self.assertIn(message, state["failure"]["message"])
        self.assertEqual(state["counts"], {})

    async def test_second_journal_directory_sync_failure_closes_both_files(self):
        initialize = runner.Journal.__init__

        def fail_second(journal, path, **kwargs):
            if path.name != "preparations.jsonl":
                return initialize(journal, path, **kwargs)
            with patch.object(runner.os, "fsync", side_effect=OSError("directory sync failed")):
                initialize(journal, path, **kwargs)

        with patch.object(runner.Journal, "__init__", fail_second):
            await self.assert_setup_failure(OSError, "directory sync failed", 2)

    def test_initialization_reports_sync_and_cleanup_failures_in_order(self):
        close_fd, close_file = runner.os.close, runner.Journal.close

        def fail_after(close, reason):
            def fail(handle):
                close(handle)
                raise OSError(reason)

            return fail

        with (
            patch.object(runner.os, "fsync", side_effect=OSError("sync")),
            patch.object(runner.os, "close", fail_after(close_fd, "directory")),
            patch.object(runner.Journal, "close", fail_after(close_file, "journal")),
            self.assertRaises(ExceptionGroup) as raised,
        ):
            runner.Journal(self.root / "new.jsonl")
        self.assertEqual([str(e) for e in raised.exception.exceptions], ["sync", "directory", "journal"])

    async def test_invalid_workload_closes_all_journals(self):
        await self.assert_setup_failure(ValueError, "four distinct correction targets", 3, native=True)

    async def test_writer_setup_failure_skips_drain_and_closes_all_journals(self):
        with patch.object(runner, "SampleWriter", side_effect=RuntimeError("writer setup failed")):
            await self.assert_setup_failure(RuntimeError, "writer setup failed", 3)

    async def assert_preparation_failure(self, kind):
        plan = json.loads(self.plan.read_text())
        plan["oracles"] = {role: [{}] for role in runner.MINIMUMS}
        plan["oracles"]["corrections"] = [dict(id=str(i), scope={}) for i in range(4)]
        self.plan.write_text(json.dumps(plan))
        client = next(c for c in runner.clients() if c["kind"] == kind)
        with (
            patch("scripts.native_workload.schedule.clients", return_value=[client]),
            patch.object(runner.NativeOperations, kind) as dispatch,
            self.assertRaises(ExceptionGroup) as raised,
        ):
            await self.run_fixture("RESOURCE_BUSY", native=True)
        dispatch.assert_not_awaited()
        self.assertIsNotNone(raised.exception.subgroup(JournalError))
        events = [r["event"] for r in records(self.output / "requests.jsonl")]
        self.assertEqual(events, ["interval", "offered", "admitted"])
        self.assert_failed("ExceptionGroup")

    async def test_stalled_preparation_write_stops_dispatch(self):
        append = runner.Journal.append

        async def stall(journal, row, *following):
            if Path(journal.file.name).name != "preparations.jsonl":
                return await append(journal, row, *following)
            write = journal.file.write

            def partial(data):
                return write(data[:1]) if not journal.file.tell() else 0

            with patch.object(journal.file, "write", partial):
                await append(journal, row, *following)

        with patch.object(runner.Journal, "append", stall):
            await self.assert_preparation_failure("original_write")
        self.assertEqual((self.output / "preparations.jsonl").read_bytes(), b"{")
        self.assertFalse(any((self.output / "transcripts").iterdir()))

    async def test_correction_encoding_failure_stops_dispatch(self):
        memory = dict(
            revision=dict(key=dict(id="0"), commit_seq=1),
            record=dict(draft=dict(scope={}, source_spans=[float("nan")])),
        )
        self.correction_snapshot = dict(data=dict(state="active", revision=dict(memory=memory)))
        await self.assert_preparation_failure("correction")
        self.assertEqual((self.output / "preparations.jsonl").read_bytes(), b"")

    async def test_close_error_still_closes_other_journals_and_records_failure(self):
        closed = []
        close = runner.Journal.close

        def close_one(journal):
            close(journal)
            closed.append(journal.file.closed)
            if len(closed) == 1:
                raise OSError("close failed")

        with patch.object(runner.Journal, "close", close_one), self.assertRaises(ExceptionGroup):
            await self.run_fixture("RESOURCE_BUSY")
        self.assertEqual(closed, [True, True, True])
        self.assert_failed("OSError")

    async def test_close_and_publication_errors_keep_the_original_cancellation(self):
        cancelled = asyncio.CancelledError()
        close, publish = runner.Journal.close, runner.publish

        def fail(journal):
            close(journal)
            raise OSError("close failed")

        def fail_publication(path, value):
            if path.name == "failure.json":
                raise OSError("publication failed")
            publish(path, value)

        with (
            patch.object(runner, "check_transcript_directory", side_effect=cancelled),
            patch.object(runner.Journal, "close", fail),
            patch.object(runner, "publish", fail_publication),
            self.assertRaises(BaseExceptionGroup) as raised,
        ):
            await self.run_fixture("RESOURCE_BUSY")
        primary, *errors = raised.exception.exceptions
        self.assertIs(primary, cancelled)
        self.assertEqual([str(e) for e in errors], ["close failed"] * 3 + ["publication failed"])
        state = json.loads((self.output / "state.json").read_bytes())
        self.assertEqual(state["failure"]["type"], "CancelledError")
        self.assertEqual(state["phase"], "failed")
        self.assertFalse((self.output / "result.json").exists())

    async def test_cancellation_stops_dispatch_before_blocked_progress_finishes(self):
        loop = asyncio.get_running_loop()
        publishing, sampled, stopped = asyncio.Event(), asyncio.Event(), asyncio.Event()
        release = threading.Event()
        publish, tick = runner.publish, runner.next_sample_tick
        elapsed = []

        def blocked(path, value):
            if path.name == "progress.json":
                loop.call_soon_threadsafe(publishing.set)
                self.assertTrue(release.wait(5))
                elapsed.append(value["elapsed_s"])
            publish(path, value)

        def next_tick(previous, seconds):
            if previous == 1:
                sampled.set()
            return tick(previous, seconds)

        async def schedule(run_id, seconds, work, emit):
            await emit(dict(event="interval", started_monotonic_s=runner.time.monotonic()))
            try:
                await asyncio.Future()
            finally:
                stopped.set()

        with (
            patch.object(runner, "publish", blocked),
            patch.object(runner, "run_schedule", schedule),
            patch.object(runner, "next_sample_tick", next_tick),
        ):
            task = asyncio.create_task(self.run_fixture("RESOURCE_BUSY"))
            try:
                await asyncio.wait_for(publishing.wait(), 5)
                await asyncio.wait_for(sampled.wait(), 3)
                task.cancel()
                await asyncio.wait_for(stopped.wait(), 1)
                task.cancel()
                await asyncio.sleep(0)
                self.assertFalse(task.done())
            finally:
                release.set()
                with self.assertRaises(asyncio.CancelledError):
                    await asyncio.wait_for(task, 5)
        rows = list(records(self.output / "metrics.jsonl"))
        self.assertEqual([r["number"] for r in rows], [-1, 0, 1])
        start = next(records(self.output / "requests.jsonl"))["started_monotonic_s"]
        self.assertTrue(1 <= rows[-1]["observed_monotonic_s"] - start < 2)
        self.assertEqual(len(elapsed), 2)
        self.assertLess(*elapsed)
        self.assertFalse((self.output / "result.json").exists())

    async def test_cancelled_progress_waits_for_publication_and_reports_write_errors(self):
        loop = asyncio.get_running_loop()
        for fail in (False, True):
            started = asyncio.Event()
            release = threading.Event()

            def blocked(path, value):
                loop.call_soon_threadsafe(started.set)
                self.assertTrue(release.wait(5))
                if fail:
                    raise OSError("progress write failed")

            with self.subTest(fail=fail), patch.object(runner, "publish", blocked):
                write = asyncio.to_thread(runner.publish, self.root / "progress.json", {})
                task = asyncio.create_task(runner.finish_write(write))
                try:
                    await asyncio.wait_for(started.wait(), 5)
                    for _ in range(2):
                        task.cancel()
                        await asyncio.sleep(0)
                        self.assertFalse(task.done())
                finally:
                    release.set()
                with self.assertRaises(OSError if fail else asyncio.CancelledError):
                    await task

    async def test_oom_stops_dispatch_while_first_metrics_append_is_blocked(self):
        writing, stopped, release = asyncio.Event(), asyncio.Event(), asyncio.Event()
        append = runner.Journal.append

        async def block_first(journal, row, *following):
            if row.get("event") == "sample" and row["number"] == 0:
                writing.set()
                await release.wait()
            await append(journal, row, *following)

        async def schedule(run_id, seconds, work, emit):
            self.assertEqual([r["number"] for r in records(self.output / "metrics.jsonl")], [-1])
            await emit(dict(event="interval", started_monotonic_s=runner.time.monotonic()))
            try:
                await asyncio.Future()
            finally:
                stopped.set()

        with (
            patch.object(runner.Journal, "append", block_first),
            patch.object(runner, "run_schedule", schedule),
        ):
            task = asyncio.create_task(self.run_fixture("RESOURCE_BUSY", tick=1, oom=1))
            try:
                await asyncio.wait_for(writing.wait(), 5)
                await asyncio.wait_for(stopped.wait(), 3)
                self.assertFalse(task.done())
            finally:
                release.set()
                with self.assertRaises(ExceptionGroup) as raised:
                    await asyncio.wait_for(task, 5)
        self.assertIn("native peak or OOM", str(raised.exception.exceptions[0]))
        rows = list(records(self.output / "metrics.jsonl"))
        self.assertEqual([r["number"] for r in rows], [-1, 0, 1])
        self.assertEqual(rows[-1]["events"]["oom_kill"], 1)

    async def test_four_in_flight_including_writer_and_ordered_drain(self):
        writing, release = asyncio.Event(), asyncio.Event()
        saved = []

        async def append(row):
            writing.set()
            await release.wait()
            saved.append(row)

        writer = runner.SampleWriter(SimpleNamespace(append=append), self.root / "progress.json")
        for n in range(4):
            await asyncio.wait_for(writer.slots.acquire(), 1)
            writer.pending.put_nowait((n, None))
        task = asyncio.create_task(writer.consume())
        try:
            await asyncio.wait_for(writing.wait(), 1)
            self.assertTrue(writer.slots.locked())
            self.assertEqual(writer.pending.qsize(), 3)
        finally:
            writer.pending.put_nowait(None)
            release.set()
            await task
        self.assertEqual(saved, [0, 1, 2, 3])

    async def test_partial_metric_write_never_appends_queued_rows(self):
        append, tick = runner.Journal.append, runner.next_sample_tick
        queued = asyncio.Event()
        attempts = []

        def next_tick(number, elapsed):
            if number == 1:
                queued.set()
            return tick(number, elapsed)

        async def partial(journal, row, *following):
            if row.get("event") == "sample" and row["number"] >= 0:
                attempts.append(row["number"])
                journal.file.write(b"{")
                await asyncio.wait_for(queued.wait(), 3)
                raise OSError("partial sample")
            await append(journal, row, *following)

        with (
            patch.object(runner.Journal, "append", partial),
            patch.object(runner, "next_sample_tick", next_tick),
            self.assertRaises(ExceptionGroup) as raised,
        ):
            await self.run_fixture("RESOURCE_BUSY")
        self.assertIn("partial sample", str(raised.exception.exceptions[0]))
        self.assertEqual(attempts, [0])
        self.assertTrue((self.output / "metrics.jsonl").read_bytes().endswith(b"\n{"))
        self.assertFalse((self.output / "result.json").exists())

    async def test_background_write_error_fails_interval(self):
        publish = runner.publish

        def fail_progress(path, value):
            if path.name == "progress.json":
                raise OSError("progress write failed")
            publish(path, value)

        with (
            patch.object(runner, "publish", fail_progress),
            self.assertRaises(ExceptionGroup) as raised,
        ):
            await self.run_fixture("RESOURCE_BUSY")
        self.assertIn("progress write failed", str(raised.exception.exceptions[0]))
        self.assertEqual(json.loads((self.output / "state.json").read_text())["phase"], "failed")
        self.assertFalse((self.output / "result.json").exists())

    async def test_busy_status_preserves_offers_independent_samples_and_workload_errors(
        self,
    ):
        append = runner.Journal.append
        cutoff = None
        delayed = None

        async def delay_one_admission(journal, row, *following):
            nonlocal cutoff, delayed
            await append(journal, row, *following)
            row = following[-1] if following else row
            if row.get("event") == "interval":
                cutoff = row["started_monotonic_s"] + row["duration_s"]
            elif row.get("event") == "admitted" and delayed is None:
                delayed = row["identity"]
                loop = asyncio.get_running_loop()
                while loop.time() < cutoff:
                    await asyncio.sleep(cutoff - loop.time())

        with patch.object(runner.Journal, "append", delay_one_admission):
            result = await self.run_fixture("RESOURCE_BUSY")
        journal = list(records(self.output / "requests.jsonl"))
        self.assertEqual(journal[-1]["event"], "drained")
        offered = [r["identity"] for r in journal if r["event"] == "offered"]
        self.assertEqual(len(set(offered)), journal[0]["planned"])
        admitted = [r["identity"] for r in journal if r["event"] == "admitted"]
        expired = [
            r["identity"]
            for r in journal
            if r["event"] == "not_dispatched" and r["reason"] == "admission_expired"
        ]
        outcomes = [r for r in journal if r["event"] == "outcome"]
        completed = [r["identity"] for r in outcomes]
        self.assertIn(delayed, expired)
        self.assertTrue(outcomes)
        self.assertCountEqual(admitted, completed + expired)
        self.assertCountEqual([c.args[2] for c in self.execute.await_args_list], completed)
        for row in outcomes:
            self.assertEqual(row["outcome"], {"status": "error", "code": "RESOURCE_BUSY"})
        ticks = {r["number"]: r for r in records(self.output / "metrics.jsonl")}
        busy = ticks[0]
        self.assertEqual(busy["status_error"]["code"], "RESOURCE_BUSY")
        self.assertLessEqual(
            busy["status_error"]["observed_monotonic_s"], busy["observed_monotonic_s"]
        )
        self.assertIsNone(busy["resources"])
        self.assertIsNone(busy["status_storage_seq"])
        self.assertEqual(busy["events"]["high"], 7)
        self.assertGreater(busy["daemon"]["VmHWM"], 0)
        self.assertGreater(busy["lookup"]["Pss"], 0)
        self.assertEqual(busy["backlog"]["queued"], 2)
        self.assertEqual(
            ticks[1]["resources"]["measurement"]["daemon_group"]["rss_bytes"],
            80 * 2**20,
        )
        assessment = result["assessment"]
        self.assertFalse(assessment["interval_thresholds_pass"])
        self.assertIn("resource sample coverage", assessment["gaps"])
        self.assertIn("queue and index sample coverage", assessment["gaps"])
        self.assertIn("original_write errors", assessment["gaps"])
        self.assertEqual(assessment["kernel_samples"], 2)
        self.assertEqual(assessment["resource_samples"], 1)
        self.assertEqual(assessment["backlog_samples"], 2)
        self.assertEqual(assessment["queue_high_water"]["queued"], 2)

    async def test_missing_procfs_sample_preserves_outcomes_but_fails_coverage(self):
        result = await self.run_fixture(UNAVAILABLE)
        rows = list(records(self.output / "requests.jsonl"))
        self.assertEqual(rows[-1]["event"], "drained")
        self.assertEqual(sum(r["event"] == "offered" for r in rows), rows[0]["planned"])
        sample = next(r for r in records(self.output / "metrics.jsonl") if r["number"] == 0)
        self.assertEqual(sample["status_error"]["code"], UNAVAILABLE["error"])
        self.assertEqual(sample["resources"]["measurement"], UNAVAILABLE)
        self.assertTrue(sample["resources"]["cgroup"]["enforced"])
        self.assertEqual(sample["events"]["high"], 7)
        assessment = result["assessment"]
        self.assertFalse(assessment["interval_thresholds_pass"])
        self.assertIn("resource sample coverage", assessment["gaps"])
        self.assertNotIn("queue and index sample coverage", assessment["gaps"])
        self.assertEqual(assessment["kernel_samples"], 2)
        self.assertEqual(assessment["resource_samples"], 1)
        self.assertEqual(assessment["backlog_samples"], 2)

    async def test_missing_procfs_sample_still_rejects_older_index_sequence(self):
        await self.run_fixture(UNAVAILABLE)
        sample = next(r for r in records(self.output / "metrics.jsonl") if r["number"] == 0)
        sample["status_storage_seq"] = sample["backlog"]["storage_seq"] + 1
        result = runner.assess(
            dict(complete=True, kinds={}), [sample], 1, 512, 640,
            dict(started_monotonic_s=sample["observed_monotonic_s"]),
        )
        self.assertIn("queue and index sample coverage", result["gaps"])
        self.assertEqual(result["backlog_samples"], 0)

    async def test_partial_procfs_result_still_fails(self):
        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture(dict(UNAVAILABLE, daemon_group={"rss_bytes": 0}))
        self.assertIn("incomplete", str(raised.exception.exceptions[0]))

    async def test_missing_procfs_preflight_still_refuses_admission(self):
        with self.assertRaisesRegex(ValueError, "incomplete"):
            await self.run_fixture(UNAVAILABLE, tick=-1)
        self.execute.assert_not_awaited()

    async def test_missing_procfs_sample_still_checks_kernel_oom(self):
        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture(UNAVAILABLE, oom=1)
        self.assertIn("native peak or OOM", str(raised.exception.exceptions[0]))

    async def test_status_timeout_during_drain_keeps_outstanding_outcomes(self):
        async def finish_after_interval(*args):
            await asyncio.sleep(2.5)
            return {"status": "success"}

        self.execute.side_effect = finish_after_interval
        result = await self.run_fixture(runner.TransportError("greeting", TimeoutError()), tick=2)
        rows = list(records(self.output / "requests.jsonl"))
        self.assertEqual(rows[-1]["event"], "drained")
        admitted = [r["identity"] for r in rows if r["event"] == "admitted"]
        outcomes = [r for r in rows if r["event"] == "outcome"]
        completed = [r["identity"] for r in outcomes]
        expired = [
            r["identity"] for r in rows
            if r["event"] == "not_dispatched" and r["reason"] == "admission_expired"
        ]
        self.assertCountEqual(admitted, completed + expired)
        self.assertCountEqual(completed, [c.args[2] for c in self.execute.await_args_list])
        self.assertTrue(any(not r["within_interval"] for r in outcomes))
        self.assertNotIn("resource sample coverage", result["assessment"]["gaps"])
        self.assertNotIn("queue and index sample coverage", result["assessment"]["gaps"])
        sample = next(r for r in records(self.output / "metrics.jsonl") if r["number"] == 2)
        self.assertEqual(sample["status_error"]["code"], "TimeoutError")
        self.assertEqual(sample["status_error"]["phase"], "greeting")
        self.assertIsNone(sample["resources"])
        self.assertIn("oom_kill", sample["events"])

    async def test_timeout_before_admission_still_refuses_the_interval(self):
        with self.assertRaises(runner.TransportError):
            await self.run_fixture(runner.TransportError("greeting", TimeoutError()), tick=-1)
        self.execute.assert_not_awaited()

    async def test_status_timeout_inside_interval_remains_a_coverage_gap(self):
        result = await self.run_fixture(runner.TransportError("response", TimeoutError()))
        samples = {r["number"]: r for r in records(self.output / "metrics.jsonl")}
        preflight, first, second = samples[-1], samples[0], samples[1]
        self.assertIsNone(preflight["sample_timing"]["slot_wait_s"])
        for sample in (first, second):
            timing = sample["sample_timing"]
            self.assertGreaterEqual(timing["slot_wait_s"], 0)
            phases = [
                timing["status_started"], timing["index_started"],
                timing["local_started"], sample["observed_monotonic_s"],
            ]
            self.assertEqual(phases, sorted(phases))
        failure = first["status_error"]["observed_monotonic_s"]
        self.assertLessEqual(first["sample_timing"]["status_started"], failure)
        self.assertLessEqual(failure, first["sample_timing"]["index_started"])
        assessment = result["assessment"]
        self.assertFalse(assessment["interval_thresholds_pass"])
        self.assertIn("resource sample coverage", assessment["gaps"])
        self.assertIn("queue and index sample coverage", assessment["gaps"])

    async def test_status_timeout_still_checks_kernel_oom(self):
        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture(runner.TransportError("response", TimeoutError()), oom=1)
        self.assertEqual([str(e) for e in raised.exception.exceptions], ["native peak or OOM"])

    async def test_status_disconnect_after_preflight_still_fails(self):
        error = runner.TransportError("response", EOFError())
        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture(error)
        self.assertIn(error, raised.exception.exceptions)

    async def test_opt_in_sync_failure_is_recorded_without_losing_offers(self):
        plan = json.loads(self.plan.read_text())
        plan["concurrent_index"] = True
        self.plan.write_text(json.dumps(plan))
        result = await self.run_fixture("RESOURCE_BUSY")
        assessment = result["assessment"]
        self.assertIn("index build overlapping a confirmed write", assessment["gaps"])
        self.assertFalse(assessment["interval_thresholds_pass"])
        observation = assessment["concurrent_index"]["observation"]
        self.assertIn("already exists", observation["error"]["message"])
        admission = json.loads((self.output / "admission.json").read_text())
        self.assertIn("index_sync.py", admission["source_sha256"])
        offers = {
            r["identity"] for r in records(self.output / "requests.jsonl") if r["event"] == "offered"
        }
        self.assertEqual(len(offers), admission["planned"])

    async def test_busy_preflight_still_refuses_an_unadmitted_interval(self):
        with self.assertRaisesRegex(OperationError, "RESOURCE_BUSY"):
            await self.run_fixture("RESOURCE_BUSY", tick=-1)
        self.execute.assert_not_awaited()

    async def test_outside_transcript_root_stops_before_first_offer(self):
        self.read_roots = [self.output.parent / "native-workload-sibling" / "transcripts"]
        with self.assertRaisesRegex(ValueError, "access.read_roots"):
            await self.run_fixture("RESOURCE_BUSY")
        self.execute.assert_not_awaited()
        self.assertEqual(list(records(self.output / "requests.jsonl")), [])
        self.assertEqual(json.loads((self.output / "state.json").read_text())["phase"], "failed")

    def test_transcript_roots_follow_daemon_directory_links(self):
        transcripts = self.output / "transcripts"
        transcripts.mkdir(parents=True)
        alias = self.root / "inputs"
        alias.symlink_to(self.output)
        missing = self.root / "absent" / ".."
        runner.check_transcript_directory(self.pid, transcripts, [missing, alias])
        with self.assertRaisesRegex(ValueError, "access.read_roots"):
            runner.check_transcript_directory(self.pid, transcripts, [missing, self.data])

    async def test_refuses_low_data_volume_before_opening_output(self):
        def available(path):
            return (1 if path.name == "search" else 32) * 1024**3

        with self.assertRaisesRegex(ValueError, "free reserve"):
            await self.run_fixture("RESOURCE_BUSY", available=available)
        self.assertFalse(self.output.exists())
        self.execute.assert_not_awaited()

    async def test_output_reserve_sample_does_not_block_clients_and_records_low_space(self):
        event_loop = threading.get_ident()
        probes = []

        def available(path):
            if path == self.output:
                probes.append((threading.get_ident(), time.monotonic()))
                if len(probes) == 2:
                    return 1024**3
            return 32 * 1024**3

        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture("RESOURCE_BUSY", available=available)
        self.assertIn("free reserve", str(raised.exception.exceptions[0]))
        self.assertEqual(len(probes), 2)
        self.assertNotIn(event_loop, [thread for thread, _ in probes])
        row = list(records(self.output / "metrics.jsonl"))[-1]
        self.assertEqual(row["filesystem_free_bytes"], 1024**3)
        self.assertGreaterEqual(row["observed_monotonic_s"], probes[-1][1])

    async def test_busy_status_still_stops_on_low_authority_volume(self):
        checks = 0

        def available(path):
            nonlocal checks
            if path.name == "kv":
                checks += 1
                if checks == 3:
                    return 1024**3
            return 32 * 1024**3

        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture("RESOURCE_BUSY", available=available)
        self.assertIn("free reserve", str(raised.exception.exceptions[0]))
        row = list(records(self.output / "metrics.jsonl"))[-1]
        self.assertEqual(row["status_error"]["code"], "RESOURCE_BUSY")
        self.assertEqual(row["filesystem_free_bytes"], 32 * 1024**3)
        self.assertEqual(row["storage_free_bytes"][str(self.data / "authority/kv")], 1024**3)

    def test_absolute_symlink_uses_daemon_namespace(self):
        alias = self.root / "storage"
        alias.symlink_to("/inside")
        (self.root / "inside").mkdir()
        (self.root / "inside" / "nested").symlink_to("../other")
        self.assertEqual(
            runner.daemon_path(self.root, Path("/storage/nested/kv")), Path("/other/kv")
        )

    def test_reserve_only_on_writable_storage_mounts(self):
        authority = self.data / "authority/kv"
        search = self.data / "search"
        table = search / "memory_lexical_v1.lance"
        nested = table / "_indices" / "index with spaces"
        mounts = b"".join(
            b"1 1 0:1 / " + str(path).encode().replace(b" ", rb"\040")
            + b" " + mode + b" - tmpfs none rw\n"
            for path, mode in [
                (nested, b"rw"), (table / "data", b"ro"), (search / "scratch", b"rw"),
                (table / "scratch", b"rw"), (authority / "backup", b"rw"),
                (authority / "wal", b"rw"), (self.data / "search-backup", b"rw"),
            ]
        )
        with (
            patch.object(Path, "read_bytes", return_value=mounts),
            patch.object(runner.shutil, "disk_usage", return_value=SimpleNamespace(free=7)),
        ):
            values = runner.storage_free_bytes(self.pid, self.data)
        self.assertEqual(set(values), {str(p) for p in (authority.parent, authority, authority / "wal", search, nested)})

    def test_admission_checks_unmounted_writable_subdirectories_for_independent_quotas(self):
        vlog = self.data / "authority/kv/vlog"
        index = self.data / ("search/memory_vector_" + "a" * 64 + ".lance") / "_indices"
        vlog.mkdir()
        index.mkdir(parents=True)
        def available(path):
            if Path(path).samefile(self.data / "authority"):
                return 3
            return 7 if Path(path).samefile(vlog) else 123
        with patch.object(runner, "available_bytes", side_effect=available) as probe:
            capacity = runner.storage_free_bytes(self.pid, self.data, admission=True)
            self.assertEqual(capacity[str(self.data / "authority")], 3)
            self.assertEqual(capacity[str(vlog)], 7)
            self.assertIn(str(index), capacity)
            probe.reset_mock()
            runner.storage_free_bytes(self.pid, self.data)
            probe.assert_not_called()

    def test_missing_search_uses_data_volume_until_it_exists(self):
        (self.data / "search").rmdir()
        with patch.object(runner.shutil, "disk_usage", return_value=SimpleNamespace(free=7)):
            values = runner.storage_free_bytes(self.pid, self.data)
        self.assertEqual(set(values), {str(self.data), str(self.data / "authority"), str(self.data / "authority/kv")})

    async def test_other_status_failure_remains_fatal(self):
        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture("READ_DENIED")
        self.assertEqual([e.code for e in raised.exception.exceptions], ["READ_DENIED"])

    async def test_busy_status_still_checks_kernel_oom(self):
        with self.assertRaises(ExceptionGroup) as raised:
            await self.run_fixture("RESOURCE_BUSY", oom=1)
        self.assertEqual([str(e) for e in raised.exception.exceptions], ["native peak or OOM"])
        self.assertEqual(list(records(self.output / "metrics.jsonl"))[-1]["events"]["oom_kill"], 1)
