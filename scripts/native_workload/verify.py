"""Verify the captured bytes of a completed interval against its closed native store."""

import argparse
import hashlib
import json
import os
import subprocess
import tempfile
import tomllib
from contextlib import contextmanager
from pathlib import Path

from spikes.helix.run_case import digest

from .journal import encode, records
from .operations_by_role import body
from .schedule import clients, offers, summarize

FRAME_LIMIT = 16 * 1024


class UnreconciledOriginals(ValueError):
    def __init__(self, report):
        super().__init__("unreconciled original admission")
        self.report = report


class UnreconciledCorrections(ValueError):
    def __init__(self, report):
        super().__init__("unreconciled interval or correction outcomes")
        self.report = report


def original_oracles(run, admission, result):
    originals, conflicts, unreconciled = _collect_originals(run, admission, result)
    if unreconciled:
        raise ValueError("unreconciled original admission")
    return originals, conflicts


def _collect_originals(run, admission, result):
    plan = admission["plan"]
    duration = admission["config"]["execution"]["seconds"]
    run_id = plan["run_id"]
    expected = {
        f"{run_id}/client/{c['client']}/request/{n}": (c["client"], c["kind"], n)
        for c in clients()
        for n, _ in offers(c, duration)
    }
    originals = {}
    offered = set()
    accepted = {}
    failed = set()
    unreconciled = {}
    conflicts = 0
    for row in records(run / "requests.jsonl"):
        event = row["event"]
        if event == "interval":
            if (
                row["run_id"] != run_id
                or row["clients"] != clients()
                or row["duration_s"] != duration
            ):
                raise ValueError("interval identity differs from admission")
        elif event in ("offered", "outcome"):
            key = row["identity"]
            if expected.get(key) != (row["client"], row["kind"], row["ordinal"]):
                raise ValueError("unexpected request identity")
            if event == "offered":
                if key in offered:
                    raise ValueError("duplicate offered identity")
                offered.add(key)
            elif row["kind"] == "original_write":
                outcome = row["outcome"]
                if key in accepted or key in failed:
                    raise ValueError("inconsistent original receipt")
                if outcome["status"] == "error":
                    failed.add(key)
                    continue
                if outcome["status"] != "success" or outcome["duplicate_reused_exact_receipt"] != (
                    row["ordinal"] % 10 == 9
                ):
                    raise ValueError("inconsistent original receipt")
                if (
                    outcome["receipt"]["id"] != key
                    or outcome["receipt"]["state"] != "succeeded"
                    or outcome["unique_original_bytes"] != 4096
                ):
                    raise ValueError("incorrect original job receipt")
                accepted[key] = outcome["original_oracle"]
            elif row["kind"] == "correction" and row["outcome"]["status"] == "conflict":
                conflicts += 1
    if offered != expected.keys() or not result["requests"]["complete"]:
        raise ValueError("incomplete interval")
    for row in records(run / "preparations.jsonl"):
        if row["kind"] != "original_write":
            continue
        key = row["identity"]
        if key in originals or (key not in accepted and key not in failed):
            raise ValueError("unreconciled original admission")
        oracle = row["oracle"]
        client, kind, n = expected[key]
        raw = body(key).encode()
        if (
            (key in accepted and oracle != accepted[key])
            or len(raw) != 4096
            or oracle["raw_sha256"] != hashlib.sha256(raw).hexdigest()
            or oracle["text_sha256"] != oracle["raw_sha256"]
            or oracle["source"]
            != {
                "adapter": "fixture",
                "profile": "native-workload",
                "session": run_id,
                "thread": f"client-{client}",
                "agent": "benchmark",
            }
            or oracle["event_id"] != f"original-{n}"
            or oracle["stream"] != "events"
            or oracle["scope"]
            != {
                "user": f"uid:{os.geteuid()}",
                "project": f"workload/{run_id}/{client}",
                "session": None,
                "branch_or_version": None,
            }
        ):
            raise ValueError("original expectation differs from offered source")
        if key in failed:
            # Consume exactly one preparation per failed outcome. It proves no success.
            failed.remove(key)
            unreconciled[key] = oracle
        else:
            originals[key] = oracle
    if failed or not originals or originals.keys() != accepted.keys():
        raise ValueError("missing original preparations")
    return originals, conflicts, unreconciled


def _confirmed_race_failure(result, summary):
    # Only diagnose a recorded failure whose entire request summary replays.
    assessment = result.get("assessment")
    return (
        result.get("status") == "INTERVAL_THRESHOLDS_FAILED"
        and result.get("full_native_acceptance") is False
        and isinstance(assessment, dict)
        and assessment.get("interval_thresholds_pass") is False
        and assessment.get("full_native_acceptance") is False
        and isinstance(assessment.get("gaps"), list)
        and "correction race outcomes" in assessment["gaps"]
        and encode(result.get("requests")) == encode(summary)
    )


