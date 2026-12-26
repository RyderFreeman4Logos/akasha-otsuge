#!/usr/bin/env python3
"""Lease the native observer's TMPDIR and recover expired runs after a crash (Linux)."""

import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import re
import stat
import time
import uuid
from collections import namedtuple
from contextlib import ExitStack, contextmanager

OWNER = "spikes/measure.py"
REGISTRATION = "user.akasha.native-scratch-id"
GROUPS = Path("/sys/fs/cgroup")
BOOT = Path("/proc/sys/kernel/random/boot_id")
DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
RUN = re.compile(r"native-scratch-[0-9a-f]{32}")
UNLINKED_PREFIX = b'{"unlinked": '


def private_directory(path, create=False):
    if not path.is_absolute() or path.resolve() != path:
        raise ValueError(f"expected an absolute directory without symlinks: {path}")
    if create:
        path.mkdir(mode=0o700, exist_ok=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError(f"expected a private owned directory: {path}")


def identity(ref, *, dir_fd=None):
    # Linux may assign a different st_dev when a Btrfs subvolume is remounted.
    # statfs fsid identifies its persistent filesystem/subvolume.
    if isinstance(ref, int):
        return [os.fstatvfs(ref).f_fsid, os.fstat(ref).st_ino]
    fd = os.open(ref, os.O_PATH | os.O_NOFOLLOW, dir_fd=dir_fd)
    try:
        return identity(fd)
    finally:
        os.close(fd)


def proc_stat(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text(errors="surrogateescape").rsplit(")", 1)[1].split()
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


Mount = namedtuple("Mount", "id device root target fstype options")


def mountinfo(path):
    def unescape(value):
        return re.sub(r"\\([0-7]{3})", lambda m: chr(int(m[1], 8)), value)
    for line in path.read_text(errors="surrogateescape").splitlines():
        left, right = line.split(" - ", 1)
        fields = left.split()
        fstype, _, options = right.split(maxsplit=2)
        yield Mount(fields[0], fields[2], Path(unescape(fields[3])), Path(unescape(fields[4])),
                    fstype, unescape(options))


def active_mount(fd):
    expected = mount_id(fd)
    for mount in mountinfo(Path("/proc/self/mountinfo")):
        if mount.id == expected:
            return mount
    raise ValueError("active scratch mount not visible")


def check_mounts(mounts, path, mount, proc, *, deferred):
    source = mount.root / path.relative_to(mount.target)
    info = path.stat()
    ancestors = {parent_info.st_ino for parent in path.parents
                 if (parent_info := parent.stat()).st_dev == info.st_dev}
    refs = set()
    aliases = {m.target / source.relative_to(m.root) for m in mounts
               if m.device == mount.device and source.is_relative_to(m.root)}
    aliases.add(path)
    for m in mounts:
        bound_root = m.root == source.parent and m.target / path.name != path
        if (m.device == mount.device and (m.root.is_relative_to(source) or bound_root)
                or any(m.target.is_relative_to(alias) for alias in aliases)):
            raise ValueError(f"mounted scratch: {m.target}")
        if m.fstype == "overlay":
            for option in m.options.split(","):
                key, _, value = option.partition("=")
                if key not in {"lowerdir", "upperdir", "workdir"}:
                    continue
                for part in value.split(":"):
                    layer = Path(part)
                    if not layer.is_absolute() or ".." in layer.parts:
                        raise ValueError("cannot resolve overlay backing path")
                    if any(layer.is_relative_to(alias) or alias.is_relative_to(layer) for alias in aliases):
                        raise ValueError("scratch backs a mounted overlay")
                    try:
                        backing = (proc / "root" / layer.relative_to("/")).stat()
                    except (FileNotFoundError, PermissionError):
                        if deferred:
                            raise ValueError("cannot verify overlay backing directory") from None
                        continue
                    if backing.st_dev == info.st_dev:
                        if backing.st_ino in ancestors:
                            raise ValueError("scratch backs a mounted overlay")
                        refs.add(backing.st_ino)
    return refs


def descriptor_inodes(proc, device, owner_fd):
    # Compare actual kernel objects so aliases and hard links cannot hide a holder.
    for link in [proc / "cwd", proc / "exe", proc / "root", *(proc / "fd").iterdir()]:
        if proc.name == str(os.getpid()) and link == proc / "fd" / str(owner_fd):
            continue  # The observer itself pins the original directory until release.
        try:
            info = link.stat()
        except (FileNotFoundError, ProcessLookupError):
            continue
        if info.st_dev == device:
            yield info.st_ino


def mapped_inodes(proc, devices):
    for line in (proc / "maps").read_bytes().splitlines():
        fields = line.split(maxsplit=5)
        if len(fields) >= 5 and fields[4] != b"0":
            major, minor = fields[3].split(b":")
            if os.makedev(int(major, 16), int(minor, 16)) in devices:
                yield int(fields[4])


def guard_consumers(path, mount, *, deferred, owner_fd=None):
    info = path.stat()
    refs = set()
    proc_devices = {info.st_dev}
    if mount.fstype == "btrfs":
        # Locks and maps can report the filesystem device while stat reports the subvolume.
        proc_devices.add(os.makedev(*map(int, mount.device.split(":"))))
    for line in Path("/proc/locks").read_text().splitlines():
        fields = line.replace(" -> ", " ").split()
        major, minor, inode = fields[5].split(":")
        if os.makedev(int(major, 16), int(minor, 16)) in proc_devices:
            refs.add(int(inode))
    seen = set()
    for process in Path("/proc").glob("[0-9]*"):
        try:
            if process.stat().st_uid != info.st_uid:
                continue
            tasks = list((process / "task").iterdir()) if deferred else [process]
        except (FileNotFoundError, ProcessLookupError):
            continue
        for proc in tasks:
            try:
                fields = proc_stat(proc.name)
                if not fields or fields[0] in {"Z", "X", "x"}:
                    continue
                # A mapping can outlive its descriptor. Either table may be inaccessible.
                try:
                    refs.update(mapped_inodes(proc, proc_devices))
                except (FileNotFoundError, PermissionError) as error:
                    if deferred:
                        fields = proc_stat(proc.name)
                        if not fields or fields[0] in {"Z", "X", "x"}:
                            continue
                        raise ValueError(f"cannot inspect process mappings: {error}") from error
                try:
                    refs.update(descriptor_inodes(proc, info.st_dev, owner_fd))
                    namespace = (proc / "ns/mnt").stat().st_ino
                    proc_root = (proc / "root").stat()
                    key = (namespace, proc_root.st_dev, proc_root.st_ino)
                except PermissionError:
                    if deferred:
                        fields = proc_stat(proc.name)
                        if not fields or fields[0] in {"Z", "X", "x"}:
                            continue
                        raise
                    # The allocating observer owns the dedicated cgroup. Still
                    # inspect readable mountinfo when ptrace hides ns/mnt or fds.
                    key = (proc.name,)
                if key not in seen:
                    try:
                        mounts = list(mountinfo(proc / "mountinfo"))
                    except OSError as exc:
                        if exc.errno not in {errno.EACCES, errno.EPERM, errno.EINVAL}:
                            raise
                        # procfs can return EINVAL after an exiting task drops
                        # its mount namespace before /proc/PID/stat shows Z.
                        fields = proc_stat(proc.name)
                        if deferred and fields and fields[0] not in {"Z", "X", "x"}:
                            raise
                        continue
                    refs.update(check_mounts(mounts, path, mount, proc, deferred=deferred))
                    seen.add(key)
            except (FileNotFoundError, ProcessLookupError):
                continue
    return refs


def mount_id(fd):
    for line in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines():
        if line.startswith("mnt_id:"):
            return line.split()[1]
    raise ValueError("cannot establish mount identity")


def pin_empty(path, parent_fd, handles):
    """Do not adopt an existing tree swapped in between mkdir and open."""
    fd = os.open(path.name, DIRECTORY, dir_fd=parent_fd)
    handles.callback(os.close, fd)
    info = os.fstat(fd)
    if (info.st_uid != os.getuid() or info.st_mode & 0o077
            or info.st_dev != os.fstat(parent_fd).st_dev or mount_id(fd) != mount_id(parent_fd)
            or identity(path.parent) != identity(parent_fd)
            or identity(path.name, dir_fd=parent_fd) != identity(fd)):
        raise ValueError(f"new scratch directory identity changed: {path}")
    with os.scandir(fd) as entries:
        if next(entries, None) is not None:
            raise ValueError(f"expected an empty scratch directory: {path}")
    return fd


def tree(fd, mount, device, refs, remove):
    # Pin every directory before descent. A bind mount added after preflight
    # must not make deletion walk into a different tree.
    info = os.fstat(fd)
    if mount_id(fd) != mount.id or info.st_dev != device or (mount.fstype == "btrfs" and info.st_ino == 256):
        raise ValueError("refusing a mount boundary or possible Btrfs subvolume")
    if info.st_ino in refs:
        raise ValueError("scratch directory is in use")
    # On Btrfs a pinned directory can retain its opening view until rewound.
    os.lseek(fd, 0, os.SEEK_SET)
    entries = os.listdir(fd)
    if entries and (os.fstatvfs(fd).f_flag & os.ST_RDONLY or not os.access(".", os.W_OK | os.X_OK, dir_fd=fd, effective_ids=True)):
        raise ValueError("scratch directory is not writable")
    for name in entries:
        info = os.stat(name, dir_fd=fd, follow_symlinks=False)
        if info.st_dev != device:
            raise ValueError("refusing a mounted scratch entry")
        if info.st_ino in refs:
            raise ValueError("scratch object is open, mapped or locked")
        if stat.S_ISDIR(info.st_mode):
            child = os.open(name, DIRECTORY, dir_fd=fd)
            try:
                tree(child, mount, device, refs, remove)
            finally:
                os.close(child)
            if remove:
                os.rmdir(name, dir_fd=fd)
        elif remove:
            os.unlink(name, dir_fd=fd)


def verify_lease_header(lease_fd, record):
    if os.fstat(lease_fd).st_nlink != 1:
        raise ValueError("unexpected scratch lease link count")
    flag = record["unlinked"]
    if (type(flag) is not int or flag not in (0, 1)
            or os.pread(lease_fd, len(UNLINKED_PREFIX) + 2, 0) != UNLINKED_PREFIX + str(flag).encode() + b","):
        raise ValueError("unexpected scratch lease header")


def forget_lease(rootfd, lease, record, result, lease_fd):
    # A missing pathname alone cannot distinguish a rename from our own rmdir.
    # Change just the reserved digit in the locked file, even without xattrs.
    if record["version"] == 2:
        result["payload_unlinked"] = True
        if not record["unlinked"]:
            verify_lease_header(lease_fd, record)
            if os.pwrite(lease_fd, b"1", len(UNLINKED_PREFIX)) != 1:
                raise OSError("could not record scratch removal")
            os.fsync(lease_fd)
    os.fsync(rootfd)
    result.update(removed=True, lease_retirement_confirmed=False)
    registry = os.open("leases", DIRECTORY, dir_fd=rootfd)
    try:
        if identity(lease.name, dir_fd=registry) != record["lease"]:
            raise ValueError("lease identity changed")
        os.unlink(lease.name, dir_fd=registry)
        os.fsync(registry)
        result["lease_retirement_confirmed"] = True
    finally:
        os.close(registry)


def finish(root, name, record, lease, *, apply, lease_fd, owner_fd=None):
    owned = owner_fd is not None
    payload = root / name
    result = dict(path=str(payload), removed=False)
    try:
        if (not RUN.fullmatch(name) or record["owner"] != OWNER
                or type(record["version"]) is not int or record["version"] not in (1, 2)
                or record["name"] != name or record["root"] != identity(root)
                or record["uid"] != root.stat().st_uid or type(record["expires"]) is not int
                or type(record["pid"]) is not int or record["pid"] <= 0):
            raise ValueError("invalid scratch registration")
        if record["version"] == 2:
            verify_lease_header(lease_fd, record)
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
        if identity(lease) != record["lease"]:
            raise ValueError("lease identity changed")
        rootfd = os.open(root, DIRECTORY)
        try:
            if identity(rootfd) != record["root"]:
                raise ValueError("root identity changed")
            try:
                payload_id = identity(name, dir_fd=rootfd)
            except FileNotFoundError:
                if owned and os.fstat(owner_fd).st_nlink:
                    raise ValueError("scratch directory still linked at another path") from None
                if not owned and record["version"] == 2 and not record["unlinked"]:
                    raise ValueError("scratch directory missing without removal confirmation") from None
                if apply:
                    forget_lease(rootfd, lease, record, result, lease_fd)
                return dict(result, eligible=True, removed=apply, reason="payload already absent")
            if payload_id != record["payload"]:
                raise ValueError("payload identity changed")
            mount = active_mount(rootfd)
            refs = guard_consumers(payload, mount, deferred=not owned, owner_fd=owner_fd)
            fd = os.open(name, DIRECTORY, dir_fd=rootfd)
            try:
                if identity(fd) != record["payload"]:
                    raise ValueError("payload identity changed")
                token = record["registration"]
                if token is None:
                    if not owned or identity(owner_fd) != identity(fd):
                        raise ValueError("original directory cannot be verified without its owner")
                elif (not isinstance(token, str) or not re.fullmatch(r"[0-9a-f]{32}", token)
                      or os.getxattr(fd, REGISTRATION) != token.encode("ascii")):
                    raise ValueError("scratch registration marker changed")
                device = os.fstat(rootfd).st_dev
                tree(fd, mount, device, refs, False)
                if apply:
                    tree(fd, mount, device, refs, True)
                    if identity(name, dir_fd=rootfd) != record["payload"]:
                        raise ValueError("payload identity changed")
                    os.rmdir(name, dir_fd=rootfd)
                    if os.fstat(fd).st_nlink:
                        raise ValueError("scratch directory still linked after rmdir")
                    forget_lease(rootfd, lease, record, result, lease_fd)
            finally:
                os.close(fd)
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
    issue = os.environ.get("AKASHA_SCRATCH_ISSUE")
    if issue and len(os.fsencode(issue)) > 256:
        raise ValueError("scratch issue label exceeds 256 bytes")
    if ttl < 0:
        raise ValueError("scratch TTL must be nonnegative")
    private_directory(root, create=True)
    registry = root / "leases"
    private_directory(registry, create=True)
    name = "native-scratch-" + uuid.uuid4().hex
    lease = registry / (name + ".json")
    lease_fd = os.open(lease, os.O_CREAT | os.O_EXCL | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(lease_fd, "w+") as lock, ExitStack() as handles, ExitStack() as rollback:
        owner_fd = None

        @rollback.push
        def undo_registration(_kind, failure, _traceback):
            try:
                if owner_fd is not None:
                    if identity(name, dir_fd=parent_fd) != identity(owner_fd):
                        raise ValueError(f"scratch directory changed: {payload}")
                    os.rmdir(name, dir_fd=parent_fd)
                if identity(lease) != identity(lock.fileno()):
                    raise ValueError(f"scratch lease changed: {lease}")
                lease.unlink()
            except (ValueError, OSError) as error:
                if failure is None:
                    raise
                failure.add_note(f"scratch rollback incomplete: {error}")

        fcntl.flock(lock, fcntl.LOCK_EX)
        payload = root / name
        parent_fd = os.open(root, DIRECTORY)
        handles.callback(os.close, parent_fd)
        os.mkdir(name, 0o700, dir_fd=parent_fd)
        owner_fd = pin_empty(payload, parent_fd, handles)
        token = uuid.uuid4().hex
        try:
            os.setxattr(owner_fd, REGISTRATION, token.encode("ascii"), os.XATTR_CREATE)
            os.fsync(owner_fd)
        except OSError as exc:
            if exc.errno not in {errno.EOPNOTSUPP, errno.EACCES, errno.EPERM}:
                raise
            # Without user xattrs only the live observer can prove this inode
            # has not been recycled, using its continuously held descriptor.
            token = None
        now = int(time.time())
        record = dict(unlinked=0, version=2, owner=OWNER, name=name, uid=os.getuid(), root=identity(root),
                      lease=identity(lock.fileno()), payload=identity(owner_fd), registration=token,
                      pid=os.getpid(), start_ticks=proc_stat(os.getpid())[19], boot=BOOT.read_text().strip(),
                      pid_namespace=Path("/proc/self/ns/pid").stat().st_ino,
                      issue=issue, cgroup=str(cgroup),
                      receipt=str(receipt.resolve()), created=now, expires=now + ttl)
        json.dump(record, lock)
        lock.flush()
        os.fsync(lock)
        # The worker can now create large files. Persist their registration first.
        for directory in (registry, root, root.parent):
            fd = os.open(directory, DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)

        rollback.pop_all()

        cleanup = None

        def release():
            nonlocal cleanup
            if cleanup is None:
                cleanup = finish(root, name, record, lease, apply=True, lease_fd=lock.fileno(), owner_fd=owner_fd)
            return cleanup
        try:
            yield payload, release
        except BaseException:
            if token is None:  # Only this live descriptor can prove ownership.
                release()
            raise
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
            fd = os.open(lease, (os.O_RDWR if apply else os.O_RDONLY) | os.O_NOFOLLOW | os.O_NONBLOCK)
            with os.fdopen(fd, "rb") as lock:
                info = os.fstat(fd)
                if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1 or info.st_size > 65536:
                    raise ValueError("invalid lease file")
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    known.add(name)
                    yield dict(result, path=str(root / name), reason="lease locked")
                    continue
                record = json.load(lock)
                if identity(fd) != record["lease"]:
                    raise ValueError("invalid lease identity")
                known.add(name)
                yield finish(root, name, record, lease, apply=apply, lease_fd=fd)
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
