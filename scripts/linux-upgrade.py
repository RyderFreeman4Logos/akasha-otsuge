#!/usr/bin/env python3
"""Switch a drained Linux installation or restore its saved binary, configuration and native store."""
import argparse
from contextlib import ExitStack, contextmanager
import ctypes
import fcntl
import json
import os
from pathlib import Path
import runpy
import select
import shutil
import signal
import subprocess
import tempfile


available_bytes = runpy.run_path(str(Path(__file__).resolve().parents[1] /
                                     "spikes/data/scratch_space.py"))["available_bytes"]
terminating = False


def request_stop(_signum, _frame):
    # Defer termination until the copy child can be reaped before staging cleanup.
    global terminating
    terminating = True


def headroom(directory, needed=0):
    if terminating:
        raise SystemExit(128 + signal.SIGTERM)
    # Preserve the closeout reserve used by src/storage/disk.rs.
    free = available_bytes(directory) - 8 * 1024 * 1024
    if free < needed:
        raise SystemExit(f"Not enough space for rollback on {directory}")
    return free


def cli(binary, *args):
    raw = subprocess.check_output([binary, *args], stdin=subprocess.DEVNULL)
    return json.loads(raw)["data"]


def stop(binary, socket, pid):
    # Hold a reference to this process through its full storage shutdown.
    fd = os.pidfd_open(pid)
    try:
        watcher = select.poll()
        watcher.register(fd, select.POLLIN)
        state = cli(binary, "--socket", socket, "daemon", "stop")
        if state["state"] != "draining" or not watcher.poll(120_000) or socket.exists():
            raise SystemExit("Daemon did not finish draining. Inspect the daemon log.")
    finally:
        os.close(fd)


def install(source, target):
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        staged = Path(tmp) / target.name
        shutil.copy2(source, staged)
        staged.replace(target)


