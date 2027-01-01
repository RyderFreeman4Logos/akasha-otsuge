#!/usr/bin/env python3
"""Exercise the offline capture command through its process/JSON boundary."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def check_oracle(reader, data, binding, payload):
    digest = hashlib.sha256(payload).hexdigest()
    expected = dict(source=binding["source"], scope=binding["scope"], stream=binding["stream"],
                    event_id="second", raw_sha256=digest, text_sha256=digest)
    missing = dict(expected, event_id="absent")

    def read(rows, *args, error=None):
        result = subprocess.run([reader, data, *args], timeout=10, capture_output=True,
                                input=b"".join(json.dumps(row).encode() + b"\n" for row in rows))
        if error:
            assert result.returncode == 1 and result.stderr.strip() == error, result
            return
        assert result.returncode == 0, result.stderr
        return [json.loads(line) for line in result.stdout.splitlines()]

    verified, = read([expected])
    assert verified["verified"] == 1 and verified["raw_sha256"] == digest
    read([missing], error=b"CAPTURE_EVENT_MISSING")
    probe = "--probe-unacknowledged"
    common = dict(read_seq=verified["read_seq"], expected_raw_sha256=digest, expected_text_sha256=digest)
    assert read([missing, expected], probe) == [
        dict(common, probe=1, event_revision=None),
        dict(common, probe=2, event_revision=verified["event_revision"]),
    ]
    read([missing, missing], probe, error=b"DUPLICATE_ORACLE_EVENT")
    read([dict(expected, raw_sha256="0" * 64)], probe, error=b"CAPTURE_ORACLE_BYTES_MISMATCH")
    read([dict(expected, event_id=f"missing-{i}") for i in range(61)], probe, error=b"INVALID_ORACLE_FRAME")


def check(binary, reader=None):
    with tempfile.TemporaryDirectory(prefix="akasha-capture-command-") as directory:
        root = Path(directory)
        data, binding_path, source = (root / name for name in ("data", "binding.json", "events.jsonl"))
        binding = {
            "source": dict(adapter="fixture-v1", profile="profile", session="session", thread="thread", agent="agent"),
            "scope": dict(user="user", project="project", branch_or_version=None, session=None),
            "stream": "live", "coverage": "available_payloads",
        }
        binding_path.write_text(json.dumps(binding))

        def run(code, *args):
            result = subprocess.run([binary, *map(str, args)], stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=10, check=False)
            assert result.returncode == code, (result.returncode, result.stderr)
            if code in (0, 3):
                assert result.stderr == b"", result.stderr
                assert result.stdout.endswith(b"\n")
                return json.loads(result.stdout)
            assert result.stdout == b"", result.stdout
            return json.loads(result.stderr)

        def reconcile(code, pending):
            report = run(code, data, binding_path, source)
            assert report["checkpoint"]["checkpoint"]["pending"] == pending, report
            return report

        def frame(event_id, text, raw=b"\x00\xffraw"):
            event = dict(event_id=event_id, source_version="1", runtime_instance="runtime",
                         branch="main", parent=None, fork_cutoff=None, event_time_ms=10,
                         observed_time_ms=20, visibility="user",
                         kind=dict(kind="message", message_id=event_id, phase=dict(phase="final")), text=text)
            return (json.dumps(dict(schema_version=1, event=event, raw_hex=raw.hex()),
                               ensure_ascii=False) + "\n").encode()

        missing = reconcile(3, "source_missing")
        assert missing["processed"] == 0
        payload = b"x" * 4096
        first, second = frame("first", "原文\x00\n"), frame("second", payload.decode(), payload)
        source.write_bytes(first + second[:-2])
        partial = reconcile(3, "partial_tail")
        assert partial["processed"] == 1 and partial["deduplicated"] == 0
        with source.open("ab") as handle:
            handle.write(second[-2:])
        complete = reconcile(0, None)
        assert complete["processed"] == 1
        if reader:
            check_oracle(reader, data, binding, payload)
        unchanged = reconcile(0, None)
        assert unchanged["processed"] == 0 and unchanged["checkpoint"] == complete["checkpoint"]
        binding["stream"] = "offline-backfill"
        binding_path.write_text(json.dumps(binding))
        backfill = reconcile(0, None)
        assert backfill["processed"] == backfill["deduplicated"] == 2
        with source.open("ab") as handle:
            handle.write(b"invalid\n")
        invalid = reconcile(3, "invalid_frame")
        assert invalid["processed"] == 0
        assert invalid["checkpoint"]["checkpoint"]["cursor"] == backfill["checkpoint"]["checkpoint"]["cursor"]
        source.rename(root / "rotated.jsonl")
        source.write_bytes(first)
        rotated = reconcile(3, None)
        assert rotated["processed"] == rotated["deduplicated"] == 1
        assert rotated["checkpoint"]["checkpoint"]["loss"] == ["rotation"]
        source.write_bytes(b"")
        truncated = reconcile(3, None)
        assert truncated["checkpoint"]["checkpoint"]["loss"] == ["rotation", "truncation"]
        invalid_args = run(2, "private-argument-must-not-be-echoed")
        assert invalid_args == {"schema_version": 1, "error": {"code": "INVALID_ARGUMENT"}}
        fifo = root / "fifo"
        os.mkfifo(fifo)
        assert run(1, data, binding_path, fifo)["error"]["code"] == "INVALID_CAPTURE_FILE"
        assert run(1, data, fifo, source)["error"]["code"] == "INVALID_CAPTURE_BINDING"
    print("capture command: missing/partial/reopen/replay/backfill/invalid/rotation/truncation/FIFO PASS")


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "provide the built reconcile and optionally capture_verify executables"
    check(*(Path(arg).resolve(strict=True) for arg in sys.argv[1:]))
