#!/usr/bin/env python3
"""Prepare one checksum-pinned public vector shard for a diagnostic import."""

import collections
from contextlib import contextmanager
import ctypes
import hashlib
import json
import math
import os
import pathlib
import signal
import struct
import sys
import tempfile


@contextmanager
def defer_termination(*, cli):
    requested = False

    def terminate(_signum, _frame):
        nonlocal requested
        requested = True

    def check():
        if requested:
            raise SystemExit(128 + signal.SIGTERM)

    # Keep rollback and TemporaryDirectory cleanup safe from further SIGTERMs.
    if not cli:
        yield check
        return
    previous = signal.signal(signal.SIGTERM, terminate)
    try:
        yield check
    except SystemExit as error:
        # CPython suppresses exception notes on an integer SystemExit.
        if error.code == 128 + signal.SIGTERM and (notes := getattr(error, "__notes__", None)):
            raise SystemExit("SIGTERM cleanup failed\n" + "\n".join(notes)) from None
        raise
    finally:
        signal.signal(signal.SIGTERM, previous)


@contextmanager
def claim_output(data):
    # No-replace publication alone would allow two full outputs to be built at once.
    lock = data.with_name(".seed-" + hashlib.sha256(os.fsencode(data.name)).hexdigest() + ".lock")
    with lock.open("xb") as owner:
        try:
            if os.path.lexists(data):
                raise FileExistsError(data)
            yield
        finally:
            if os.path.samestat(os.fstat(owner.fileno()), lock.lstat()):
                lock.unlink()


@contextmanager
def staged_directory(data, *, cli):
    with defer_termination(cli=cli) as check, claim_output(data):
        with tempfile.TemporaryDirectory(dir=data.parent, prefix=".seed-") as tmp:
            check()
            partial = pathlib.Path(tmp) / data.name
            yield partial, check
            check()
            # Linux RENAME_NOREPLACE also protects an empty directory created during preparation.
            libc = ctypes.CDLL(None, use_errno=True)
            if libc.renameat2(-100, os.fsencode(partial), -100, os.fsencode(data), 1):
                code = ctypes.get_errno()
                raise OSError(code, os.strerror(code), str(data))
    # Check after restoring the handler, including signals deferred during cleanup.
    check()


def main():
    if len(sys.argv) != 3:
        raise SystemExit("usage: prepare_vectors.py VERIFIED_PARQUET NEW_JSONL")
    source, output = map(pathlib.Path, sys.argv[1:])
    inventory = json.loads(pathlib.Path(__file__).with_name("sources.json").read_text())["sources"][0]
    with source.open("rb") as stream:
        source_hash = hashlib.file_digest(stream, "sha256").hexdigest()
    expected = next((item for item in inventory["files"] if item["sha256"] == source_hash), None)
    if expected is None or source.stat().st_size != expected["size"]:
        raise ValueError("input is not a size/checksum-verified pinned vector shard")
    manifest_path = output.with_suffix(".manifest.json")
    if output.exists() or manifest_path.exists():
        raise FileExistsError("prepared output or manifest already exists")
    with defer_termination(cli=__name__ == "__main__") as check, tempfile.TemporaryDirectory(dir=output.parent, prefix=".vectors-") as tmp:
        check()
        partial = pathlib.Path(tmp) / "vectors.jsonl"
        receipt = partial.with_suffix(".manifest.json")
        text = json.dumps(prepare(source, partial, inventory, expected, check), indent=2)
        with receipt.open("x", encoding="utf-8") as stream:
            stream.write(text + "\n")
        check()
        try:
            os.link(partial, output)
            check()
            os.link(receipt, manifest_path)
            check()
        except BaseException as error:
            # An interrupt may arrive after either link has already taken effect.
            for staged, published in ((receipt, manifest_path), (partial, output)):
                try:
                    if os.path.samestat(published.lstat(), staged.lstat()):
                        published.unlink()
                except FileNotFoundError:
                    pass
                except OSError as cleanup:
                    error.add_note(f"Could not roll back {published}: {cleanup}")
            raise
    print(text)


def prepare(source, partial, inventory, expected, check=lambda: None):
    import pyarrow.parquet as parquet

    output_hash = hashlib.sha256()
    partitions = collections.Counter()
    seen_content, seen_vectors = set(), set()
    count = content_bytes = unique_content_bytes = 0
    with partial.open("xb") as target:
        for batch in parquet.ParquetFile(source).iter_batches(batch_size=64):
            check()
            for row in batch.to_pylist():
                vector = row["text-embedding-3-large-1536-embedding"]
                if len(vector) != 1536 or not all(map(math.isfinite, vector)) or not any(vector):
                    raise ValueError("invalid 1536-dimensional vector")
                seen_vectors.add(hashlib.sha256(struct.pack("<1536f", *vector)).digest())
                body = row["title"] + "\n" + row["text"]
                encoded = body.encode("utf-8")
                if len(encoded) > 128 * 1024:
                    raise ValueError("source document exceeds diagnostic importer limit")
                digest = hashlib.sha256(encoded).digest()
                if digest not in seen_content:
                    unique_content_bytes += len(encoded)
                    seen_content.add(digest)
                key = "dbpedia:" + row["_id"]
                partition = "p" + str(hashlib.sha256(key.encode()).digest()[0] % 8)
                record = {"key": key, "body": body, "partition": partition, "embedding": vector}
                line = (json.dumps(record, ensure_ascii=False, separators=(",", ":")) + os.linesep).encode("utf-8")
                target.write(line)
                output_hash.update(line)
                partitions[partition] += 1
                count += 1
                content_bytes += len(encoded)
            check()
    return {
        "status": "diagnostic_shard_not_full_acceptance",
        "repository": inventory["repository"], "revision": inventory["revision"],
        "source": expected, "license": inventory["license"],
        "embedding_model": "text-embedding-3-large", "dimension": 1536,
        "precomputed_at": "2024-02 (publisher)",
        "documents": count, "content_utf8_bytes": content_bytes,
        "unique_content_utf8_bytes_with_title_separator": unique_content_bytes,
        "unique_f32_vectors": len(seen_vectors), "partitions": dict(sorted(partitions.items())),
        "prepared_sha256": output_hash.hexdigest(), "prepared_bytes": partial.stat().st_size,
        "lexical_coverage": "not_indexed", "vector_coverage": "not_indexed",
        "oracle": "not_prepared", "full_50GB_acceptance": "not_run",
    }


if __name__ == "__main__":
    main()