def copy_bytes(directory, block):
    size = 0
    with os.scandir(directory) as entries:
        for entry in entries:
            info = entry.stat(follow_symlinks=False)
            size += max(info.st_blocks * 512, (info.st_size + block - 1) // block * block)
            if entry.is_dir(follow_symlinks=False):
                size += copy_bytes(entry.path, block)
    return size


def copy_store(source, target):
    root = target.parent
    needed = copy_bytes(source, os.statvfs(root).f_frsize)
    # Never let cp silently fall back to a full copy when only a clone fits.
    mode = "auto" if headroom(root) >= needed else "always"
    with subprocess.Popen(["cp", "--archive", f"--reflink={mode}", "--", source, target]) as child:
        try:
            while True:
                try:
                    status = child.wait(timeout=1)
                    break
                except subprocess.TimeoutExpired:
                    headroom(root)
        except BaseException:
            child.kill()
            raise
    if status:
        raise subprocess.CalledProcessError(status, child.args)
    headroom(root)


def daemon_config(proc):
    argv = (proc / "cmdline").read_bytes().rstrip(b"\0").split(b"\0")[1:]
    explicit = None
    for flag, value in zip(argv[::2], argv[1::2]):
        if flag not in (b"--config", b"--socket", b"--profile"):
            break
        if flag == b"--config":
            explicit = os.fsdecode(value)
    if explicit is not None:
        return (proc / "cwd" / explicit).resolve()
    dirs = {}
    for item in (proc / "environ").read_bytes().split(b"\0"):
        key, _, value = item.partition(b"=")
        if key in (b"HOME", b"XDG_CONFIG_HOME") and os.path.isabs(value):
            dirs[key] = Path(os.fsdecode(value))
    config_home = dirs.get(b"XDG_CONFIG_HOME") or dirs[b"HOME"] / ".config"
    return (config_home / "akasha-otsuge/config.toml").resolve()


@contextmanager
def exclusive(path, *, directory=False):
    flags = os.O_RDONLY | os.O_NOFOLLOW | (os.O_DIRECTORY if directory else os.O_NONBLOCK)
    fd = os.open(path, flags)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit(f"Still in use: {path}") from None
        yield fd
    finally:
        os.close(fd)


@contextmanager
def stopped_store(path):
    # The directory protects native opens; the engine lock remains held by an open writer.
    with exclusive(path, directory=True) as fd:
        with exclusive(Path(f"/proc/self/fd/{fd}/authority/kv/LOCK")):
            if not os.path.samestat(os.fstat(fd), path.stat()):
                raise SystemExit(f"Store directory changed: {path}")
            yield


def publish(source, target, *, exchange):
    # A single Linux rename preserves the candidate and never replaces an unexpected arrival.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renameat2(-100, os.fsencode(source), -100, os.fsencode(target), 2 if exchange else 1):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code), str(target))


def upgrade(args, backup):
    app = args.app.resolve(strict=True)
    candidate = args.candidate.resolve(strict=True)
    subprocess.run([candidate, "--version"], check=True)
    flags = []
    if args.config:
        flags.extend(["--config", args.config.resolve(strict=True)])
    if args.profile:
        flags.extend(["--profile", args.profile])
    live = cli(app, *flags, "config", "show", "--effective")
    if live["selected_profile"] != args.profile:
        raise SystemExit("Select the profile used by the running daemon.")
    paths = live["config"]["paths"]
    store, socket = Path(paths["data_dir"]).resolve(strict=True), Path(paths["socket_path"])
    if backup.parent != store.parent or backup == store or store.is_mount():
        raise SystemExit(f"Choose a fresh rollback directory beside the native store {store}. "
                         "A mounted store requires a filesystem-level rollback.")
    pid = cli(app, "--socket", socket, "daemon", "status")["pid"]
    proc = Path("/proc") / str(pid)
    if not app.samefile(proc / "exe"):
        raise SystemExit("The installed executable differs from the running daemon.")
    config = daemon_config(proc)
    if args.config and config != args.config.resolve(strict=True):
        raise SystemExit("Choose the configuration used by the running daemon.")
    if os.path.lexists(backup):
        raise FileExistsError(backup)
    headroom(backup.parent, app.stat().st_size + (config.stat().st_size if config.exists() else 0))
    headroom(app.parent, candidate.stat().st_size)
    with tempfile.TemporaryDirectory(dir=backup.parent, prefix=".rollback-") as tmp:
        staged = Path(tmp) / "snapshot"
        staged.mkdir(mode=0o700)
        stop(app, socket, pid)
        with stopped_store(store), exclusive(staged, directory=True):
            shutil.copy2(app, staged / "binary")
            present = config.exists()
            if present:
                shutil.copy2(config, staged / "config")
            copy_store(store, staged / "store")
            manifest = dict(app=str(app), config=str(config), store=str(store), socket=str(socket),
                            config_present=present, profile=args.profile)
            (staged / "snapshot.json").write_text(json.dumps(manifest) + "\n")
            headroom(staged)
            headroom(app.parent, candidate.stat().st_size)
            publish(staged, backup, exchange=False)
            headroom(app.parent, candidate.stat().st_size)
            install(candidate, app)
    print(f"Installed candidate. Rollback directory: {backup}")


def restore(backup):
    saved = json.loads((backup / "snapshot.json").read_text())
    app, store, config, socket = (Path(saved[key]) for key in ("app", "store", "config", "socket"))
    if (backup / "restored").exists():
        raise SystemExit("This rollback has already completed.")
    old = backup / "binary"

    def check_install():
        size = old.stat().st_size
        if saved["config_present"]:
            config_size = (backup / "config").stat().st_size
            headroom(config.parent, config_size)
            if config.parent.stat().st_dev == app.parent.stat().st_dev:
                size += config_size
        headroom(app.parent, size)
        headroom(backup)

    check_install()
    if socket.exists():
        live = cli(old, "--socket", socket, "config", "show", "--effective")
        if Path(live["config"]["paths"]["data_dir"]).resolve() != store:
            raise SystemExit("The socket now serves a different store.")
        stop(old, socket, cli(old, "--socket", socket, "daemon", "status")["pid"])
    failed = backup / "failed-store"
    identity = backup / "restore-identity.json"
    with ExitStack() as locks:
        present = store.exists()
        if present:
            locks.enter_context(stopped_store(store))
        if config.exists() and not (backup / "failed-config").exists():
            headroom(backup, config.stat().st_size)
            install(config, backup / "failed-config")
        if not identity.exists():
            with tempfile.TemporaryDirectory(dir=backup) as tmp:
                staged = Path(tmp) / "store"
                copy_store(backup / "store", staged)
                # A full copy can consume space on the installation volume.
                check_install()
                meta = staged.stat()
                record = Path(tmp) / "identity"
                record.write_text(json.dumps([meta.st_dev, meta.st_ino]))
                # An interruption before moving the staged directory leaves the live store intact.
                record.replace(identity)
                publish(staged, failed, exchange=False)
        expected = json.loads(identity.read_text())
        live = store.stat() if present else None
        if live is None or [live.st_dev, live.st_ino] != expected:
            if not failed.exists():
                identity.unlink()
                raise SystemExit("Snapshot staging was interrupted. Run restore again.")
            locks.enter_context(stopped_store(failed))
            meta = failed.stat()
            if [meta.st_dev, meta.st_ino] != expected:
                raise SystemExit("Restore directories changed. Inspect the preserved snapshot.")
            # Recheck on retries too. Defer termination through the switch.
            check_install()
            publish(failed, store, exchange=present)
        install(old, app)
        if saved["config_present"]:
            install(backup / "config", config)
        else:
            config.unlink(missing_ok=True)
        (backup / "restored").touch(exist_ok=False)
    print(f"Restored the saved installation from {backup}.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    up = commands.add_parser("upgrade")
    up.add_argument("candidate", type=Path)
    up.add_argument("backup", type=Path)
    up.add_argument("--app", type=Path, default=Path.home() / ".local/bin/akasha-otsuge")
    up.add_argument("--config", type=Path)
    up.add_argument("--profile")
    commands.add_parser("restore").add_argument("backup", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    signal.signal(signal.SIGTERM, request_stop)
    if args.action == "upgrade":
        upgrade(args, args.backup.parent.resolve(strict=True) / args.backup.name)
    else:
        backup = args.backup.resolve(strict=True)
        with exclusive(backup, directory=True):
            restore(backup)
