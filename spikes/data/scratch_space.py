"""Check write headroom before admitting disk-heavy Linux benchmarks."""

from contextlib import contextmanager
import errno
import fcntl
import os
import re
from pathlib import Path
import struct
import subprocess
import uuid

BTRFS_SYSFS = Path("/sys/fs/btrfs")


def read_int(directory, name):
    return int((directory / name).read_text())


def group_free(group):
    used = sum(read_int(group, name) for name in (
        "bytes_used", "bytes_reserved", "bytes_may_use", "bytes_pinned", "bytes_readonly",
    ))
    zone = group / "bytes_zone_unusable"
    if zone.exists():
        used += int(zone.read_text())
    return max(0, read_int(group, "total_bytes") - used)


def quota_free(group):
    flags = read_int(group, "limit_flags")
    if not flags & 3:
        return []
    reserved = sum(read_int(group, key) for key in ("rsv_data", "rsv_meta_pertrans", "rsv_meta_prealloc"))
    return [max(0, read_int(group, "max_" + counter) - read_int(group, counter) - reserved)
            for bit, counter in [(1, "referenced"), (2, "exclusive")] if flags & bit]


def quota_ancestors(fd, subvolume_id):
    output = subprocess.check_output(
        ["btrfs", "qgroup", "show", "-F", "-p", "--raw", f"/proc/self/fd/{fd}"],
        pass_fds=(fd,), text=True, timeout=15, env={**os.environ, "LC_ALL": "C"}, stderr=subprocess.PIPE,
    )
    groups, parents = set(), set()
    for line in output.splitlines():
        line = line.strip()
        if not line or line.lower().startswith("qgroupid ") or not line.strip("- "):
            continue
        row = re.match(r"(\d+/\d+)\s+\d+\s+\d+\s+(-+|\d+/\d+(?:,\d+/\d+)*)(?:\s|$)", line)
        if not row:
            raise ValueError("unrecognized Btrfs quota ancestry row")
        groups.add(row[1])
        if row[2].strip("-"):
            parents.update(row[2].split(","))
    if f"0/{subvolume_id}" not in groups or not parents.issubset(groups):
        raise ValueError("incomplete Btrfs quota ancestry")
    return groups


def daemon_path(root, path, *, existing_directory=False):
    # An absolute symlink below /proc/PID/root otherwise jumps to the caller's mounts.
    for _ in range(41):
        resolved = Path("/")
        parts = path.parts[1:]
        for i, part in enumerate(parts):
            if part == "..":
                resolved = resolved.parent
                continue
            resolved = resolved / part
            entry = root / resolved.relative_to("/")
            if entry.is_symlink():
                path = resolved.parent.joinpath(entry.readlink(), *parts[i + 1 :])
                break
            if existing_directory and not entry.is_dir():
                raise NotADirectoryError(entry)
        else:
            return resolved
    raise ValueError("too many symlinks in daemon storage path")


def mount_id(fd):
    return next(line.split()[1] for line in Path(f"/proc/self/fdinfo/{fd}").read_bytes().splitlines()
                if line.startswith(b"mnt_id:"))


