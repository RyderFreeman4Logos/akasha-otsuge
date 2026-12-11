from pathlib import Path
import errno
import struct
import tempfile
import unittest
from unittest.mock import patch
import uuid

from spikes.data import scratch_space as space


class ScratchSpace(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.fsid = uuid.uuid4()
        self.fs = self.root / str(self.fsid)
        self.raw_free = 10
        self.root_flags = 0
        self.files("devinfo/1", missing=0, writeable=1)
        for kind in ("data", "metadata"):
            self.files(f"allocation/{kind}", total_bytes=1000, bytes_used=100,
                       bytes_reserved=10, bytes_may_use=20, bytes_readonly=30, bytes_pinned=40)
        (self.fs / "allocation/data/single").mkdir()
        self.files("allocation/metadata", chunk_size=16)
        (self.fs / "allocation/metadata/dup").mkdir()
        self.enterContext(patch.object(space, "BTRFS_SYSFS", self.root))
        self.verify_sysfs = space.verify_sysfs
        self.enterContext(patch.object(space, "verify_sysfs"))
        self.ioctl = self.enterContext(patch.object(space.fcntl, "ioctl", side_effect=self.kernel))

    def files(self, group, **values):
        path = self.fs / group
        path.mkdir(parents=True, exist_ok=True)
        for name, value in values.items():
            (path / name).write_text(str(value))

    def kernel(self, fd, op, arg):
        if op == 0x8400941F:
            return struct.pack("=QQ16sI", 1, len(list((self.fs / "devinfo").iterdir())), self.fsid.bytes, 4) + bytes(988)
        if op == 0xD000941E:
            device = struct.unpack_from("=Q", arg)[0]
            free = self.raw_free if device == 1 else 50
            struct.pack_into("=QQ", arg, 24, 100 - free, 100)
            return 0
        self.assertEqual(op, 0x81F8943C)
        return struct.pack("=Q280xQ208x", 256, self.root_flags)

    def test_already_allocated_space_and_metadata_exhaustion(self):
        self.assertEqual(space.available_bytes(self.root), 810)
        self.files("allocation/metadata", total_bytes=201)
        self.assertEqual(space.available_bytes(self.root), 0)
        self.raw_free = 40
        self.assertEqual(space.available_bytes(self.root), 808)

    def test_unallocated_dup_and_raid_space_is_not_linear(self):
        self.raw_free = 32
        self.files("allocation/data", total_bytes=200)
        (self.fs / "allocation/data/single").rename(self.fs / "allocation/data/dup")
        self.assertEqual(space.available_bytes(self.root), 16)
        (self.fs / "allocation/data/dup").rename(self.fs / "allocation/data/raid1")
        self.assertEqual(space.available_bytes(self.root), 0)

    def test_multi_device_single_excludes_unverified_chunk_placement(self):
        self.files("devinfo/2", missing=0, writeable=1)
        self.files("allocation/data", total_bytes=230)
        self.assertEqual(space.available_bytes(self.root), 30)
        self.files("devinfo/2", writeable=0)
        self.assertEqual(space.available_bytes(self.root), 30)

    def test_quota_uses_outstanding_reservations_and_applicable_ancestors(self):
        self.files("qgroups", inconsistent=0)
        self.files("qgroups/0_256", limit_flags=1, referenced=80, max_referenced=100,
                   rsv_data=6, rsv_meta_pertrans=1, rsv_meta_prealloc=1)
        self.assertEqual(space.available_bytes(self.root), 12)
        self.files("qgroups/1_5", limit_flags=2, exclusive=90, max_exclusive=100,
                   rsv_data=1, rsv_meta_pertrans=1, rsv_meta_prealloc=1)
        self.files("qgroups/1_6", limit_flags=2)
        with patch.object(space.subprocess, "check_output", return_value=" 0/256 ...\n 1/5 ..."):
            self.assertEqual(space.available_bytes(self.root), 7)
        self.files("qgroups", inconsistent=1)
        with self.assertRaisesRegex(ValueError, "inconsistent"):
            space.available_bytes(self.root)

    def test_missing_leaf_in_enabled_quota_tree_is_not_unlimited(self):
        self.files("qgroups", inconsistent=0)
        with self.assertRaises(FileNotFoundError):
            space.available_bytes(self.root)

    def test_unprivileged_quota_probe_honors_every_possible_parent(self):
        self.files("qgroups", inconsistent=0)
        self.files("qgroups/0_256", limit_flags=0)
        for group, limit in [("1_2", 40), ("1_3", 80)]:
            self.files(f"qgroups/{group}", limit_flags=1, max_referenced=limit, referenced=5,
                       rsv_data=1, rsv_meta_pertrans=1, rsv_meta_prealloc=1)
        with patch.object(space.subprocess, "check_output", side_effect=PermissionError()):
            self.assertEqual(space.available_bytes(self.root), 32)

    def test_writable_overlay_follows_the_existing_upper_ancestor_in_its_namespace(self):
        proc = self.root / "proc"
        proc.mkdir()
        (proc / "root").symlink_to(self.root)
        upper = self.root / "upper"
        upper.mkdir()
        (upper / "inside").mkdir()
        lower_only = self.root / "overlay/inside/lower-only"
        lower_only.mkdir(parents=True)
        fd = space.os.open(lower_only, space.os.O_RDONLY)
        self.addCleanup(space.os.close, fd)
        mount_id = next(line.split()[1] for line in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines()
                        if line.startswith("mnt_id:"))
        row = f"{mount_id} 1 0:20 / /overlay rw - overlay overlay rw,upperdir=/upper"
        (proc / "mountinfo").write_text(row)
        with self.assertRaisesRegex(ValueError, "upper directory identity"):
            space.overlay_available(fd, proc, Path("/overlay/inside/lower-only"), set(), 100)
        with patch.object(space, "verify_upper") as identity, patch.object(space, "fd_available", return_value=9) as backing:
            self.assertEqual(space.overlay_available(fd, proc, Path("/overlay/inside/lower-only"), set(), 100), 9)
            self.assertEqual(backing.call_args.args[2], Path("/upper/inside"))
            self.assertEqual([c.args[1].relative_to(proc / "root") for c in identity.call_args_list],
                             [Path("overlay"), Path("overlay/inside")])
        (proc / "mountinfo").write_text(row.replace("upperdir=/upper", "upperdir=/hidden"))
        with self.assertRaises((ValueError, NotADirectoryError)):
            space.overlay_available(fd, proc, Path("/overlay/inside/lower-only"), set(), 100)

    def test_unmasked_kernel_quota_directory_and_read_only_subvolume(self):
        fs = Path("/sys/fs/btrfs/") / str(self.fsid)
        mounts = b"1 0 0:2 / /sys ro - sysfs sysfs ro\n"
        with patch.object(Path, "read_bytes", return_value=mounts):
            self.verify_sysfs(fs)
        for masked in (b"2 1 0:3 / /sys ro - tmpfs tmp ro",
                       f"2 1 0:3 / {fs}/qgroups ro - tmpfs tmp ro".encode()):
            with patch.object(Path, "read_bytes", return_value=mounts + masked):
                with self.assertRaisesRegex(ValueError, "Btrfs counter"):
                    self.verify_sysfs(fs)
        self.root_flags = 1
        self.assertEqual(space.available_bytes(self.root), 0)

    def test_other_filesystem_uses_its_normal_available_space(self):
        self.ioctl.side_effect = OSError(errno.ENOTTY, "unsupported")
        fd = space.os.open(self.root, space.os.O_RDONLY)
        self.addCleanup(space.os.close, fd)
        mount = next(line.split()[1] for line in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines()
                     if line.startswith("mnt_id:"))
        stat = space.os.fstatvfs(fd)
        row = self.root / "mountinfo"
        row.write_text(f"{mount} 1 0:2 / / rw - ext4 disk rw")
        self.assertEqual(space.fd_available(fd, self.root, Path("/"), set()), stat.f_frsize * stat.f_bavail)
        row.write_text(f"{mount} 1 0:2 / / rw - btrfs disk rw")
        with self.assertRaisesRegex(ValueError, "accounting ioctl unavailable"):
            space.fd_available(fd, self.root, Path("/"), set())
        with patch.object(space.os, "fstatvfs") as status:
            status.return_value.f_flag = space.os.ST_RDONLY
            self.assertEqual(space.fd_available(fd, self.root, Path("/"), set()), 0)
        self.ioctl.side_effect = PermissionError(errno.EPERM, "denied")
        with self.assertRaises(PermissionError):
            space.available_bytes(self.root)
