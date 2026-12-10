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
        self.files("devinfo/1", missing=0, writeable=1)
        for kind in ("data", "metadata"):
            self.files(f"allocation/{kind}", total_bytes=1000, bytes_used=100,
                       bytes_reserved=10, bytes_may_use=20, bytes_readonly=30, bytes_pinned=40)
        self.files("allocation/metadata", chunk_size=16)
        (self.fs / "allocation/metadata/dup").mkdir()
        self.enterContext(patch.object(space, "BTRFS_SYSFS", self.root))
        self.ioctl = self.enterContext(patch.object(space.fcntl, "ioctl", side_effect=self.kernel))

    def files(self, group, **values):
        path = self.fs / group
        path.mkdir(parents=True, exist_ok=True)
        for name, value in values.items():
            (path / name).write_text(str(value))

    def kernel(self, fd, op, arg):
        if op == 0x8400941F:
            return struct.pack("=QQ16sI", 1, 1, self.fsid.bytes, 4) + bytes(988)
        if op == 0xD000941E:
            self.assertEqual(struct.unpack_from("=Q", arg)[0], 1)
            struct.pack_into("=QQ", arg, 24, 100 - self.raw_free, 100)
            return 0
        self.assertEqual(op, 0x81F8943C)
        return struct.pack("=Q", 256) + bytes(496)

    def test_already_allocated_space_and_metadata_exhaustion(self):
        self.assertEqual(space.available_bytes(self.root), 810)
        self.files("allocation/metadata", total_bytes=201)
        self.assertEqual(space.available_bytes(self.root), 0)
        self.raw_free = 40
        self.assertGreater(space.available_bytes(self.root), 0)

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

    def test_other_filesystem_uses_its_normal_available_space(self):
        self.ioctl.side_effect = OSError(errno.ENOTTY, "unsupported")
        stat = space.os.statvfs(self.root)
        with patch.object(space.os, "fstatvfs", return_value=stat):
            self.assertEqual(space.available_bytes(self.root), stat.f_frsize * stat.f_bavail)
        self.ioctl.side_effect = PermissionError(errno.EPERM, "denied")
        with self.assertRaises(PermissionError):
            space.available_bytes(self.root)
