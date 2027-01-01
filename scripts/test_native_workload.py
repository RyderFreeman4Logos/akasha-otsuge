import asyncio
import hashlib
import json
import os
import stat
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import AsyncMock, Mock, patch

from scripts.native_workload import __main__ as runner
from scripts.native_workload.ipc import ProtocolError, TransportError
from scripts.native_workload.journal import Journal, records
from scripts.native_workload.operations import NativeOperations, OperationError
from scripts.native_workload.schedule import run_schedule, summarize


class TranscriptDurability(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        from scripts.native_workload.operations_by_role import NativeWorkload

        root = self.enterContext(tempfile.TemporaryDirectory())
        plan = {key: [{}] for key in ("current", "lexical", "hybrid_vector", "scoped_history")}
        plan["corrections"] = [dict(id=str(n)) for n in range(4)]
        self.events = []
        self.fail_sync = None
        sync = os.fsync

        def record(fd):
            kind = "directory" if stat.S_ISDIR(os.fstat(fd).st_mode) else "file"
            self.events.append(kind)
            if self.fail_sync == kind:
                raise OSError("sync failed")
            sync(fd)

        async def send(path, binding, identity):
            self.events.append("send")
            return identity

        self.work = NativeWorkload(root, "fixture", plan, Mock(original_write=send), AsyncMock())
        self.enterContext(patch.object(os, "fsync", record))

    async def test_syncs_each_file_and_only_new_directory_entries_before_dispatch(self):
        await self.work.original(4, 3, "first")
        await self.work.original(4, 4, "next")
        await self.work.original(5, 1, "other")
        self.assertEqual(self.events, [
            "file", "directory", "send", "file", "send", "file", "directory", "send",
        ])
        lines = (self.work.transcripts / "client-004.jsonl").read_bytes().splitlines()
        self.assertEqual([json.loads(line)["event"]["event_id"] for line in lines],
                         ["original-3", "original-4"])

    async def test_cancellation_waits_for_transcript_sync_and_never_submits(self):
        started, release = asyncio.Event(), threading.Event()
        loop = asyncio.get_running_loop()
        sync = os.fsync

        def blocked(fd):
            loop.call_soon_threadsafe(started.set)
            self.assertTrue(release.wait(5))
            sync(fd)

        with patch.object(os, "fsync", blocked):
            task = asyncio.create_task(self.work.original(0, 0, "cancelled"))
            try:
                await asyncio.wait_for(started.wait(), 5)
                for _ in range(2):
                    task.cancel()
                    await asyncio.sleep(0)
                self.assertFalse(task.done())
            finally:
                release.set()
                with self.assertRaises(asyncio.CancelledError):
                    await asyncio.wait_for(task, 5)
        self.assertEqual(self.events, ["file", "directory"])

    async def test_failed_first_sync_never_authorizes_reuse(self):
        for client, failure in enumerate(["file", "directory"]):
            self.fail_sync = failure
            with self.assertRaisesRegex(OSError, "sync failed"):
                await self.work.original(client, 1, "failed")
            path = self.work.transcripts / f"client-{client:03d}.jsonl"
            before = path.read_bytes()
            self.fail_sync = None
            with self.assertRaises(FileExistsError):
                await self.work.original(client, 2, "later")
            self.assertEqual(path.read_bytes(), before)
        self.assertNotIn("send", self.events)

    async def test_failed_append_sync_cannot_dispatch_or_hide_a_changed_length(self):
        await self.work.original(0, 1, "first")
        self.fail_sync = "file"
        with self.assertRaisesRegex(OSError, "sync failed"):
            await self.work.original(0, 2, "unconfirmed")
        self.fail_sync = None
        with self.assertRaisesRegex(OperationError, "CAPTURE_INPUT_CHANGED"):
            await self.work.original(0, 3, "next")
        self.assertEqual(self.events, ["file", "directory", "send", "file"])

    async def test_lost_replaced_or_modified_transcript_stops_before_append(self):
        await self.work.original(0, 1, "first")
        path = self.work.transcripts / "client-000.jsonl"
        saved = path.rename(path.with_suffix(".saved"))
        with self.assertRaises(FileNotFoundError):
            await self.work.original(0, 2, "lost")
        path.symlink_to(saved)
        with self.assertRaises(OSError):
            await self.work.original(0, 3, "symlink")
        path.unlink()
        path.write_bytes(saved.read_bytes())
        with self.assertRaises(OperationError):
            await self.work.original(0, 4, "replaced")
        self.assertEqual(path.read_bytes(), saved.read_bytes())
        saved.replace(path)
        path.write_bytes(b"truncated")
        with self.assertRaises(OperationError):
            await self.work.original(0, 5, "modified")
        self.assertEqual(path.read_bytes(), b"truncated")
        self.assertEqual(self.events, ["file", "directory", "send"])


class SearchRules(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.scope = dict(user="owner", project="alpha", branch_or_version="main", session="one")
        self.parent = dict(self.scope, branch_or_version=None, session=None)
        self.global_scope = dict(self.parent, project=None)
        self.expected = dict(
            mode="keyword",
            query="offline",
            scope=self.scope,
            top_k=20,
            required_refs=[["fact", 2]],
            excluded_ids=["blocked"],
            expected_rules=[
                dict(id="global", revision=4, scope=self.global_scope),
                dict(id="project", revision=6, scope=self.parent),
                dict(id="local", revision=8, scope=self.scope),
            ],
        )

    def item(self, key, seq, scope, kind="preference", authority="human_confirmed"):
        return dict(
            memory=dict(
                revision=dict(key=dict(id=key), commit_seq=seq),
                record=dict(draft=dict(scope=scope, kind=kind), authority=authority),
            )
        )

    async def search(self, *, oracle=None, rules=None, hits=None):
        expected = self.expected if oracle is None else oracle
        if rules is None:
            rules = [
                self.item(r["id"], r["revision"], r["scope"])
                for r in self.expected["expected_rules"]
            ]
        if hits is None:
            hits = [self.item("fact", 2, self.scope, "fact")]
        output = dict(
            mode=expected["mode"],
            query="offline",
            scope=self.scope,
            items=hits,
            rules=rules,
            coverage=dict(complete=True, gaps=[]),
        )
        ops = NativeOperations("unused")
        ops.job = AsyncMock(
            return_value=dict(
                accepted_at_ms=100, started_at_ms=145, attempt=2,
                result=dict(receipt_id="receipt", output=json.dumps(output)),
            )
        )
        return await ops.search(expected, "job")

    async def test_admitted_rules_and_exact_scored_scope(self):
        for mode in ["keyword", "hybrid"]:
            result = await self.search(oracle=dict(self.expected, mode=mode))
            self.assertEqual(
                (result["accepted_at_ms"], result["started_at_ms"], result["attempt"]),
                (100, 145, 2),
            )
            self.assertEqual(
                result["refs"], [("fact", 2), ("global", 4), ("local", 8), ("project", 6)]
            )
        with self.assertRaisesRegex(OperationError, "SEARCH_REQUIRED_HIT_MISSING"):
            await self.search(oracle=dict(self.expected, required_refs=[["local", 8]]))
        with self.assertRaisesRegex(OperationError, "SEARCH_REQUIRED_RULE_MISSING"):
            await self.search(rules=[])
        with self.assertRaisesRegex(OperationError, "SEARCH_AUTHORITY_OR_SCOPE_MISMATCH"):
            await self.search(hits=[self.item("fact", 2, self.parent, "fact")])

    async def test_rule_witnesses_reject_extra_wrong_or_duplicate_results(self):
        real = [
            self.item(r["id"], r["revision"], r["scope"]) for r in self.expected["expected_rules"]
        ]
        for bad in [
            self.item("unknown", 9, self.global_scope),
            self.item("unknown", 9, self.scope),
            self.item("blocked", 4, self.global_scope),
            self.item("fact", 2, self.scope),
            self.item("global", 4, self.global_scope),
            self.item("global", 5, self.global_scope),
        ]:
            with (
                self.subTest(bad=bad),
                self.assertRaisesRegex(OperationError, "SEARCH_AUTHORITY_OR_SCOPE_MISMATCH"),
            ):
                await self.search(rules=[*real, bad])
        for bad in [
            self.item("global", 5, self.global_scope),
            self.item("global", 4, self.parent),
            self.item("global", 4, dict(self.parent, project="beta")),
            self.item("global", 4, self.global_scope, "fact"),
            self.item("global", 4, self.global_scope, authority="candidate"),
        ]:
            with (
                self.subTest(bad=bad),
                self.assertRaisesRegex(OperationError, "SEARCH_AUTHORITY_OR_SCOPE_MISMATCH"),
            ):
                await self.search(rules=[bad, *real[1:]])
        for bad_hit in [self.item("fact", 3, self.scope), self.item("blocked", 1, self.scope)]:
            with (
                self.subTest(bad_hit=bad_hit),
                self.assertRaisesRegex(OperationError, "SEARCH_AUTHORITY_OR_SCOPE_MISMATCH"),
            ):
                await self.search(hits=[self.item("fact", 2, self.scope), bad_hit])

    async def test_rule_oracle_cannot_admit_a_sibling_or_excluded_id(self):
        rule = self.expected["expected_rules"][0]
        for scope in [
            dict(self.parent, user="other"),
            dict(self.parent, project="beta"),
            dict(self.scope, session="two"),
            dict(self.scope, branch_or_version="next"),
            dict(self.scope, project=None),
        ]:
            with (
                self.subTest(scope=scope),
                self.assertRaisesRegex(ValueError, "invalid search rule oracle"),
            ):
                await self.search(
                    oracle=dict(self.expected, expected_rules=[dict(rule, scope=scope)])
                )
        for invalid in [[dict(rule, id="blocked")], [rule, rule]]:
            with (
                self.subTest(invalid=invalid),
                self.assertRaisesRegex(ValueError, "invalid search rule oracle"),
            ):
                await self.search(oracle=dict(self.expected, expected_rules=invalid))

    async def test_legacy_query_keeps_pinned_same_scope_rule(self):
        legacy = self.expected.copy()
        del legacy["expected_rules"]
        self.assertEqual((await self.search(oracle=legacy, rules=[]))["refs"], [("fact", 2)])
        local = self.item("local", 8, self.scope)
        legacy["required_refs"] = [["fact", 2], ["local", 8]]
        self.assertEqual(
            (await self.search(oracle=legacy, rules=[local]))["refs"], [("fact", 2), ("local", 8)]
        )
        for unexpected in [
            self.item("unknown", 4, self.scope),
            self.item("local", 8, self.global_scope),
        ]:
            with (
                self.subTest(unexpected=unexpected),
                self.assertRaisesRegex(OperationError, "SEARCH_AUTHORITY_OR_SCOPE_MISMATCH"),
            ):
                await self.search(oracle=legacy, rules=[unexpected])


class ScopedHistory(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.ops = NativeOperations("unused")
        scope = {"user": "owner", "project": "history"}
        draft = {"scope": scope, "claim": "verified"}
        claim_sha = hashlib.sha256(b"verified").hexdigest()
        self.items = [
            {
                "memory": {
                    "revision": {"key": {"id": str(n)}, "commit_seq": 17},
                    "record": {"draft": draft},
                }
            }
            for n in range(100)
        ]
        self.expected = {
            "scope": scope,
            "at": 20,
            "members": {
                str(n): {"id": str(n), "revision": 17, "scope": scope, "claim_sha256": claim_sha}
                for n in range(100)
            },
        }

    def page(self, items, after=None, examined=32):
        cursor = {"query_sha256": "q", "after": str(after)} if after is not None else None
        return {
            "read_seq": 20,
            "retrieval_mode": "historical_state",
            "data": {"items": items, "next": cursor, "examined": examined},
        }

    async def test_sparse_snapshot_consumes_every_page_to_the_terminal_cursor(self):
        pages = [self.page([], 0)]
        pages += [self.page([item], n) for n, item in enumerate(self.items, 1)]
        pages.append(self.page([]))
        self.ops.request = AsyncMock(side_effect=pages)
        result = await self.ops.scoped_history(self.expected, "history")
        self.assertEqual(
            result, {"read_seq": 20, "members": 100, "page_lengths": [0] + [1] * 100 + [0]}
        )
        cursor = None
        self.assertEqual(self.ops.request.await_count, len(pages))
        for n, (page, call) in enumerate(zip(pages, self.ops.request.await_args_list)):
            self.assertEqual(
                call.args,
                (
                    {
                        "op": "state_show",
                        "scope": self.expected["scope"],
                        "at": 20,
                        "cursor": cursor,
                    },
                    f"history/page/{n}",
                ),
            )
            cursor = page["data"]["next"]

    async def test_sparse_pages_still_fail_closed(self):
        first = self.page([], 0)
        for pages, code in [
            ([first, self.page([])], "HISTORY_MEMBERSHIP_MISMATCH"),
            ([first, first], "HISTORY_CURSOR_LOOP"),
            ([self.page([], examined=33)], "HISTORY_PAGE_BOUND"),
            ([self.page(self.items[:1], examined=0)], "HISTORY_PAGE_BOUND"),
            ([self.page([self.items[0], self.items[0]])], "HISTORY_MEMBERSHIP_MISMATCH"),
            ([first, dict(self.page([]), read_seq=21)], "HISTORY_SNAPSHOT_MISMATCH"),
        ]:
            with self.subTest(code=code), self.assertRaisesRegex(OperationError, code):
                self.ops.request = AsyncMock(side_effect=pages)
                await self.ops.scoped_history(self.expected, "history")

    async def test_history_honors_page_and_completion_deadlines(self):
        async def hold_greeting(reader, writer):
            await reader.read()
            writer.close()
            await writer.wait_closed()

        with tempfile.TemporaryDirectory() as directory:
            socket = Path(directory) / "history.sock"
            async with await asyncio.start_unix_server(hold_greeting, socket):
                for page_timeout, total_timeout, error in [
                    (0.05, 2, TransportError),
                    (2, 0.05, OperationError),
                ]:
                    with self.subTest(error=error), self.assertRaises(error) as raised:
                        ops = NativeOperations(socket, page_timeout, total_timeout)
                        await asyncio.wait_for(ops.scoped_history(self.expected, "history"), 1)
                    if error is TransportError:
                        self.assertEqual(raised.exception.cause, "TimeoutError")
                    else:
                        self.assertEqual(raised.exception.code, "HISTORY_COMPLETION_TIMEOUT")


class WorkloadBounds(unittest.IsolatedAsyncioTestCase):
    async def test_busy_client_rechecks_quarantine_after_persisting_next_offer(self):
        rows = []
        release, completed = asyncio.Event(), asyncio.Event()

        async def emit(*batch):
            rows.extend(batch)
            if batch[0]["event"] == "offered" and batch[0]["ordinal"] == 1:
                self.assertEqual(len(batch), 1)
                release.set()
                await asyncio.wait_for(completed.wait(), 2)
            if batch[0]["event"] == "outcome":
                completed.set()

        async def execute(*args):
            await asyncio.wait_for(release.wait(), 2)
            return dict(status="error", quarantine=True)

        selected = [dict(client=1, kind="original_write", period_s=0.2, offset_s=0)]
        await run_schedule("busy", 0.35, execute, emit, selected)
        self.assertEqual([r["reason"] for r in rows if r["event"] == "not_dispatched"], ["quarantined"])

    async def test_timeout_includes_pending_terminal_poll(self):
        client = NativeOperations("unused", job_timeout_s=0.1)
        calls = []

        async def request(command, _identity):
            calls.append(command["op"])
            if command["op"] == "submit":
                return {"state": "running", "id": "job"}
            await asyncio.Event().wait()

        client.request = request
        with self.assertRaises(OperationError) as raised:
            await asyncio.wait_for(client.job({"op": "submit", "idempotency_key": "job"}, "job"), 1)
        self.assertEqual(raised.exception.code, "JOB_COMPLETION_TIMEOUT")
        self.assertTrue(raised.exception.detail["effect_may_have_started"])
        self.assertEqual(calls.count("submit"), 1)

    async def test_admission_write_cannot_authorize_expired_offer(self):
        events = []

        async def emit(*rows):
            events.extend(rows)
            if rows[-1]["event"] == "admitted":
                await asyncio.sleep(0.2)

        execute = AsyncMock()
        selected = [dict(client=1, kind="original_write", period_s=1, offset_s=0)]
        await run_schedule("qualify", 0.15, execute, emit, selected)
        execute.assert_not_awaited()
        report = summarize(events, 0.15)
        self.assertTrue(report["complete"])
        self.assertEqual(report["kinds"]["original_write"]["counts"]["admission_expired"], 1)

    async def test_partial_journal_refuses_replay(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "requests.jsonl"
            journal = Journal(path)
            await journal.append({"event": "admitted"})
            journal.close()
            path.write_bytes(path.read_bytes()[:-1])
            with self.assertRaisesRegex(ValueError, "partial"):
                list(records(path))

    def test_group_peak_includes_children(self):
        report = {
            "complete": True,
            "progress_windows": [dict(start_s=0, end_s=1, successes={})],
            "kinds": {
                k: {
                    "counts": {"success_within_interval": 100},
                    "success_offered_latency_s": {"95": 0.1},
                }
                for k in runner.MINIMUMS
            },
        }
        sample = {
            "number": 0,
            "observed_monotonic_s": 0.2,
            "daemon": {"VmHWM": 60 * 2**20, "VmRSS": 50 * 2**20},
            "events": {"oom_kill": 0},
            "backlog": sample_tick(0)["backlog"],
            "status_storage_seq": 10,
            "resources": {
                "measurement": {"complete": True, "daemon_group": {"rss_bytes": 641 * 2**20}}
            },
        }
        gaps = runner.assess(report, [sample], 1, 512, 640, {"started_monotonic_s": 0})["gaps"]
        self.assertEqual(set(gaps), {"RSS maximum", "RSS p99"})
        sample["resources"]["measurement"]["complete"] = False
        with self.assertRaisesRegex(ValueError, "incomplete"):
            runner.assess(report, [sample], 1, 512, 640, {"started_monotonic_s": 0})


class AdmissionEvidence(unittest.IsolatedAsyncioTestCase):
    async def test_original_write_checks_capture_off_loop_and_rejects_replacement(self):
        loop_thread = threading.get_ident()

        def off_loop(operation):
            def checked(*args):
                self.assertNotEqual(threading.get_ident(), loop_thread)
                return operation(*args)

            return checked

        data = b"a" * 4096 + b"middle" + b"b" * 4096
        cursor = dict(
            offset=len(data),
            prefix_sha256=hashlib.sha256(data[:4096]).hexdigest(),
            tail_sha256=hashlib.sha256(data[-4096:]).hexdigest(),
        )
        checkpoint = dict(cursor=json.dumps(cursor), pending=None, loss=False)
        job = dict(result=dict(checkpoint=dict(checkpoint=checkpoint)))
        ops = NativeOperations("unused")
        ops.job = AsyncMock(return_value=job)
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "capture"

            capture = Mock(open=off_loop(path.open), stat=off_loop(path.stat))
            path.touch()
            with self.assertRaisesRegex(ValueError, "capture file is empty"):
                await ops.original_write(capture, "binding", "empty")
            ops.job.assert_not_awaited()

            path.write_bytes(data)
            self.assertIs(await ops.original_write(capture, "binding", "one"), job)

            replacement = Path(temp) / "replacement"
            replacement.write_bytes(data)

            async def replace_input(command, identity):
                replacement.replace(path)
                return job

            ops.job = replace_input
            with self.assertRaisesRegex(OperationError, "CAPTURE_INPUT_CHANGED"):
                await ops.original_write(capture, "binding", "two")

    async def test_busy_or_timed_out_poll_resumes_the_same_job_until_terminal(self):
        ops = NativeOperations("unused", job_timeout_s=2)
        command = dict(op="reconcile", idempotency_key="one")
        final = dict(id="one", state="succeeded")
        ops.request = AsyncMock(side_effect=[
            dict(id="one", state="queued"),
            OperationError("RESOURCE_BUSY"),
            TransportError("greeting", TimeoutError()),
            dict(id="one", state="running"),
            TransportError("response", TimeoutError()),
            OperationError("RESOURCE_BUSY"),
            final,
        ])

        self.assertEqual(await ops.job(command, "one"), final)
        self.assertEqual(ops.request.await_args_list[0].args, (command, "one/submit"))
        self.assertEqual(
            [call.args for call in ops.request.await_args_list[1:]],
            [(dict(op="job_show", id="one"), f"one/observe/{n}") for n in range(1, 7)],
        )

    async def test_ambiguous_submission_and_malformed_poll_are_not_retried(self):
        command = dict(op="reconcile", idempotency_key="one")
        for replies, calls, code in [
            ([TransportError("response", TimeoutError())], ["reconcile"], "TRANSPORT_RESPONSE"),
            ([dict(id="one", state="running"), TransportError("response", ProtocolError())],
             ["reconcile", "job_show"], "TRANSPORT_RESPONSE"),
            ([dict(id="one", state="running"), OperationError("READ_DENIED")],
             ["reconcile", "job_show"], "READ_DENIED"),
        ]:
            with self.subTest(calls=calls):
                ops = NativeOperations("unused")
                ops.request = AsyncMock(side_effect=replies)
                with self.assertRaises(OperationError) as raised:
                    await ops.job(command, "one")
                self.assertEqual(raised.exception.code, code)
                self.assertEqual([call.args[0]["op"] for call in ops.request.await_args_list], calls)

    async def test_busy_submission_is_returned_without_a_poll(self):
        ops = NativeOperations("unused")
        busy = OperationError("RESOURCE_BUSY")
        ops.request = AsyncMock(side_effect=busy)
        command = dict(op="reconcile", idempotency_key="one")

        with self.assertRaises(OperationError) as caught:
            await ops.job(command, "one")
        self.assertIs(caught.exception, busy)
        ops.request.assert_awaited_once_with(command, "one/submit")

    async def test_unobserved_retrieval_blocks_next_offer(self):
        from scripts.native_workload.operations_by_role import NativeWorkload

        for poll in ("timeout", "refused", "transport", "read_timeout"):
            with self.subTest(poll=poll), tempfile.TemporaryDirectory() as temp:
                events = []
                submitted = []
                ops = NativeOperations("unused", job_timeout_s=0.09)

                async def request(cmd, _request_id):
                    if cmd["op"] == "retrieval_run":
                        submitted.append(cmd["idempotency_key"])
                        return dict(id=submitted[-1], state="running")
                    if poll == "transport":
                        raise TransportError("connect", OSError())
                    if poll == "read_timeout":
                        raise TransportError("response", TimeoutError())
                    if poll == "refused":
                        raise OperationError("RESOURCE_BUSY")
                    await asyncio.Event().wait()

                ops.request = request
                expected = dict(
                    query="fact", scope={}, top_k=20, mode="keyword", required_refs=[["fact", 1]]
                )
                plan = {
                    k: [expected] for k in ("current", "lexical", "hybrid_vector", "scoped_history")
                }
                plan["corrections"] = [dict(id=str(n)) for n in range(4)]
                workload = NativeWorkload(Path(temp), "pending", plan, ops, AsyncMock())

                async def emit(*rows):
                    events.extend(rows)

                await run_schedule(
                    "pending",
                    0.32,
                    workload,
                    emit,
                    [dict(kind="lexical", client=72, period_s=0.12, offset_s=0)],
                )
                self.assertEqual(len(submitted), 1)
                outcome = next(r["outcome"] for r in events if r["event"] == "outcome")
                self.assertTrue(outcome["effect_may_have_started"])
                self.assertEqual(outcome["detail"]["job_id"], submitted[0])
                if poll == "read_timeout":
                    self.assertEqual(outcome["code"], "JOB_COMPLETION_TIMEOUT")

    def test_full_interval_rejects_double_winners_and_stalled_tail(self):
        from scripts.native_workload.schedule import clients, offers

        seconds = 1800

        def events(stall, double_winner):
            selected = clients()
            yield dict(
                event="interval",
                run_id="sim",
                clients=selected,
                duration_s=seconds,
                planned=sum(1 for c in selected for _ in offers(c, seconds)),
            )
            for c in selected:
                kind, client = c["kind"], c["client"]
                late = False
                for ordinal, due in offers(c, seconds):
                    key = f"sim/client/{client}/request/{ordinal}"
                    fields = dict(identity=key, kind=kind, client=client, ordinal=ordinal)
                    yield dict(event="offered", due_s=due, **fields)
                    if late:
                        yield dict(event="not_dispatched", identity=key, reason="client_busy")
                        continue
                    yield dict(event="admitted", **fields)
                    late = stall and kind in ("lexical", "hybrid_vector") and due >= 1560
                    finished = seconds + 0.1 if late else due + 0.01
                    outcome = dict(status="success")
                    if kind == "correction":
                        pair = (client - 92) // 2
                        outcome.update(
                            race=dict(target=str(pair), base_revision=7),
                            expected=dict(id=str(pair), revision=8 + client % 2),
                            receipt=dict(commit_seq=8 + client % 2),
                        )
                        if not double_winner and client % 2:
                            outcome.update(status="conflict", code="REVISION_CONFLICT")
                    yield dict(
                        event="outcome",
                        outcome=outcome,
                        due_s=due,
                        dispatch_s=due,
                        finished_s=finished,
                        latency_s=finished - due,
                        offered_latency_s=finished - due,
                        within_interval=finished < seconds,
                        **fields,
                    )
            yield dict(event="drained", continuous_interval_s=seconds, elapsed_s=seconds + 0.1)

        def replay(duration, due, dispatch, finish, elapsed, start=0, offset=0):
            stream = events(stall=False, double_winner=False)
            header, offer, admitted, outcome = (next(stream) for _ in range(4))
            client = header["clients"][0]
            header["started_monotonic_s"] = start
            offer["due_s"] = client["offset_s"] = offset
            planned = sum(1 for _ in offers(client, duration))
            header.update(clients=[client], duration_s=duration, planned=planned)
            outcome.update(
                due_s=due,
                dispatch_s=dispatch,
                finished_s=finish,
                latency_s=finish - dispatch,
                offered_latency_s=finish - due,
                within_interval=finish < duration,
            )
            drained = dict(event="drained", continuous_interval_s=duration, elapsed_s=elapsed)
            return summarize([header, offer, admitted, outcome, drained], duration)

        start = 10_000_000.0
        rounded = (start + 0.1) - start
        self.assertNotEqual(rounded, 0.1)
        self.assertTrue(replay(1, rounded, 0.2, 0.3, 1, start, 0.1)["complete"])
        # A request can finish in drain only if it started inside its assigned slot.
        late = replay(1, 0, 0.9, 1.1, 1.2)
        self.assertTrue(late["complete"])
        self.assertEqual(late["kinds"]["original_write"]["counts"]["late_success"], 1)
        for case in (
            (5, 4, 4, 4.5, 5),
            (6, 0, 5, 5.1, 6),
            (6, 1e-9, 5, 5.1, 6),
            (1, 0, 1, 1.1, 1.2),
            (1, 0, 0, float("inf"), 1),
        ):
            with self.subTest(case=case), self.assertRaisesRegex(ValueError, "invalid latency"):
                replay(*case)
        with self.assertRaisesRegex(ValueError, "interval ended early"):
            replay(1, 0, 0, 1.1, 1)

        healthy = summarize(events(stall=False, double_winner=False), seconds)
        samples = [sample_tick(n) for n in range(seconds)]
        passing = runner.assess(healthy, samples, seconds, 512, 640, dict(started_monotonic_s=0))
        self.assertEqual(passing["gaps"], [])
        self.assertEqual(healthy["correction_races"]["counts"]["contested"], 360)
        report = summarize(events(stall=True, double_winner=True), seconds)
        result = runner.assess(report, samples, seconds, 512, 640, dict(started_monotonic_s=0))
        with self.subTest("race"):
            self.assertIn("correction race outcomes", result["gaps"])
        with self.subTest("sustained"):
            self.assertIn("lexical sustained throughput", result["gaps"])
            self.assertIn("hybrid_vector sustained throughput", result["gaps"])
            self.assertNotIn("lexical throughput", result["gaps"])
            self.assertGreater(report["kinds"]["lexical"]["counts"]["late_success"], 0)

    def test_sampler_tags_active_and_building_vector_lag_and_uses_authority_after_indexes(self):
        index = dict(
            generation="lex",
            lexical_watermark=10,
            vector=dict(generation="building", watermark=4),
            active_vector=dict(generation="serving"),
            active_vector_watermark=9,
            queue=dict(storage_seq=12, queued=1, running=2, queued_json_bytes=103),
        )
        backlog = runner.backlog_sample(index)
        self.assertEqual(backlog["vector"], dict(generation="building", watermark=4, lag=8))
        self.assertEqual(backlog["active_vector"], dict(generation="serving", watermark=9, lag=3))
        self.assertEqual(backlog["lexical"], dict(generation="lex", watermark=10, lag=2))
        self.assertTrue(runner.has_backlog_sample(dict(backlog=backlog, status_storage_seq=11)))
        index["active_vector_watermark"] = None
        with self.assertRaises(ValueError):
            runner.backlog_sample(index)

    def test_missing_queue_and_generation_samples_cannot_pass(self):
        report = dict(
            complete=True,
            kinds={
                k: dict(
                    counts=dict(success_within_interval=100), success_offered_latency_s={"95": 0.01}
                )
                for k in runner.MINIMUMS
            },
        )
        sample = sample_tick(0)
        sample.pop("backlog")
        result = runner.assess(report, [sample], 1, 512, 640, dict(started_monotonic_s=0))
        self.assertIn("queue and index sample coverage", result["gaps"])

    def test_correction_round_binds_prepared_target_base_and_each_dispatched_participant(self):
        from scripts.native_workload.schedule import correction_races

        success = dict(
            status="success",
            race=dict(target="one", base_revision=7),
            receipt=dict(commit_seq=8),
            expected=dict(id="one", revision=8),
        )
        conflict = dict(
            status="conflict", code="REVISION_CONFLICT", race=dict(target="one", base_revision=7)
        )

        def prep(key, base):
            return dict(
                kind="correction",
                identity=key,
                pair=0,
                ordinal=0,
                command=dict(
                    idempotency_key=key,
                    patch=dict(changes=[dict(memory_id="one", expected_revision=base)]),
                ),
            )

        entries = {(0, 0): {92: ("a", success), 93: ("b", conflict)}}
        targets = [{"id": "one"}]
        good = correction_races(entries, [prep("a", 7), prep("b", 7)], targets)
        self.assertEqual(good, dict(counts={"contested": 1}, invalid=[], incomplete=[]))
        self.assertTrue(correction_races(entries, [prep("a", 7), prep("b", 6)], targets)["invalid"])
        self.assertTrue(
            correction_races(entries, [prep("a", 7), prep("b", 7)], [{"id": "other"}])["invalid"]
        )
        entries[(0, 0)][93] = ("b", None)
        self.assertEqual(
            correction_races(entries, [prep("a", 7)], targets),
            dict(
                counts={"partial": 1},
                invalid=[],
                incomplete=[dict(pair=0, ordinal=0, dispatched=[92])],
            ),
        )

    async def test_failed_performance_keeps_original_oracle_and_rejects_ambiguous_preparation(self):
        import hashlib
        import json
        import os
        import subprocess
        import sys
        from scripts.native_workload.operations_by_role import body
        from scripts.native_workload.schedule import clients, offers
        from scripts.native_workload.verify import (
            UnreconciledCorrections,
            UnreconciledOriginals,
            original_oracles,
            verify,
        )

        for case in (
            "complete", "ambiguous", "duplicate", "wrong_oracle", "wrong_hash", "missing", "race", "both"
        ):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                data = root / "data"
                data.mkdir()
                (data / "fixture").touch()
                cfg = root / "daemon.toml"
                cfg.write_text(f"[paths]\ndata_dir={json.dumps(str(data))}\n")

                def sha(path):
                    return hashlib.sha256(path.read_bytes()).hexdigest()

                plan = dict(
                    run_id="one",
                    daemon_config=str(cfg),
                    daemon_config_sha256=sha(cfg),
                    oracles={"corrections": [dict(id=str(n)) for n in range(4)]},
                )
                (root / "admission.json").write_text(
                    json.dumps(dict(plan=plan, config={"execution": {"seconds": 1}}))
                )
                names = ["requests.jsonl", "preparations.jsonl", "metrics.jsonl"]
                req, prep, metrics = [Journal(root / name) for name in names]
                selected = clients()
                race = case in ("race", "both")
                dispatched = {0} if case in ("complete", "race") else {0, 1}
                if case == "ambiguous":
                    dispatched.add(2)
                if race:
                    # Both clients fail their shared snapshot before preparing a patch.
                    dispatched.update((92, 93))
                await req.append(
                    dict(
                        event="interval",
                        run_id="one",
                        duration_s=1,
                        clients=selected,
                        planned=sum(1 for c in selected for _ in offers(c, 1)),
                    )
                )
                for client in selected:
                    for n, due in offers(client, 1):
                        key = f"one/client/{client['client']}/request/{n}"
                        fields = dict(
                            identity=key, client=client["client"], kind=client["kind"], ordinal=n
                        )
                        await req.append(dict(event="offered", due_s=due, **fields))
                        if client["client"] not in dispatched:
                            await req.append(
                                dict(event="not_dispatched", identity=key, reason="missed_slot")
                            )
                            continue
                        await req.append(dict(event="admitted", **fields))
                        number = client["client"]
                        raw = hashlib.sha256(body(key).encode()).hexdigest()
                        oracle = dict(
                            event_id=f"original-{n}",
                            stream="events",
                            raw_sha256=raw,
                            text_sha256=raw,
                            source=dict(
                                adapter="fixture",
                                profile="native-workload",
                                session="one",
                                thread=f"client-{number}",
                                agent="benchmark",
                            ),
                            scope=dict(
                                user=f"uid:{os.geteuid()}",
                                project=f"workload/one/{number}",
                                session=None,
                                branch_or_version=None,
                            ),
                        )
                        if number == 1 and case == "wrong_oracle":
                            oracle["event_id"] = "wrong"
                        if number == 1 and case == "wrong_hash":
                            oracle["raw_sha256"] = oracle["text_sha256"] = "0" * 64
                        preparation = dict(identity=key, kind="original_write", oracle=oracle)
                        if fields["kind"] == "original_write" and (number != 1 or case != "missing"):
                            await prep.append(preparation)
                        if number == 1 and case == "duplicate":
                            await prep.append(preparation)
                        outcome = (
                            dict(
                                status="success",
                                duplicate_reused_exact_receipt=False,
                                receipt=dict(id=key, state="succeeded"),
                                original_oracle=oracle,
                                unique_original_bytes=4096,
                            )
                            if number == 0
                            else dict(
                                status="error",
                                code="RESOURCE_BUSY",
                                detail=dict(admission="slot_timeout"),
                                effect_may_have_started=True,
                            )
                        )
                        await req.append(
                            dict(
                                event="outcome",
                                due_s=due,
                                dispatch_s=due,
                                finished_s=due + 0.01,
                                latency_s=0.01,
                                offered_latency_s=0.01,
                                within_interval=True,
                                outcome=outcome,
                                **fields,
                            )
                        )
                await req.append(dict(event="drained", continuous_interval_s=1, elapsed_s=1))
                for journal in (req, prep, metrics):
                    journal.close()
                result = dict(
                    requests={"complete": True},
                    assessment=dict(interval_thresholds_pass=False, gaps=["RSS p99"]),
                    journal_sha256={n: sha(root / n) for n in names},
                )
                if race:
                    summary = summarize(
                        records(root / "requests.jsonl"),
                        1,
                        records(root / "preparations.jsonl"),
                        plan["oracles"]["corrections"],
                    )
                    result.update(
                        requests=summary,
                        assessment=runner.assess(summary, [], 1, 512, 640, dict(started_monotonic_s=0)),
                        status="INTERVAL_THRESHOLDS_FAILED",
                        full_native_acceptance=False,
                    )
                result_path = root / "result.json"
                result_path.write_text(json.dumps(result))
                if case in ("duplicate", "wrong_oracle", "wrong_hash", "missing"):
                    with self.assertRaises(ValueError):
                        verify(root, root / "unused")
                    continue
                reader = root / "reader"
                reader.write_text(
                    "#!/usr/bin/env python3\nimport json,sys\n"
                    "probe = sys.argv[2:] == ['--probe-unacknowledged']\n"
                    "with open(sys.argv[0]+'.calls','a') as log: print(sys.argv[2:],file=log)\n"
                    "for n,line in enumerate(sys.stdin,1):\n"
                    "    r=json.loads(line)\n"
                    "    if probe:\n"
                    "        assert r['source']['thread'] == f'client-{n}'\n"
                    "        print(json.dumps(dict(probe=n,read_seq=7,event_revision=7 if n==1 else None,"
                    "expected_raw_sha256=r['raw_sha256'],expected_text_sha256=r['text_sha256'])))\n"
                    "        continue\n"
                    "    assert r['source']['thread'] == 'client-0'\n"
                    "    print(json.dumps(dict(verified=n,read_seq=7,event_revision=6,"
                    "raw_sha256=r['raw_sha256'],text_sha256=r['text_sha256'])))\n"
                )
                if case == "both":
                    reader.write_text(reader.read_text() + "if probe: sys.exit(1)\n")
                reader.chmod(0o700)
                if case == "complete":
                    # A clean replay cannot silently clear a failure recorded in the result.
                    claimed = dict(
                        complete=True, correction_races=dict(invalid=[dict(pair=0, ordinal=0)])
                    )
                    result_path.write_text(json.dumps(dict(result, requests=claimed)))
                    with self.assertRaisesRegex(ValueError, "unreconciled interval"):
                        verify(root, root / "unused")
                    result_path.write_text(json.dumps(result))
                if case in ("ambiguous", "both"):
                    with self.assertRaisesRegex(ValueError, "unreconciled original"):
                        original_oracles(
                            root,
                            json.loads((root / "admission.json").read_bytes()),
                            json.loads((root / "result.json").read_bytes()),
                        )
                if case == "race":
                    for changed in (
                        dict(requests=None),
                        dict(requests=dict(summary, correction_races=None)),
                        dict(requests=dict(summary, kinds={})),
                        dict(status="INTERVAL_EXECUTED_PENDING_OFFLINE_ORACLES"),
                        dict(assessment=dict(result["assessment"], interval_thresholds_pass=True)),
                        dict(assessment=dict(result["assessment"], gaps=["RSS p99"])),
                        dict(assessment=dict(result["assessment"], full_native_acceptance=True)),
                        dict(full_native_acceptance=True),
                    ):
                        result_path.write_text(json.dumps(result | changed))
                        with self.assertRaisesRegex(ValueError, "unreconciled interval") as rejected:
                            verify(root, root / "unused")
                        self.assertFalse(hasattr(rejected.exception, "report"))
                    result_path.write_text(json.dumps(result))
                if case == "ambiguous" or race:
                    failure = UnreconciledCorrections if case == "race" else UnreconciledOriginals
                    with self.assertRaises(failure) as caught:
                        verify(root, reader)
                    verified = caught.exception.report
                    if case == "race":
                        self.assertEqual(verified["status"], "UNRECONCILED_CORRECTION_OUTCOMES")
                    else:
                        self.assertRegex(str(caught.exception), "unreconciled original")
                        self.assertEqual(verified["status"], "UNRECONCILED_ORIGINAL_ADMISSION")
                    if race:
                        self.assertEqual(verified["invalid_corrections"], [dict(pair=0, ordinal=0)])
                    self.assertEqual(
                        verified["unreconciled_originals"], {"ambiguous": 2, "both": 1, "race": 0}[case]
                    )
                    if case == "ambiguous":
                        events = {
                            "one/client/1/request/0": dict(observed="original_bytes_present", event_revision=7),
                            "one/client/2/request/0": dict(observed="event_missing_at_read", event_revision=None),
                        }
                        self.assertEqual(verified["unacknowledged_readback"], dict(status="checked", events=events))
                    elif case == "both":
                        self.assertEqual(verified["unacknowledged_readback"], dict(status="unavailable"))
                    calls = ["[]"] if case == "race" else ["[]", "['--probe-unacknowledged']"]
                    self.assertEqual(reader.with_suffix(".calls").read_text().splitlines(), calls)
                    self.assertFalse(verified["full_native_acceptance"])
                    cli = await asyncio.to_thread(
                        subprocess.run,
                        [sys.executable, "-B", "-m", "scripts.native_workload.verify", root, reader],
                        cwd=Path(__file__).resolve().parents[1],
                        capture_output=True,
                    )
                    self.assertEqual(cli.returncode, 1)
                    self.assertEqual(json.loads(cli.stdout), verified)
                    reader.write_text(reader.read_text().replace("verified=n", "verified=n+1"))
                    with self.assertRaisesRegex(ValueError, "acknowledgment disagrees"):
                        verify(root, reader)
                else:
                    verified = verify(root, reader)
                    self.assertEqual(reader.with_suffix(".calls").read_text().splitlines(), ["[]"])
                if case in ("complete", "race"):
                    self.assertNotIn("unacknowledged_readback", verified)
                self.assertEqual(verified["verified_originals"], 1)
                self.assertEqual(verified["verified_bytes"], 4096)
                self.assertEqual(verified["read_seq"], 7)
                self.assertFalse(verified["interval_thresholds_pass"])
                self.assertEqual(verified["interval_gaps"], result["assessment"]["gaps"])

    def test_failed_probe_discards_even_a_valid_prefix(self):
        import subprocess
        from unittest.mock import patch
        from scripts.native_workload.verify import _probe_unacknowledged

        oracle = dict(raw_sha256="a" * 64, text_sha256="b" * 64)
        expected = {"first": oracle, "second": oracle}
        ack = dict(
            probe=1, read_seq=7, event_revision=1,
            expected_raw_sha256=oracle["raw_sha256"], expected_text_sha256=oracle["text_sha256"],
        )

        def line(row):
            return json.dumps(row).encode() + b"\n"

        second = dict(ack, probe=2)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def check_failure(output, rows=expected, *, calls=1):
                def reply(cmd, *, stdin, stdout, check, timeout):
                    self.assertTrue(check)
                    self.assertGreater(timeout, 0)
                    if isinstance(output, Exception):
                        raise output
                    stdout.write(output)

                with patch("subprocess.run", side_effect=reply) as run:
                    result = _probe_unacknowledged(root, root / "reader", root / "data", rows, 7)
                    self.assertEqual(result, dict(status="unavailable"))
                    self.assertEqual(run.call_count, calls)

            for changed in (
                dict(probe=1), dict(probe=2.0), dict(read_seq=8), dict(read_seq=7.0),
                dict(expected_raw_sha256="wrong"), dict(expected_text_sha256="wrong"),
                dict(event_revision=False), dict(event_revision=True), dict(event_revision=1.0),
                dict(event_revision=0), dict(event_revision=8), dict(extra=True),
            ):
                with self.subTest(changed=changed):
                    check_failure(line(ack) + line(second | changed))
            for tail in (
                b"", b"{}\n", b"null\n", b"{\n", line(second)[:-1],
                b" " * 16384 + line(second), line(second) + b"x",
            ):
                check_failure(line(ack) + tail)
            check_failure(line(dict(ack, probe=True)) + line(second))
            check_failure(line(ack) + b'{"event_revision": null, ' + line(second)[1:])
            check_failure(subprocess.TimeoutExpired("reader", 600))
            check_failure(FileNotFoundError())
            check_failure(b"", {str(i): oracle for i in range(61)}, calls=0)
            check_failure(b"", {"big": dict(oracle, stream="x" * 16384)}, calls=0)

    def test_performance_failure_reaches_journal_integrity_check(self):
        import json
        from scripts.native_workload.verify import verify

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "admission.json").write_text("{}")
            (root / "requests.jsonl").write_bytes(b"changed")
            (root / "result.json").write_text(
                json.dumps(
                    dict(
                        assessment=dict(interval_thresholds_pass=False, gaps=["RSS p99"]),
                        journal_sha256={"requests.jsonl": "original SHA"},
                    )
                )
            )
            with self.assertRaisesRegex(ValueError, "journal changed"):
                verify(root, root / "unused")


def sample_tick(number):
    return dict(
        number=number,
        observed_monotonic_s=number + 0.05,
        status_storage_seq=10,
        daemon=dict(VmHWM=100),
        resources={"measurement": {"complete": True, "daemon_group": {"rss_bytes": 100}}},
        events={"oom_kill": 0},
        backlog=dict(
            storage_seq=10,
            queued=1,
            running=1,
            queued_json_bytes=128,
            active_vector=None,
            lexical=dict(generation="lex", watermark=8, lag=2),
            vector=dict(generation="vec", watermark=9, lag=1),
        ),
    )
