"""Verify the published Lance manifest counters and the authority WAL interval."""

import hashlib
import json
import struct
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def varint(data, offset):
    value = 0
    for shift in range(0, 70, 7):
        byte = data[offset]
        offset += 1
        value |= (byte & 127) << shift
        if byte < 128:
            return value, offset
    raise ValueError("Invalid protobuf integer")


def fields(data):
    offset = 0
    while offset < len(data):
        tag, offset = varint(data, offset)
        number, wire = divmod(tag, 8)
        if not number:
            raise ValueError("Invalid field number")
        if wire == 0:
            value, offset = varint(data, offset)
        else:
            if wire == 2:
                size, offset = varint(data, offset)
            elif wire in (1, 5):
                size = 8 if wire == 1 else 4
            else:
                raise ValueError("Unsupported field encoding")
            value = data[offset : offset + size]
            if len(value) != size:
                raise ValueError("Short protobuf field")
            offset += size
        yield number, value


def manifest_counts(data):
    # lance-table 13.0.0, io/manifest.rs and protos/{table,fragment_metadata}.proto.
    assert data[-4:] == b"LANC"
    position = struct.unpack_from("<Q", data, len(data) - 16)[0]
    length = struct.unpack_from("<I", data, position)[0]
    assert position + 4 + length == len(data) - 16
    fragments = {}
    version = None
    for field, value in fields(data[position + 4 : -16]):
        if field == 3:
            version = value
        if field == 2:
            fragment = dict(fields(value))
            identifier = fragment.get(1, 0)
            assert identifier not in fragments
            physical = fragment[4]
            deleted = dict(fields(fragment.get(3, b""))).get(4, 0)
            assert physical >= deleted
            fragments[identifier] = (physical, deleted)
    physical = sum(pair[0] for pair in fragments.values())
    deleted = sum(pair[1] for pair in fragments.values())
    return version, len(fragments), physical, deleted, physical - deleted


def main():
    if not __debug__:
        raise SystemExit("Run verification with Python assertions enabled")
    report = json.loads((ROOT / "observations.json").read_text())["experiments"]

    def events(name):
        return {row["event"]: row for row in report[name]["steps"]}

    with tarfile.open(ROOT / "durable-samples.tar.gz", "r:gz") as archive:
        checked = set()

        def sample(name, record):
            member = archive.getmember(name)
            assert member.isfile() and member.size == record["bytes"] <= 300_000
            data = archive.extractfile(member).read()
            assert hashlib.sha256(data).hexdigest() == record["sha256"]
            checked.add(name)
            return data

        index = events("index-applied-before-watermark")
        cut = index["native-published-pre-watermark"]
        final = index["pass"]
        for record in (cut["before"], cut["after"], final["recovered_native"]):
            data = sample(record["name"], record)
            assert manifest_counts(data) == tuple(
                record[key]
                for key in ("version", "fragments", "physical_rows", "deleted_rows", "rows")
            )
            assert int(record["name"].split(".")[0]) + record["version"] == 2**64 - 1
        assert cut["before"]["rows"] == index["cold-watermark"]["state"]["indexed_rows"]
        assert cut["after"]["rows"] == final["after"]["indexed_rows"] == final["recovered_native"]["rows"]
        assert final["before"]["lexical_watermark"] < final["after"]["lexical_watermark"]

        for name in ("precommit-crash", "postcommit-crash"):
            run = events(name)
            before = run["durable-before"]["wal"]
            after = run["durable-after-kill"]
            assert run["kernel-cut"]["wal"] == after["wal"]
            assert set(before) == set(after["wal"])
            if name == "precommit-crash":
                assert before == after["wal"] and not after["deltas"]
                assert run["precommit-absent"]["code"] == "PATCH_NOT_FOUND"
                continue
            assert len(after["deltas"]) == 1
            filename, delta = next(iter(after["deltas"].items()))
            assert delta["offset"] == before[filename]["bytes"]
            assert delta["offset"] + delta["bytes"] == after["wal"][filename]["bytes"]
            data = sample(filename + ".delta", delta)
            tail = after["wal"][filename]
            assert len(data) >= tail["tail_bytes"]
            assert hashlib.sha256(data[-tail["tail_bytes"] :]).hexdigest() == tail["tail_sha256"]
            assert run["postcommit-present"]["before_retry"] == run["pass"]["recovered_receipt"]["commit_seq"]
        assert len(checked) == 4 and len(archive.getmembers()) == 4
    print("Verified three native manifests and one durable authority WAL interval.")


if __name__ == "__main__":
    main()
