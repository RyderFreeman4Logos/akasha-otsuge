"""Fsynced append-only records for one owned benchmark interval."""

import asyncio
import hashlib
import json
import os


def encode(value):
    return json.dumps(
        value, sort_keys=True, ensure_ascii=False, separators=(",", ":"), allow_nan=False
    ).encode()


async def finish_write(operation):
    # Repeated cancellation must not leave a writer running after finalization.
    pending = asyncio.ensure_future(operation)
    cancelled = None
    while not pending.done():
        try:
            # Cancel only this wait. Retrieve any write error exactly once below.
            await asyncio.wait((pending,))
        except asyncio.CancelledError as error:
            cancelled = error
    if pending.cancelled():
        # TaskGroup treats a cancelled child as successful termination.
        raise RuntimeError("journal write cancelled")
    result = pending.result()
    if cancelled is not None:
        raise cancelled
    return result


class JournalError(RuntimeError):
    """The interval cannot continue without a known durable journal head."""


class Journal:
    def __init__(self, path, *, on_commit=None):
        self.on_commit = on_commit
        self.broken = False
        self.waiting = None
        self.sequence = 0
        self.previous = "0" * 64
        self.lock = asyncio.Lock()
        self.file = path.open("xb", buffering=0)
        errors = []
        try:
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            except BaseException as error:
                errors.append(error)
            finally:
                os.close(directory)
        except BaseException as error:
            errors.append(error)
        if errors:
            try:
                self.close()
            except OSError as error:
                errors.append(error)
            if len(errors) == 1:
                raise errors[0]
            raise BaseExceptionGroup("journal initialization failed", errors)

    async def append(self, value, *following):
        if self.broken:
            raise JournalError("journal previously failed")
        rows = (value, *following)
        if len(rows) > 8:
            raise JournalError("journal batch exceeds eight records")
        # Only group callers already waiting when the writer takes the lock.
        # Never delay an admission to fill a batch or let it proceed before fsync.
        if self.waiting is None or len(self.waiting) + len(rows) > 8:
            batch = self.waiting = list(rows)
            self.writer = asyncio.create_task(self._commit(batch))
        else:
            self.waiting.extend(rows)
        await finish_write(self.writer)

    async def _commit(self, batch):
        async with self.lock:
            if self.waiting is batch:
                self.waiting = None
            if self.broken:
                raise JournalError("journal previously failed")
            lines = []
            previous = self.previous
            for seq, value in enumerate(batch, self.sequence + 1):
                record = dict(sequence=seq, previous_sha256=previous, value=value)
                try:
                    line = encode(record) + b"\n"
                except Exception as error:
                    raise JournalError(str(error)) from error
                if len(line) > 4 * 1024**2:
                    raise JournalError("journal record exceeds bound")
                previous = hashlib.sha256(line).hexdigest()
                lines.append(line)

            def write():
                for line in lines:
                    remaining = memoryview(line)
                    while remaining:
                        written = self.file.write(remaining)
                        if written is None or written <= 0:
                            raise OSError("short journal write")
                        remaining = remaining[written:]
                os.fsync(self.file.fileno())

            try:
                await asyncio.to_thread(write)
                self.sequence += len(batch)
                self.previous = previous
                if self.on_commit is not None:
                    for value in batch:
                        self.on_commit(value)
            except Exception as error:
                # A failed sync can leave complete but unconfirmed lines.
                self.broken = True
                raise JournalError(str(error)) from error

    def close(self):
        self.file.close()


def records(path):
    previous = "0" * 64
    number = 0
    with path.open("rb") as source:
        while True:
            line = source.readline(4 * 1024**2 + 1)
            if not line:
                break
            if len(line) > 4 * 1024**2 or not line.endswith(b"\n"):
                raise ValueError("partial or oversized journal record")
            row = json.loads(line)
            number += 1
            if row["sequence"] != number or row["previous_sha256"] != previous:
                raise ValueError("journal chain mismatch")
            previous = hashlib.sha256(line).hexdigest()
            yield row["value"]
