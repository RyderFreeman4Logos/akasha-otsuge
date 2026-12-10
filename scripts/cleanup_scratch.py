#!/usr/bin/env python3
"""Lease the native observer's TMPDIR and recover expired runs after a crash (Linux)."""

import argparse
import fcntl
import json
import os
from pathlib import Path
import re
import stat
import time
import uuid
from contextlib import contextmanager

OWNER = "spikes/measure.py"
GROUPS = Path("/sys/fs/cgroup")
BOOT = Path("/proc/sys/kernel/random/boot_id")
DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
RUN = re.compile(r"native-scratch-[0-9a-f]{32}")


def private_directory(path, create=False):
    if not path.is_absolute() or path.resolve() != path:
        raise ValueError(f"expected an absolute directory without symlinks: {path}")
    if create:
        path.mkdir(mode=0o700, exist_ok=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError(f"expected a private owned directory: {path}")


def identity(info):
    return [info.st_dev, info.st_ino]


def proc_stat(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    except (FileNotFoundError, ProcessLookupError):
        return None


def live_members(group):
    # A native worker can create another cgroup below the dedicated service.
    if not group.exists():
        return []
    result = []
    for directory, _, _ in os.walk(group, onerror=raise_error):
        for pid in (Path(directory) / "cgroup.procs").read_text().split():
            fields = proc_stat(pid)
            if fields and fields[0] not in {"Z", "X", "x"} and int(pid) != os.getpid():
                result.append(int(pid))
    return result


def raise_error(error):
    raise error


def mountinfo(text):
    def unescape(value):
        return re.sub(r"\\([0-7]{3})", lambda m: chr(int(m[1], 8)), value)
    for line in text.splitlines():
        left, right = line.split(" - ", 1)
        fields = left.split()
        yield fields[2], Path(unescape(fields[3])), Path(unescape(fields[4])), unescape(right)


def guard_consumers(path, *, deferred):
    # A bind from inside the payload may be mounted outside the payload or in
    # another user mount namespace. Compare filesystem roots as well as targets.
    local = list(mountinfo(Path("/proc/self/mountinfo").read_text()))
    device, origin, parent, _ = max((m for m in local if path.is_relative_to(m[2])),
                                    key=lambda m: len(m[2].parts))
    source = origin / path.relative_to(parent)
    uid = path.stat().st_uid
    seen = set()
    for proc in Path("/proc").glob("[0-9]*"):
        try:
            if proc.stat().st_uid != uid:
                continue
            fields = proc_stat(proc.name)
            if not fields or fields[0] in {"Z", "X", "x"}:
                continue
            # The owner still controls its dedicated service on normal exit. An
            # expired run requires a complete check of other same-user holders.
            try:
                links = [proc / "cwd", proc / "exe", proc / "root", *(proc / "fd").iterdir()]
                for link in links:
                    try:
                        if Path(os.readlink(link)).is_relative_to(path):
                            raise ValueError(f"scratch open by PID {proc.name}")
                    except FileNotFoundError:
                        continue
                if deferred:
                    for line in (proc / "maps").read_text(errors="surrogateescape").splitlines():
                        entry = line.split(maxsplit=5)
                        if len(entry) == 6 and Path(entry[5]).is_relative_to(path):
                            raise ValueError(f"scratch mapped by PID {proc.name}")
            except PermissionError:
                if deferred:
                    raise
            namespace = (proc / "ns/mnt").stat().st_ino
            try:
                key = (namespace, (proc / "root").stat().st_ino, (proc / "root").stat().st_dev)
            except PermissionError:
                if deferred:
                    raise
                key = (namespace, proc.name)
            if key in seen:
                continue
            mounts = (proc / "mountinfo").read_text()
            if not mounts:
                continue
        except (FileNotFoundError, ProcessLookupError):
            continue
        seen.add(key)
        for dev, root, target, options in mountinfo(mounts):
            if target.is_relative_to(path) or (dev == device and root.is_relative_to(source)):
                raise ValueError(f"mounted scratch: {target}")
            if options.startswith("overlay "):
                for option in options.split(" ", 2)[2].split(","):
                    key, _, value = option.partition("=")
                    if key in {"lowerdir", "upperdir", "workdir"} and any(
                        Path(p).is_relative_to(path) for p in value.split(":")
                    ):
                        raise ValueError("scratch backs a mounted overlay")


def mount_id(fd):
    for line in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines():
        if line.startswith("mnt_id:"):
            return line.split()[1]
    raise ValueError("cannot establish mount identity")


def tree(fd, expected_mount, remove):
    # Pin every directory before descent. A bind mount added after preflight
    # must not make deletion walk into a different tree.
    if mount_id(fd) != expected_mount or os.fstat(fd).st_ino == 256:
        raise ValueError("refusing a mount boundary or possible Btrfs subvolume")
    for name in os.listdir(fd):
        info = os.stat(name, dir_fd=fd, follow_symlinks=False)
        if stat.S_ISDIR(info.st_mode):
            child = os.open(name, DIRECTORY, dir_fd=fd)
            try:
                tree(child, expected_mount, remove)
            finally:
                os.close(child)
            if remove:
                os.rmdir(name, dir_fd=fd)
        elif remove:
            os.unlink(name, dir_fd=fd)


def finish(root, name, record, lease, *, apply, owned=False):
    payload = root / name
    result = dict(path=str(payload), removed=False)
    try:
        if (not RUN.fullmatch(name) or record["version"] != 1 or record["owner"] != OWNER
                or record["name"] != name or record["root"] != identity(root.stat())
                or record["uid"] != root.stat().st_uid or type(record["expires"]) is not int
                or type(record["pid"]) is not int or record["pid"] <= 0):
            raise ValueError("invalid scratch registration")
        group = Path(record["cgroup"])
        if group == GROUPS or not group.is_relative_to(GROUPS) or group.resolve() != group:
            raise ValueError("invalid service cgroup")
        if record["boot"] == BOOT.read_text().strip():
            if record["pid_namespace"] != Path("/proc/self/ns/pid").stat().st_ino:
                raise ValueError("different PID namespace")
            owner = proc_stat(record["pid"])
            if (not owned and owner and owner[0] not in {"Z", "X", "x"}
                    and owner[19] == record["start_ticks"]):
                raise ValueError("owner is alive")
            live = live_members(group)
            if live:
                return dict(result, live_pids=live, reason="service still has live processes")
        if not owned and time.time() < record["expires"]:
            raise ValueError("lease has not expired")
        if identity(lease.stat(follow_symlinks=False)) != record["lease"]:
            raise ValueError("lease identity changed")
        try:
            payload_id = identity(payload.lstat())
        except FileNotFoundError:
            if apply:
                lease.unlink()
            return dict(result, eligible=True, removed=apply, reason="payload already absent")
        if payload_id != record["payload"]:
            raise ValueError("payload identity changed")
        guard_consumers(payload, deferred=not owned)
        rootfd = os.open(root, DIRECTORY)
        try:
            if identity(os.fstat(rootfd)) != record["root"]:
                raise ValueError("root identity changed")
            fd = os.open(name, DIRECTORY, dir_fd=rootfd)
            try:
                if identity(os.fstat(fd)) != record["payload"]:
                    raise ValueError("payload identity changed")
                boundary = mount_id(rootfd)
                tree(fd, boundary, False)
                if apply:
                    tree(fd, boundary, True)
            finally:
                os.close(fd)
            if apply:
                if identity(os.stat(name, dir_fd=rootfd, follow_symlinks=False)) != record["payload"]:
                    raise ValueError("payload identity changed")
                os.rmdir(name, dir_fd=rootfd)
                lease.unlink()
        finally:
            os.close(rootfd)
        return dict(result, eligible=True, removed=apply)
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
        return dict(result, reason=str(error))


@contextmanager
def allocate(receipt, cgroup):
    root = Path(os.environ.get("AKASHA_SCRATCH_ROOT", receipt.resolve().parent / ".akasha-scratch"))
    if receipt.resolve().is_relative_to(root):
        raise ValueError("write the sample receipt outside the managed scratch root")
    ttl = int(os.environ.get("AKASHA_SCRATCH_TTL_SECONDS", 86400))
    if ttl < 0:
        raise ValueError("scratch TTL must be nonnegative")
    private_directory(root, create=True)
    registry = root / "leases"
    private_directory(registry, create=True)
    name = "native-scratch-" + uuid.uuid4().hex
    lease = registry / (name + ".json")
    with os.fdopen(os.open(lease, os.O_CREAT | os.O_EXCL | os.O_RDWR | os.O_NOFOLLOW, 0o600), "w+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        payload = root / name
        payload.mkdir(mode=0o700)
        now = int(time.time())
        record = dict(version=1, owner=OWNER, name=name, uid=os.getuid(), root=identity(root.stat()),
                      lease=identity(os.fstat(lock.fileno())), payload=identity(payload.lstat()),
                      pid=os.getpid(), start_ticks=proc_stat(os.getpid())[19], boot=BOOT.read_text().strip(),
                      pid_namespace=Path("/proc/self/ns/pid").stat().st_ino,
                      issue=os.environ.get("AKASHA_SCRATCH_ISSUE"), cgroup=str(cgroup),
                      receipt=str(receipt.resolve()), created=now, expires=now + ttl)
        json.dump(record, lock)
        lock.flush()
        os.fsync(lock)
        def release():
            return finish(root, name, record, lease, apply=True, owned=True)
        try:
            yield payload, release
        finally:
            if lease.exists():
                release()


def collect(root, apply=False):
    private_directory(root)
    registry = root / "leases"
    private_directory(registry)
    known = set()
    for lease in sorted(registry.iterdir()):
        name = lease.stem
        result = dict(path=str(lease), removed=False)
        try:
            if lease.suffix != ".json" or not RUN.fullmatch(name):
                raise ValueError("unrecognized lease")
            if not stat.S_ISREG(lease.lstat().st_mode):
                raise ValueError("invalid lease file")
            fd = os.open(lease, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
            with os.fdopen(fd, "rb") as lock:
                info = os.fstat(fd)
                if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1 or info.st_size > 16384:
                    raise ValueError("invalid lease file")
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    known.add(name)
                    yield dict(result, path=str(root / name), reason="lease locked")
                    continue
                record = json.load(lock)
                if identity(info) != record["lease"]:
                    raise ValueError("invalid lease identity")
                known.add(name)
                yield finish(root, name, record, lease, apply=apply)
        except (OSError, ValueError, TypeError, KeyError) as error:
            yield dict(result, reason=str(error))
    for entry in sorted(root.iterdir()):
        if entry != registry and entry.name not in known:
            yield dict(path=str(entry), removed=False, reason="unregistered")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--apply", action="store_true", help="remove eligible payloads (default: report only)")
    args = parser.parse_args()
    for row in collect(args.root, args.apply):
        print(json.dumps(row))


if __name__ == "__main__":
    main()