def _unique_fields(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate verifier field")
    return obj


def _read_reply(replies):
    line = replies.readline(FRAME_LIMIT + 1)
    if not line.endswith(b"\n") or len(line) > FRAME_LIMIT:
        raise ValueError("missing or oversized verifier response")
    return json.loads(line, object_pairs_hook=_unique_fields)


@contextmanager
def _readback(run, exe, data, originals, *, probe=False):
    # Both pipes can exceed the kernel buffer. Spool only oracle frames and replies.
    with tempfile.TemporaryFile(dir=run) as source, tempfile.TemporaryFile(dir=run) as replies:
        for oracle in originals.values():
            line = encode(oracle) + b"\n"
            if len(line) > FRAME_LIMIT:
                raise ValueError("oversized verifier input")
            source.write(line)
        source.seek(0)
        args = [str(exe), str(data)]
        if probe:
            args.append("--probe-unacknowledged")
        subprocess.run(
            args, stdin=source, stdout=replies, check=True, timeout=600 if probe else None
        )
        replies.seek(0)
        yield replies
        if replies.read(1):
            raise ValueError("unexpected extra acknowledgment")


def _probe_unacknowledged(run, exe, data, originals, snapshot):
    # Each original writer is quarantined after its first failed operation.
    unavailable = dict(status="unavailable")
    if len(originals) > 60 or type(snapshot) is not int:
        return unavailable
    events = {}
    try:
        with _readback(run, exe, data, originals, probe=True) as replies:
            for n, (identity, oracle) in enumerate(originals.items(), 1):
                ack = _read_reply(replies)
                revision = ack["event_revision"]
                if (
                    len(ack) != 5
                    or type(ack["probe"]) is not int
                    or ack["probe"] != n
                    or type(ack["read_seq"]) is not int
                    or ack["read_seq"] != snapshot
                    or ack["expected_raw_sha256"] != oracle["raw_sha256"]
                    or ack["expected_text_sha256"] != oracle["text_sha256"]
                    or (
                        revision is not None
                        and (type(revision) is not int or not 0 < revision <= snapshot)
                    )
                ):
                    return unavailable
                events[identity] = dict(
                    observed="event_missing_at_read" if revision is None else "original_bytes_present",
                    event_revision=revision,
                )
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, RecursionError):
        return unavailable
    return dict(status="checked", events=events)


def verify(run: Path, reader: Path):
    admission = json.loads((run / "admission.json").read_bytes())
    result = json.loads((run / "result.json").read_bytes())
    for name in ("requests.jsonl", "preparations.jsonl", "metrics.jsonl"):
        if digest(run / name) != result["journal_sha256"][name]:
            raise ValueError(f"journal changed: {name}")
    summary = summarize(
        records(run / "requests.jsonl"),
        admission["config"]["execution"]["seconds"],
        records(run / "preparations.jsonl"),
        admission["plan"]["oracles"]["corrections"],
    )
    invalid = summary["correction_races"]["invalid"]
    requests = result.get("requests")
    races = requests.get("correction_races", {}) if isinstance(requests, dict) else None
    if (
        not summary["complete"]
        or not isinstance(races, dict)
        or ((invalid or races.get("invalid")) and not _confirmed_race_failure(result, summary))
    ):
        raise ValueError("unreconciled interval or correction outcomes")
    cfg = Path(admission["plan"]["daemon_config"])
    if digest(cfg) != admission["plan"]["daemon_config_sha256"]:
        raise ValueError("admitted daemon configuration changed")
    configured = tomllib.loads(cfg.read_text())["paths"]["data_dir"]
    data = Path(configured).resolve(strict=True)
    if not data.is_dir() or not any(data.iterdir()):
        raise ValueError("closed native store expected")
    originals, conflicts, unreconciled = _collect_originals(run, admission, result)
    exe = reader.resolve(strict=True)
    snapshot = None
    with _readback(run, exe, data, originals) as replies:
        for n, row in enumerate(originals.values(), 1):
            ack = _read_reply(replies)
            if snapshot is None:
                snapshot = ack["read_seq"]
            if (
                type(ack["read_seq"]) is not int
                or ack["read_seq"] != snapshot
                or type(ack["verified"]) is not int
                or ack["verified"] != n
                or ack["raw_sha256"] != row["raw_sha256"]
                or ack["text_sha256"] != row["text_sha256"]
                or type(ack["event_revision"]) is not int
                or not 0 < ack["event_revision"] <= snapshot
            ):
                raise ValueError("native acknowledgment disagrees with original")
    report = dict(
        interval_thresholds_pass=result["assessment"]["interval_thresholds_pass"],
        interval_gaps=result["assessment"]["gaps"],
        full_native_acceptance=False,
        verified_originals=len(originals),
        verified_bytes=len(originals) * 4096,
        read_seq=snapshot,
        revision_conflicts=conflicts,
        reader_sha256=digest(exe),
        run_result_sha256=digest(run / "result.json"),
    )
    if invalid:
        report["invalid_corrections"] = invalid
    # Preserve the existing exception for callers that probe ambiguous writes.
    if unreconciled:
        report.update(
            status="UNRECONCILED_ORIGINAL_ADMISSION",
            unreconciled_originals=len(unreconciled),
            unacknowledged_readback=_probe_unacknowledged(run, exe, data, unreconciled, snapshot),
        )
        raise UnreconciledOriginals(report)
    if invalid:
        report.update(status="UNRECONCILED_CORRECTION_OUTCOMES", unreconciled_originals=0)
        raise UnreconciledCorrections(report)
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("reader", type=Path)
    args = parser.parse_args()
    try:
        report = verify(args.run, args.reader)
    except (UnreconciledOriginals, UnreconciledCorrections) as error:
        print(json.dumps(error.report))
        raise SystemExit(1)
    print(json.dumps(report))
