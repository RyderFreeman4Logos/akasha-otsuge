import asyncio
import hashlib
import json
from itertools import chain, repeat
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import AsyncMock, Mock, patch

from scripts.native_workload.index_sync import completed_writes, observe
from scripts.native_workload.ipc import ProtocolError, TransportError
from scripts.native_workload.operations import OperationError


class ConcurrentIndex(unittest.IsolatedAsyncioTestCase):
    async def test_intent_waits_for_disk_without_blocking_or_submitting_late(self):
        loop = asyncio.get_running_loop()
        for cancel in (False, True):
            with self.subTest(cancel=cancel), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                entered, release = asyncio.Event(), threading.Event()
                ops = Mock(job_timeout_s=2, request=AsyncMock(side_effect=[
                    OperationError("JOB_NOT_FOUND"),
                    dict(generation="lex", lexical_watermark=3, build_epoch=6, queue={"storage_seq": 8}),
                ]))

                def blocked(path, value):
                    if path.name == "concurrent-index-intent.json":
                        loop.call_soon_threadsafe(entered.set)
                        if not release.wait(2):
                            raise RuntimeError("blocked the event loop")
                    path.write_text(json.dumps(value))

                with patch("scripts.native_workload.index_sync.publish", blocked), \
                     patch("scripts.native_workload.index_sync.time") as clock:
                    start = time.monotonic()
                    clock.monotonic.return_value = start + 2
                    task = asyncio.create_task(observe(ops, "mixed", root, start, 4, Mock()))
                    try:
                        await asyncio.wait_for(entered.wait(), timeout=3)
                        if cancel:
                            task.cancel()
                            await asyncio.sleep(0)
                            task.cancel()
                            await asyncio.sleep(0)
                        self.assertFalse(task.done())
                        self.assertEqual(ops.request.await_count, 2)
                        clock.monotonic.return_value = start + 4
                    finally:
                        release.set()
                    if cancel:
                        with self.assertRaises(asyncio.CancelledError):
                            await task
                    else:
                        self.assertEqual((await task)["error"]["type"], "TimeoutError")
                    self.assertTrue((root / "concurrent-index-intent.json").exists())
                    self.assertEqual(ops.request.await_count, 2)

    async def run_sync(
        self, *, physical=True, terminal_attempt=1, final_epoch=8, lost_submit=False,
        missed_reads=False,
    ):
        key = "mixed/concurrent-index-sync"
        job = {"id": key, "retrieval_plan": {"kind": "sync"}, "retrieval_target_seq": 8}
        running = dict(job, state="running", attempt=1, started_at_ms=100)
        complete = dict(running, state="succeeded", attempt=terminal_attempt)
        snapshot = {"build_epoch": 7 if physical else 6, "building": physical}
        submit = [TransportError("response", EOFError())] if lost_submit else []
        ops = Mock(job_timeout_s=2)
        ops.request = AsyncMock(
            side_effect=[
                OperationError("JOB_NOT_FOUND"),
                {
                    "generation": "lex",
                    "lexical_watermark": 3,
                    "build_epoch": 6,
                    "queue": {"storage_seq": 8},
                },
                *submit,
                dict(job, state="queued"),
                *([OperationError("RESOURCE_BUSY")] if missed_reads else []),
                running,
                *([TransportError("response", TimeoutError())] if missed_reads else []),
                snapshot,
                running,
                snapshot,
                complete,
                {
                    "generation": "lex",
                    "lexical_watermark": 8,
                    "build_epoch": final_epoch,
                    "building": False,
                },
            ]
        )
        start = time.monotonic() - 2.01
        failed_last_probe = None
        if missed_reads:
            reply = ops.request

            async def miss_last_probe(command, request_id):
                nonlocal failed_last_probe
                if request_id == key + "/build/2":
                    failed_last_probe = time.monotonic() - start
                    raise TransportError("response", TimeoutError())
                return await reply(command, request_id)

            ops.request = AsyncMock(side_effect=miss_last_probe)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            observed = await observe(
                ops, "mixed", root, start, 4, Mock()
            )
            terminal = (root / "concurrent-index-terminal.json").read_bytes()
            self.assertEqual(json.loads(terminal), complete)
            self.assertEqual(
                observed["terminal_sha256"], hashlib.sha256(terminal).hexdigest()
            )
        ids = [call.args[1] for call in ops.request.await_args_list]
        self.assertEqual(len(set(ids)), len(ids))
        self.assertEqual(ids.count(key + "/submit"), 1)
        if missed_reads:
            self.assertIsNotNone(failed_last_probe)
            self.assertGreater(observed["last_build_sample"]["sent_s"], failed_last_probe)
            writes = completed_writes(observed, [{
                "event": "outcome", "kind": "correction", "identity": "inside",
                "outcome": {"status": "success"}, "within_interval": True,
                "dispatch_s": failed_last_probe, "finished_s": failed_last_probe,
            }])
            self.assertEqual(writes["counts"]["correction"], 1)
        return observed

    async def test_transient_read_failures_preserve_native_witness(self):
        observed = await self.run_sync(missed_reads=True)
        self.assertNotIn("error", observed)
        self.assertEqual(observed["read_misses"], {
            "job_show": {"RESOURCE_BUSY": 1},
            "index_status": {"response: TimeoutError": 2},
        })
        self.assertEqual(observed["terminal_state"], "succeeded")
        self.assertEqual(observed["first_build_sample"]["epoch"], 7)
        self.assertEqual(observed["last_build_sample"]["epoch"], 7)

    async def test_unobservable_build_does_not_succeed_or_resubmit(self):
        key = "mixed/concurrent-index-sync"
        for failure, expected in (
            (OperationError("RESOURCE_BUSY"), "TimeoutError"),
            (TransportError("response", ProtocolError()), "TransportError"),
        ):
            with self.subTest(expected=expected), tempfile.TemporaryDirectory() as directory:
                ops = Mock(job_timeout_s=0.08)
                ops.request = AsyncMock(side_effect=chain([
                    OperationError("JOB_NOT_FOUND"),
                    {"generation": "lex", "lexical_watermark": 3, "build_epoch": 6,
                     "queue": {"storage_seq": 8}},
                    {"id": key, "retrieval_plan": {"kind": "sync"}, "retrieval_target_seq": 8,
                     "state": "running", "attempt": 1, "started_at_ms": 100},
                ], repeat(failure)))
                result = await observe(
                    ops, "mixed", Path(directory), time.monotonic() - 0.5, 1, Mock()
                )
                self.assertEqual(result["error"]["type"], expected)
                calls = [call.args[0]["op"] for call in ops.request.await_args_list]
                self.assertEqual(calls.count("retrieval_run"), 1)
                if expected == "TransportError":
                    self.assertEqual(len(calls), 4)
                self.assertIsNone(result["first_build_sample"])
                self.assertNotIn("terminal_state", result)

    async def test_write_falls_within_one_native_build_after_lost_submit_reply(self):
        observed = await self.run_sync(lost_submit=True)
        self.assertNotIn("error", observed)
        self.assertIn("submit_transport_error", observed)
        self.assertEqual(observed["attempt"], [1, 100])
        begin = observed["first_build_sample"]["received_s"]
        end = observed["last_build_sample"]["sent_s"]
        self.assertLess(begin, end)
        valid = {
            "event": "outcome",
            "kind": "correction",
            "outcome": {"status": "success"},
            "within_interval": True,
            "dispatch_s": begin,
            "finished_s": end,
            "identity": "update",
        }
        outcomes = [
            valid,
            dict(valid, dispatch_s=begin - 0.01),
            dict(valid, finished_s=end + 0.01),
            dict(valid, outcome={"status": "conflict"}),
            dict(valid, kind="current"),
            dict(valid, within_interval=False),
        ]
        writes = completed_writes(observed, outcomes)
        self.assertEqual(writes["counts"], {"original_write": 0, "correction": 1})
        self.assertEqual(writes["first_request_by_kind"], {"correction": "update"})
        observed["last_build_sample"] = None
        self.assertFalse(any(completed_writes(observed, outcomes)["counts"].values()))

    async def test_running_without_a_physical_build_gives_no_witness(self):
        observed = await self.run_sync(physical=False)
        self.assertNotIn("error", observed)
        self.assertIsNone(observed["first_build_sample"])
        self.assertFalse(any(completed_writes(observed, [])["counts"].values()))

    async def test_another_attempt_or_build_cannot_supply_the_witness(self):
        for kwargs, error in [
            ({"terminal_attempt": 2}, "multiple index attempts"),
            ({"final_epoch": 10}, "one completed native build"),
        ]:
            with self.subTest(**kwargs):
                observed = await self.run_sync(**kwargs)
                self.assertIn(error, observed["error"]["message"])
                self.assertFalse(any(completed_writes(observed, [])["counts"].values()))

    async def test_existing_job_is_preserved(self):
        ops = Mock(request=AsyncMock(return_value={"id": "used"}))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            result = await observe(ops, "mixed", root, time.monotonic() - 1, 1, Mock())
            self.assertIn("already exists", result["error"]["message"])
            self.assertFalse((root / "concurrent-index-intent.json").exists())
        self.assertEqual(ops.request.await_count, 1)
