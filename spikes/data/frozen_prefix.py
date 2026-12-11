"""Expose fixed, read-leased inputs to the unchanged frozen corpus preparer."""
from contextlib import ExitStack, contextmanager
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import signal
import stat
import sys
import tempfile


@contextmanager
def frozen_inputs(directory, manifest, expected_digest):
    with ExitStack() as handles, tempfile.TemporaryDirectory(prefix="akasha-prefix-", dir=os.environ.get("RUNTIME_DIRECTORY")) as view:
        def pin(path):
            fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
            handles.callback(os.close, fd)
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise ValueError("frozen prefix input must be a regular file")
            fcntl.fcntl(fd, fcntl.F_SETLEASE, fcntl.F_RDLCK)
            return Path(f"/proc/self/fd/{fd}")

        frozen_manifest = pin(manifest)
        with frozen_manifest.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != expected_digest:
                raise ValueError("frozen prefix manifest changed")
            stream.seek(0)
            files = json.load(stream)["corpus"]["inputs"]
        view = Path(view)
        for item in files:
            name = item["file"]
            if not re.fullmatch(r"(?:vectors|text)-[0-9]{5}\.parquet", name):
                raise ValueError("unexpected frozen shard name")
            try:
                source = pin(directory / name)
            except OSError as error:
                if error.errno not in {errno.ENOENT, errno.EAGAIN, errno.EACCES, errno.EPERM, errno.EOPNOTSUPP}:
                    raise
                continue  # Required, unavailable shards fail the preparer's checksum check.
            (view / name).symlink_to(source)
        yield view, frozen_manifest


if __name__ == "__main__":
    _, directory, manifest, checksum = sys.argv
    # A conflicting writer must end the replay before the kernel releases its lease.
    signal.signal(signal.SIGIO, signal.SIG_DFL)
    with frozen_inputs(Path(directory), Path(manifest), checksum) as (view, frozen):
        preparer = Path(__file__).with_name("prepare_corpus.py")
        sys.argv = [str(preparer), "stream", str(view), str(frozen)]
        runpy.run_path(str(preparer), run_name="__main__")
