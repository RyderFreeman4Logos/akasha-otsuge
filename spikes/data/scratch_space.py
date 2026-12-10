"""Check write headroom before admitting disk-heavy Linux benchmarks."""

import errno
import fcntl
import os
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


def available_bytes(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        stat = os.fstatvfs(fd)
        free = stat.f_bavail * stat.f_frsize
        # linux/btrfs.h: BTRFS_IOC_FS_INFO, DEV_INFO and GET_SUBVOL_INFO.
        try:
            info = fcntl.ioctl(fd, 0x8400941F, bytes(1024))
        except OSError as exc:
            if exc.errno == errno.ENOTTY:
                return free
            raise
        fs = BTRFS_SYSFS / str(uuid.UUID(bytes=info[16:32]))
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
            unallocated += total - used

        allocation = fs / "allocation"
        data = allocation / "data"
        metadata = allocation / "metadata"
        if not data.is_dir():
            data = metadata = allocation / "mixed"
        # Already allocated chunks can serve new writes even when the device
        # has little unallocated space. statvfs also accounts for RAID profiles.
        free = min(free, group_free(data) + unallocated)
        if group_free(metadata) < struct.unpack_from("=I", info, 32)[0]:
            # With exhausted metadata, the device must have room to allocate a chunk.
            # Aggregate free bytes cannot prove RAID placement on multiple devices.
            single = (metadata / "single").is_dir()
            duplicate = (metadata / "dup").is_dir()
            chunk_bytes = read_int(metadata, "chunk_size") * (2 if duplicate else 1)
            if len(devices) != 1 or not (single or duplicate) or unallocated < chunk_bytes:
                return 0

        groups = fs / "qgroups"
        if groups.is_dir():
            if read_int(groups, "inconsistent"):
                raise ValueError("Btrfs quota counters are inconsistent")
            subvolume = struct.unpack_from("=Q", fcntl.ioctl(fd, 0x81F8943C, bytes(504)))[0]
            leaf = groups / f"0_{subvolume}"
            limits = quota_free(leaf) if leaf.is_dir() else []
            # The kernel exposes counters in sysfs but not ancestry. Ask for
            # the applicable ancestors only when a higher-level group is limited.
            if any(read_int(q, "limit_flags") & 3 for q in groups.glob("[1-9]*_*")):
                output = subprocess.check_output(
                    ["btrfs", "qgroup", "show", "-F", "--raw", f"/proc/self/fd/{fd}"],
                    pass_fds=(fd,), text=True, timeout=15, env={**os.environ, "LC_ALL": "C"},
                )
                ids = [line.split()[0] for line in output.splitlines()
                       if line.lstrip()[:1].isdigit()]
                if f"0/{subvolume}" not in ids:
                    raise ValueError("Btrfs quota ancestry could not be verified")
                for group_id in ids:
                    level, number = group_id.split("/")
                    if not level.isdecimal() or not number.isdecimal():
                        raise ValueError("invalid Btrfs quota group")
                    if level != "0":
                        limits.extend(quota_free(groups / f"{level}_{number}"))
            free = min([free, *limits])
        return free
    finally:
        os.close(fd)