@contextmanager
def sysfs_counters(fs):
    # Pin the directory actually opened, even if a parent overmount hides an
    # older, deeper sysfs mount still listed in this namespace's mountinfo.
    fd = os.open(fs, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        expected = mount_id(fd)
        verified = False
        for line in Path("/proc/self/mountinfo").read_bytes().splitlines():
            before, _, after = line.partition(b" - ")
            fields = before.split()
            path = Path(os.fsdecode(fields[4]))
            if fields[0] == expected:
                origin = Path(os.fsdecode(fields[3])) / fs.relative_to(path)
                verified = after.split()[0] == b"sysfs" and origin == Path("/fs/btrfs") / fs.name
            elif path != fs and path.is_relative_to(fs):
                raise ValueError("Btrfs counter subtree is overmounted")
        if not verified:
            raise ValueError("Btrfs counters are not visible in kernel sysfs")
        yield Path(f"/proc/self/fd/{fd}")
    finally:
        os.close(fd)


def verify_upper(fd, merged, overlay_mount, root_fd):
    # The process root itself is a procfs link. daemon_path already resolved
    # every component below it using the target's namespace.
    view = os.open(merged, os.O_PATH | os.O_DIRECTORY)
    try:
        if mount_id(view) != overlay_mount or os.fstatvfs(view).f_fsid != os.fstatvfs(fd).f_fsid:
            raise ValueError("cannot verify writable overlay upper directory identity")
        if os.fstat(view).st_ino == os.fstat(fd).st_ino:
            return
        # OverlayFS may synthesize the inode of a directory present in both
        # layers. Only a descendant in the verified Btrfs quota domain is safe.
        if root_fd is not None and os.fstat(fd).st_dev == os.fstat(root_fd).st_dev:
            try:
                root = fcntl.ioctl(root_fd, 0x81F8943C, bytes(504))
                child = fcntl.ioctl(fd, 0x81F8943C, bytes(504))
            except OSError as exc:
                if exc.errno != errno.ENOTTY:
                    raise
            else:
                if root[:8] == child[:8] and root[296:312] == child[296:312]:
                    return
        raise ValueError("cannot verify writable overlay upper directory identity")
    finally:
        os.close(view)


def overlay_available(fd, proc, visible, seen, free):
    current_mount = mount_id(fd)
    if current_mount in seen:
        raise ValueError("overlay scratch backing path is cyclic or hidden")
    for line in (proc / "mountinfo").read_bytes().splitlines():
        before, _, after = line.partition(b" - ")
        fields = before.split()
        if fields[0] != current_mount:
            continue
        kind, _, options = after.split(maxsplit=2)
        if kind == b"btrfs":
            raise ValueError("Btrfs accounting ioctl unavailable")
        if kind != b"overlay":
            return free
        def decode(raw):
            return Path(os.fsdecode(re.sub(rb"\\([0-7]{3})", lambda m: bytes([int(m[1], 8)]), raw)))
        # mountinfo escapes option delimiters as octal when showing overlay paths.
        upper = next((decode(o[9:]) for o in options.split(b",") if o.startswith(b"upperdir=")), None)
        if upper is None or not upper.is_absolute() or ".." in upper.parts:
            raise ValueError("writable overlay upper directory unavailable")
        upper = daemon_path(proc / "root", upper, existing_directory=True)
        mountpoint, mountroot = decode(fields[4]), decode(fields[3])
        visible = daemon_path(proc / "root", visible, existing_directory=True)
        inside_mount = visible.relative_to(mountpoint)
        upper_origin = upper / mountroot.relative_to("/")
        suffix = upper_origin.relative_to("/") / inside_mount
        directory = os.open(proc / "root", os.O_RDONLY | os.O_DIRECTORY)
        root_fd = None
        upper_mount = None
        try:
            resolved = Path("/")
            for n, part in enumerate(suffix.parts):
                try:
                    child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=directory)
                except FileNotFoundError:
                    if n < len(upper_origin.parts) - 1:
                        raise ValueError("overlay upper directory is hidden in its mount namespace") from None
                    break  # A lower-only directory will copy up on its nearest existing upper parent.
                os.close(directory)
                directory = child
                resolved = resolved / part
                if resolved == upper:
                    upper_mount = mount_id(directory)
                elif upper_mount is not None and mount_id(directory) != upper_mount:
                    raise ValueError("overlay upper directory is overmounted")
                # A mounted-over upper can have the same free-space geometry.
                # Check the kernel-visible overlay object at the root and through
                # existing copy-ups, before using a candidate quota or device.
                if resolved.is_relative_to(upper_origin):
                    merged = mountpoint / resolved.relative_to(upper_origin)
                    verify_upper(directory, proc / "root" / merged.relative_to("/"), current_mount, root_fd)
                    if resolved == upper_origin:
                        root_fd = os.dup(directory)
            if root_fd is None or upper_mount is None:
                raise ValueError("overlay upper directory is hidden in its mount namespace")
            endpoint = os.open(proc / "root" / visible.relative_to("/"), os.O_PATH | os.O_DIRECTORY)
            try:
                if mount_id(endpoint) != current_mount or not os.path.samestat(os.fstat(fd), os.fstat(endpoint)):
                    raise ValueError("overlay target changed during accounting")
            finally:
                os.close(endpoint)
            return min(free, fd_available(directory, proc, resolved, seen | {current_mount}))
        finally:
            if root_fd is not None:
                os.close(root_fd)
            os.close(directory)
    raise ValueError("scratch mount is not visible in its namespace")


def available_bytes(path):
    path = Path(path).absolute()
    parts = path.parts
    if len(parts) >= 4 and parts[1] == "proc" and parts[3] == "root":
        proc = Path("/proc") / parts[2]
        visible = Path("/", *parts[4:])
    else:
        proc = Path("/proc/self")
        visible = path.resolve(strict=True)
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        return fd_available(fd, proc, visible, set())
    finally:
        os.close(fd)


