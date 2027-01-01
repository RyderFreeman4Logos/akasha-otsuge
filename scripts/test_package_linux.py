import hashlib
import importlib.util
import json
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("package_linux", Path(__file__).with_name("package-linux.py"))
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


def package_fixture(directory, stop):
    """Run real archive creation and publication with a synthetic compiler result."""
    root = Path(directory)
    (root / "Cargo.toml").write_text('[package]\nname = "test"\nversion = "1"\n')
    binary = root / "test"
    with Path("/proc/self/exe").open("rb") as host:
        binary.write_bytes(host.read(20))

    def output(*command):
        if command[:2] == ("cargo", "build"):
            return json.dumps(dict(reason="compiler-artifact", package_id="test", executable=str(binary),
                                   target=dict(name="test", kind=["bin"])))
        if command == (str(binary), "--version"):
            return "test 1"
        if command[:2] == ("git", "rev-parse"):
            return "a" * 40
        if command[:2] == ("git", "show"):
            return "1"
        return ""

    add = release.add
    link = Path.hardlink_to

    def write(archive, name, *args):
        add(archive, name, *args)
        if stop == "write" and name.endswith("/bin/test"):
            signal.raise_signal(signal.SIGTERM)

    def publish(path, staged):
        link(path, staged)
        if path.suffix == ".gz":
            if stop == "collision":
                Path(str(path) + ".sha256").write_bytes(b"existing")
            if stop == "replaced":
                path.unlink()
                path.write_bytes(b"replacement")
            if stop == "interrupt":
                signal.raise_signal(signal.SIGINT)
            if stop in ("archive", "replaced", "ignored"):
                signal.raise_signal(signal.SIGTERM)
        elif stop == "complete":
            signal.raise_signal(signal.SIGTERM)

    signal.signal(signal.SIGINT, signal.default_int_handler)
    signal.signal(signal.SIGTERM, signal.SIG_IGN if stop == "ignored" else signal.SIG_DFL)
    previous = {sig: signal.getsignal(sig) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        with (patch.object(release, "ROOT", root), patch.object(release, "output", output),
              patch.object(release, "dependency_notices", return_value={}),
              patch.object(subprocess, "check_output", return_value=b""),
              patch.object(release, "add", write), patch.object(Path, "hardlink_to", publish)):
            release.package(root / "dist")
    finally:
        if any(signal.getsignal(sig) != handler for sig, handler in previous.items()):
            raise AssertionError("package did not restore the signal handler")


class PackagePublicationTests(unittest.TestCase):
    def test_interrupted_publication_and_checksum_collision_preserve_existing_files(self):
        probe = "import sys; from test_package_linux import package_fixture; package_fixture(*sys.argv[1:])"
        for stop in ("write", "archive", "interrupt", "replaced", "collision", "complete", "ignored", "success"):
            with self.subTest(stop=stop), tempfile.TemporaryDirectory() as root:
                result = subprocess.run([sys.executable, "-B", "-c", probe, root, stop],
                                        cwd=Path(__file__).parent, capture_output=True, timeout=10)
                dest = Path(root) / "dist"
                archive = dest / f"test-1-{'a' * 12}-linux-{release.platform.machine()}.tar.gz"
                checksum = Path(str(archive) + ".sha256")
                if stop in ("success", "ignored", "complete"):
                    self.assertCountEqual(dest.iterdir(), [archive, checksum])
                    line = f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n".encode()
                    self.assertEqual(checksum.read_bytes(), line)
                    self.assertEqual(result.stdout, line if stop != "complete" else b"")
                elif stop == "collision":
                    self.assertCountEqual(dest.iterdir(), [checksum])
                    self.assertEqual(checksum.read_bytes(), b"existing")
                elif stop == "replaced":
                    self.assertCountEqual(dest.iterdir(), [archive])
                    self.assertEqual(archive.read_bytes(), b"replacement")
                else:
                    self.assertEqual(list(dest.iterdir()), [])
                code = {"success": 0, "ignored": 0, "collision": 1, "interrupt": 130}.get(stop, 143)
                self.assertEqual(result.returncode, code, result.stderr)


class PackageGuideTests(unittest.TestCase):
    def test_only_repository_destinations_in_the_source_footer_change(self):
        body = (
            "[package](adapters.md#install) [here](#start) [external](https://example.com/x)\n"
            "[evidence][source-evidence] ![chart][source-chart] [directory][source-tree]\n"
            "`[example](../missing.txt)`\n> ~~~md\n> [example](../missing.txt)\n> ~~~\n"
            "An unclosed example [example](../missing.txt\n\n`unclosed\n\n[real][source-tree]\n"
            "\n    [a code example](../missing.txt)\n\n[ordinary]: <adapters.md#install>\n"
        )
        definitions = (
            "[source-evidence]: <../tests/receipt.json?q=1#key>\n"
            "[source-chart]: <../tests/chart%20file.png>\n"
            "[source-tree]: <../tests/>\n[source-local-dir]: <adapters/>\n"
        )
        text = body + "\n" + release.SOURCE_LINKS + "\n" + definitions
        members = {"docs/adapters.md", "docs/adapters/pi/README.md"}
        paths = {"tests": "tree", "tests/receipt.json": "blob", "tests/chart file.png": "blob"}
        base = "https://github.com/example/repo"
        actual = release.package_markdown(text, "docs/install.md", members, paths, base, "abc123")
        expected = definitions.replace("../tests/receipt", f"{base}/blob/abc123/tests/receipt")
        expected = expected.replace("../tests/chart", f"{base}/blob/abc123/tests/chart")
        expected = expected.replace("<../tests/>", f"<{base}/tree/abc123/tests>")
        self.assertEqual(actual, body + "\n" + release.SOURCE_LINKS + "\n" + expected)
        padding = "\n  \n"
        self.assertEqual(release.package_markdown(text + padding, "docs/install.md", members, paths, base, "abc123"),
                         actual + padding)
        self.assertEqual(release.package_markdown(body, "docs/install.md", members, paths, base, "abc123"), body)

    def test_guides_publish_repository_receipts_at_the_package_revision(self):
        files = {path: "blob" for path in release.output("git", "ls-files").splitlines()}
        base = "https://github.com/RyderFreeman4Logos/akasha-otsuge"
        receipts = {
            "docs/adapters.md": "tests/fixtures/claude/2.1.322/README.md",
            "docs/storage.md": "docs/benchmarks/results/mvp024-storage-pressure/completion-write-threshold.json",
        }
        for guide, target in receipts.items():
            with self.subTest(guide=guide):
                text = (release.ROOT / guide).read_text()
                packed = release.package_markdown(text, guide, {guide}, files, base, "qualified-revision")
                self.assertIn(f"<{base}/blob/qualified-revision/{target}>", packed)

    def test_missing_repository_file(self):
        text = "Guide\n\n" + release.SOURCE_LINKS + "\n[source-example]: <../missing.txt>\n"
        with self.assertRaisesRegex(ValueError, "missing.txt"):
            release.package_markdown(text, "docs/guide.md", set(), {}, "https://example.org", "abc")
