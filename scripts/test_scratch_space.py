from contextlib import nullcontext
from pathlib import Path
import errno
import struct
import sys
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
        self.sysfs_counters = space.sysfs_counters
        self.enterContext(patch.object(space, "sysfs_counters", side_effect=nullcontext))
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
        for empty in ("-", "---"):
            report = f"0/256 80 0 1/5 subvolume\n1/5 80 0 {empty} <1 member group>"
            with patch.object(space.subprocess, "check_output", return_value=report):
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
        for partial in ("0/256 40 10 1/3 path", "0/256 40 10 - path\ninvalid"):
            with patch.object(space.subprocess, "check_output", return_value=partial):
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
        # A bind of an upper child onto itself changes only its mount ID.
        real_mount_id = space.mount_id
        def bound_child(open_fd):
            if Path(f"/proc/self/fd/{open_fd}").samefile(upper / "inside"):
                return b"bound"
            return real_mount_id(open_fd)

        with patch.object(space, "mount_id", side_effect=bound_child), patch.object(space, "verify_upper"):
            with self.assertRaisesRegex(ValueError, "overmounted"):
                space.overlay_available(fd, proc, Path("/overlay/inside/lower-only"), set(), 100)
        (proc / "mountinfo").write_text(row.replace("upperdir=/upper", "upperdir=/hidden"))
        with self.assertRaises((ValueError, NotADirectoryError)):
            space.overlay_available(fd, proc, Path("/overlay/inside/lower-only"), set(), 100)

    def test_synthetic_overlay_inode_requires_a_verified_btrfs_ancestor(self):
        upper, merged = self.root / "upper", self.root / "merged"
        (upper / "child").mkdir(parents=True)
        merged.mkdir()
        root, child = (space.os.open(p, space.os.O_RDONLY) for p in (upper, upper / "child"))
        self.addCleanup(space.os.close, root)
        self.addCleanup(space.os.close, child)
        mount = space.mount_id(child)
        with self.assertRaisesRegex(ValueError, "upper directory identity"):
            space.verify_upper(child, merged, mount, None)
        space.verify_upper(child, merged, mount, root)
        with self.assertRaisesRegex(ValueError, "upper directory identity"):
            space.verify_upper(child, merged, b"different", root)
        first = self.kernel(root, 0x81F8943C, None)
        for changed in (0, 296):
            other = bytearray(first)
            other[changed] ^= 1
            self.ioctl.side_effect = [first, bytes(other)]
            with self.assertRaisesRegex(ValueError, "upper directory identity"):
                space.verify_upper(child, merged, mount, root)
        self.ioctl.side_effect = OSError(errno.ENOTTY, "not Btrfs")
        with self.assertRaisesRegex(ValueError, "upper directory identity"):
            space.verify_upper(child, merged, mount, root)

    def test_unmasked_kernel_quota_directory_and_read_only_subvolume(self):
        fd = space.os.open(self.fs, space.os.O_RDONLY)
        try:
            real = space.mount_id(fd).decode()
        finally:
            space.os.close(fd)
        read_bytes = Path.read_bytes
        lines = f"{real} 1 0:2 /fs/btrfs/{self.fsid} {self.fs} ro - sysfs sysfs ro\n"

        def mounts(text):
            return patch.object(Path, "read_bytes", lambda p: text.encode() if p.name == "mountinfo" else read_bytes(p))

        with mounts(lines), self.sysfs_counters(self.fs) as pinned:
            self.assertTrue(pinned.samefile(self.fs))
        for hidden in (f"91 1 0:2 /fs/btrfs/{self.fsid} {self.fs} ro - sysfs sysfs ro\n"
                       f"{real} 1 0:9 / {self.root} ro - tmpfs tmp ro",
                       lines + f"92 1 0:9 / {self.fs}/qgroups ro - tmpfs tmp ro"):
            with mounts(hidden), self.assertRaisesRegex(ValueError, "Btrfs counter"), self.sysfs_counters(self.fs):
                self.fail("masked kernel counters accepted")
        self.root_flags = 1
        self.assertEqual(space.available_bytes(self.root), 0)

    def test_real_launcher_refuses_both_scratch_limits_before_starting_worker(self):
        from spikes import measure
        root = self.root / "managed"
        receipt = self.root / "receipt"
        self.assertGreater(space.os.statvfs(self.root).f_bavail, 16)
        group_files = {"cgroup.procs": str(space.os.getpid()), "memory.max": "4096",
                       "memory.swap.max": "0", "memory.high": "max"}
        read_text = Path.read_text

        def read(path, *args, **kwargs):
            if path.is_relative_to(Path("/sys/fs/cgroup")) and path.name in group_files:
                return group_files[path.name]
            return read_text(path, *args, **kwargs)

        def capacity(path):
            self.assertEqual(path.parent, root)
            return space.available_bytes(path)

        self.files("qgroups", inconsistent=0)
        for name, quota, data in [("quota", 15, 800), ("filesystem", 800, 15)]:
            self.files("qgroups/0_256", limit_flags=1, max_referenced=quota, referenced=0,
                       rsv_data=0, rsv_meta_pertrans=0, rsv_meta_prealloc=0)
            self.files("allocation/data", total_bytes=200 + data)
            self.raw_free = 0
            with self.subTest(name), patch.dict(space.os.environ, AKASHA_SCRATCH_ROOT=str(root),
                    AKASHA_SPIKE_DISK_RESERVE_BYTES="80", AKASHA_MEASURE_SCRATCH_MIN_BYTES="16"), \
                    patch.object(Path, "read_text", read), patch.object(sys, "argv", ["measure", str(receipt), "false"]), \
                    patch.object(measure, "available_bytes", side_effect=capacity) as probe, \
                    patch.object(measure.subprocess, "Popen") as spawn:
                with self.assertRaisesRegex(ValueError, "planned native scratch"):
                    measure.main()
                probe.assert_called_once()
                spawn.assert_not_called()
                self.assertFalse(receipt.exists())

    def test_other_filesystem_uses_its_normal_available_space(self):
        self.ioctl.side_effect = OSError(errno.ENOTTY, "unsupported")
        fd = space.os.open(self.root, space.os.O_RDONLY)
        self.addCleanup(space.os.close, fd)
        mount = next(line.split()[1] for line in Path(f"/proc/self/fdinfo/{fd}").read_text().splitlines()
                     if line.startswith("mnt_id:"))
        stat = space.os.fstatvfs(fd)
        row = self.root / "mountinfo"
        row.write_text(f"{mount} 1 0:2 / / rw - ext4 disk rw")
        with patch.object(space.os, "fstatvfs", return_value=stat):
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