def fd_available(fd, proc, visible, seen):
    stat = os.fstatvfs(fd)
    if stat.f_flag & os.ST_RDONLY:
        return 0
    free = stat.f_bavail * stat.f_frsize
    # linux/btrfs.h: BTRFS_IOC_FS_INFO, DEV_INFO and GET_SUBVOL_INFO.
    try:
        info = fcntl.ioctl(fd, 0x8400941F, bytes(1024))
    except OSError as exc:
        if exc.errno == errno.ENOTTY:
            return overlay_available(fd, proc, visible, seen, free)
        raise
    subvolume = fcntl.ioctl(fd, 0x81F8943C, bytes(504))
    # GET_SUBVOL_INFO exposes the on-disk root flags. A snapshot can be
    # read-only inside a writable mount and lack statvfs ST_RDONLY.
    if struct.unpack_from("=Q", subvolume, 288)[0] & 1:
        return 0
    fs = BTRFS_SYSFS / str(uuid.UUID(bytes=info[16:32]))
    with sysfs_counters(fs) as counters:
        return btrfs_available(fd, counters, info, subvolume, free)


def btrfs_available(fd, fs, info, subvolume, free):
    devices = list((fs / "devinfo").iterdir())
    if len(devices) != struct.unpack_from("=Q", info, 8)[0]:
        raise ValueError("Btrfs device set changed during scratch preflight")
    unallocated = 0
    for device in devices:
        if read_int(device, "missing") or not read_int(device, "writeable"):
            continue
        args = bytearray(4096)
        struct.pack_into("=Q", args, 0, int(device.name))
        fcntl.ioctl(fd, 0xD000941E, args)
        used, total = struct.unpack_from("=QQ", args, 24)
        # A single-data chunk needs space on one writable device; summing
        # fragments across devices cannot establish that placement.
        unallocated = max(unallocated, total - used)

    allocation = fs / "allocation"
    data = allocation / "data"
    metadata = allocation / "metadata"
    if not data.is_dir():
        data = metadata = allocation / "mixed"
    # Already allocated chunks can serve new writes even when the device
    # has little unallocated space. statvfs also accounts for RAID profiles.
    if group_free(metadata) < struct.unpack_from("=I", info, 32)[0]:
        # With exhausted metadata, the device must have room to allocate a chunk.
        # Aggregate free bytes cannot prove RAID placement on multiple devices.
        single = (metadata / "single").is_dir()
        duplicate = (metadata / "dup").is_dir()
        chunk_bytes = read_int(metadata, "chunk_size") * (2 if duplicate else 1)
        if len(devices) != 1 or not (single or duplicate) or unallocated < chunk_bytes:
            return 0
        unallocated -= chunk_bytes
    profiles = {entry.name for entry in data.iterdir() if entry.is_dir()}
    if len(devices) == 1 and profiles == {"dup"}:
        unallocated //= 2
    elif len(devices) != 1 or profiles != {"single"}:
        # Per-device totals alone cannot establish usable chunk placement on
        # multiple devices, even for a single-profile data block group.
        unallocated = 0
    free = min(free, group_free(data) + unallocated)

    groups = fs / "qgroups"
    # The kernel creates the qgroups directory when enabling quotas. Enumerate
    # the verified FSID directory so permission and other I/O errors propagate.
    if groups in fs.iterdir():
        if read_int(groups, "inconsistent"):
            raise ValueError("Btrfs quota counters are inconsistent")
        subvolume_id = struct.unpack_from("=Q", subvolume)[0]
        leaf = groups / f"0_{subvolume_id}"
        limits = quota_free(leaf)
        # The kernel exposes counters in sysfs but not ancestry. Ask for
        # the applicable ancestors only when a higher-level group is limited.
        higher = [q for q in groups.iterdir() if re.fullmatch(r"[1-9][0-9]*_[0-9]+", q.name)
                  and read_int(q, "limit_flags") & 3]
        if higher:
            try:
                ids = quota_ancestors(fd, subvolume_id)
                higher = [q for q in higher if q.name.replace("_", "/") in ids]
            except (OSError, subprocess.SubprocessError, ValueError):
                # Every possible parent's headroom bounds an unverified ancestry.
                pass
            for parent in higher:
                limits.extend(quota_free(parent))
        free = min([free, *limits])
    return free
