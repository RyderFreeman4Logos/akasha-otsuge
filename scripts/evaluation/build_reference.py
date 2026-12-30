"""Build selected reference observers from an immutable product commit using an existing Cargo target directory."""

import argparse
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = "a177d6e23568b627ec9eef593d88289bc8634041"


OBSERVERS = {
    "reference-read": "reference_read.rs",
    "reference-import": "reference_import.rs",
    "reference-service": "reference_service_main.rs",
}


# The historical observers postdate the product they measured.
HISTORICAL_OBSERVERS = "7acaf14ae1383bcad682e8580b3885ae23f9ef14"


def product_commit(value):
    if value == BASE:
        return value
    if not re.fullmatch(r"[0-9a-f]{40}", value):
        raise argparse.ArgumentTypeError("use a full lowercase Git commit SHA")
    actual = subprocess.run(
        ["git", "rev-parse", "--verify", value + "^{commit}"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if actual.returncode or actual.stdout.strip() != value:
        raise argparse.ArgumentTypeError("product commit is not available locally")
    return value


def add_product_argument(parser):
    parser.add_argument(
        "--product-commit",
        type=product_commit,
        default=BASE,
        help="full immutable commit to evaluate (default: historical frozen product)",
    )


def observer_source(product, source):
    commit = HISTORICAL_OBSERVERS if product == BASE else product
    return subprocess.check_output(
        ["git", "show", f"{commit}:scripts/evaluation/{source}"], cwd=ROOT
    )


# These public archived digests also permit historical receipt checks in a source tarball.
HISTORICAL_SOURCES = {
    "reference_import.rs": "a317832cbe0e11928f94c2bda8a95be161587aad90a0fbf265bc4dfa6357f143",
    "reference_read.rs": "84baec3af3f7104822cec6b321de7b6ff2075ee3c146ca3e62876605fae18e64",
    "reference_service.rs": "9e53216da31c4fbef0114be539897837ffd7ff90253cbe67376bf8b60849eb81",
    "reference_service_main.rs": "d40fcb1c27c6c030b91c0105a9c077962fbca924f1e5ab028382d90875304caa",
}


def observer_digest(product, source):
    if product == BASE:
        return HISTORICAL_SOURCES[source]
    return hashlib.sha256(observer_source(product, source)).hexdigest()


def verify_observer(build, product, binary, source):
    if not (
        build["base"] == build["compiled_library_commit"] == product
        and build["binary_sha256"] == sha(binary)
        and build["source_sha256"] == observer_digest(product, source)
    ):
        raise ValueError("native observer provenance mismatch")


def sha(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def rollback_link(path, staged):
    try:
        if os.path.samestat(path.lstat(), staged.lstat()):
            path.unlink()
    except FileNotFoundError:
        pass


def main(check=lambda: None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument(
        "--output", required=True, type=Path, help="new private directory on SSD"
    )
    p.add_argument(
        "--target-dir", required=True, type=Path, help="reusable Cargo build cache"
    )
    publication = p.add_mutually_exclusive_group()
    publication.add_argument(
        "--prepare-only",
        action="store_true",
        help="export and validate Cargo targets without compiling",
    )
    publication.add_argument(
        "--publish-only",
        choices=sorted(OBSERVERS),
        action="append",
        help="publish only these binaries and receipts after checking all selected observers",
    )
    p.add_argument(
        "--observer",
        choices=sorted(OBSERVERS),
        action="append",
        help="build only these observers",
    )
    add_product_argument(p)
    p.add_argument("--release", action="store_true", help="use the release Cargo cache")
    args = p.parse_args()
    inputs = {
        k: v
        for k, v in OBSERVERS.items()
        if args.observer is None or k in args.observer
    }
    publish = set(args.publish_only or inputs)
    if not publish.issubset(inputs):
        p.error("--publish-only must name observers selected for building")
    outputs = [name for name in inputs if name in publish]
    check()
    os.umask(0o077)
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(dir=output, prefix=".build-") as tmp:
        stage = Path(tmp)
        build(args, inputs, outputs, stage, check)
        if args.prepare_only:
            check()
            (stage / "source").rename(output / "source")
            return
        # Publish receipts before binaries without overwriting an existing path.
        published = []
        try:
            for name in outputs:
                check()
                receipt = name + ".json"
                (output / receipt).hardlink_to(stage / receipt)
                published.append(name)
                check()
                (output / name).hardlink_to(stage / name)
        except BaseException as error:
            for name in reversed(published):
                try:
                    rollback_link(output / name, stage / name)
                    receipt = name + ".json"
                    rollback_link(output / receipt, stage / receipt)
                except OSError as cleanup:
                    error.add_note(f"Could not roll back {name}: {cleanup}")
            raise


def build(args, inputs, outputs, stage, check=lambda: None):
    tree = stage / "source"
    tree.mkdir()
    archive = stage / "source.tar"
    subprocess.run(
        [
            "git",
            "archive",
            "--output",
            str(archive),
            args.product_commit,
            "src",
            "plugins",
            "examples",
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            "README.md",
        ],
        cwd=ROOT,
        check=True,
    )
    check()
    subprocess.run(["tar", "xf", str(archive), "-C", str(tree)], check=True)
    check()
    archive.unlink()
    if "reference-service" in inputs:
        fixtures = tree / "src/daemon/jobs"
        fixtures.mkdir(exist_ok=True)
        (fixtures / "reference_fixture.rs").write_bytes(
            observer_source(args.product_commit, "reference_service.rs")
        )
        with (tree / "src/daemon/jobs.rs").open("a") as f:
            f.write("\npub mod reference_fixture;\n")
        with (tree / "src/daemon.rs").open("a") as f:
            f.write("\npub use jobs::reference_fixture;\n")
    binaries = tree / "src/bin"
    binaries.mkdir(exist_ok=True)
    for name, source in inputs.items():
        check()
        (binaries / (name + ".rs")).write_bytes(
            observer_source(args.product_commit, source)
        )
    check()
    meta = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--format-version",
                "1",
                "--locked",
                "--offline",
                "--no-deps",
            ],
            cwd=tree,
        )
    )
    targets = {
        t["name"]
        for package in meta["packages"]
        for t in package["targets"]
        if t["kind"] == ["bin"]
    }
    assert set(inputs) <= targets
    if args.prepare_only:
        return
    target = args.target_dir.resolve()
    command = ["cargo", "build", "--locked", "--offline", "--target-dir", str(target)]
    if args.release:
        command.append("--release")
    for name in inputs:
        command.extend(["--bin", name])
    check()
    subprocess.run(command, cwd=tree, check=True)
    for name, source in inputs.items():
        check()
        binary = target / ("release" if args.release else "debug") / name
        if name in outputs:
            shutil.copy2(binary, stage / name)
            check()
            binary = stage / name
        receipt = {
            "base": args.product_commit,
            "compiled_library_commit": args.product_commit,
            "binary_sha256": sha(binary),
            "source_sha256": sha(
                tree / "src/daemon/jobs/reference_fixture.rs"
                if name == "reference-service"
                else binaries / (name + ".rs")
            ),
            "main_sha256": sha(binaries / (name + ".rs")),
            "daemon_rs_sha256": sha(tree / "src/daemon.rs"),
            "jobs_rs_sha256": sha(tree / "src/daemon/jobs.rs"),
            "build": "Cargo --locked --offline"
            + (" --release" if args.release else ""),
        }
        if name in outputs:
            (stage / (name + ".json")).write_text(json.dumps(receipt, indent=2) + "\n")


def cli():
    # Let each child exit and keep rollback and staging cleanup uninterrupted.
    stopping = False

    def stop(_signum, _frame):
        nonlocal stopping
        stopping = True

    def check():
        if stopping:
            raise SystemExit(128 + signal.SIGTERM)

    previous = signal.signal(signal.SIGTERM, stop)
    try:
        main(check)
        # A complete publication survives a late request to stop.
        check()
    except SystemExit as error:
        # CPython hides rollback notes on a numeric SystemExit.
        notes = getattr(error, "__notes__", None)
        if error.code == 128 + signal.SIGTERM and notes:
            raise SystemExit("SIGTERM cleanup failed\n" + "\n".join(notes)) from None
        raise
    finally:
        signal.signal(signal.SIGTERM, previous)


if __name__ == "__main__":
    cli()
