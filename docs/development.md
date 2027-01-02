# Development

GitHub CI caches Cargo registry/git sources and `target` by OS, architecture,
toolchain and manifest/lock hashes. It always runs the full check command,
including on a cache hit. Cache misses remain ordinary clean builds; credentials
and user configuration are excluded. The pinned official [cache action](https://github.com/actions/cache/tree/55cc8345863c7cc4c66a329aec7e433d2d1c52a9)
saves only successful runs. No paid cache-capacity setting is changed.

Linux is the MVP platform. Install Rust using rustup, Python 3.11 or newer, Node.js 18 or newer,
a C/C++ toolchain, the Protocol Buffers compiler (`protoc`) and its standard
`.proto` definitions. Lance's build scripts require both; neither is a runtime
dependency. On Debian/Ubuntu:

```sh
sudo apt-get install build-essential pkg-config protobuf-compiler libprotobuf-dev nodejs
```

The local acceptance environment uses `protoc` 3.21.12. CI installs the distribution
package and records its version before building.
Node runs the native hook's isolated JavaScript regressions; it is not a product runtime dependency.
The checked-in toolchain pins Rust 1.99.1, verified against the official stable
channel manifest on 2026-10-22. No model credentials are required for this bootstrap.

```sh
cargo build --release --locked
target/release/akasha-otsuge --help
target/release/akasha-otsuge --version
bash scripts/check.sh
# Equivalent when just is installed:
just check
```

The gate validates specification hashes and the issue map, checks negative
controls, and runs formatting, Clippy, component/process tests and a release build.
GitHub Actions runs the same gate in a clean Ubuntu 24.04 checkout. Daemon acceptance
installs that release into a temporary prefix, checks its hash, and exercises the
installed executable's IPC, configuration, jobs, history and receipts. A separate
kernel UID must pass an accessible control and be denied private paths/IPC.
Before installation, the temporary volume must have room for the release binary
and an 8 MiB reserve. On a direct Btrfs mount the check also accounts for
allocation limits and quotas on the installation subvolume. On OverlayFS it uses
the space reported by the mounted volume, even when the upper path is hidden.
The installation check reports success after the test daemon has stopped and
its temporary installation has been removed. If it cannot confirm process exit
or directory ownership, inspect the reported path before reclaiming it.
On SIGTERM the installation check waits for the current child and cleans up
before exiting with status 143. Allow for the install timeout (10 minutes)
or the daemon suite timeout (30 minutes). SIGKILL skips this cleanup.
Installing into the user's PATH remains a separate action.

The Linux upgrade and Claude Caller checks use the same directory and exit
checks with private fixtures. When running either script in an isolated
filesystem, include `check_daemon_command.py` and `cleanup_scratch.py` next to it.
A successful upgrade or rollback must finish draining its own daemon. A forced
stop during cleanup cannot turn a failed check into a pass.

The capture component smoke reuses the debug example already compiled by
[`cargo test`](https://doc.rust-lang.org/cargo/commands/cargo-test.html#target-selection).
The installed product and daemon acceptance still use the release artifact.
This avoids compiling a second release dependency graph with test-only Tokio
features merely to run the component smoke.

There is one Cargo package in one workspace. `src/main.rs` parses CLI input and
calls versioned private IPC. The daemon invokes the shared Storage, ConfigManager,
Capture and Domain components; it does not provide placeholder domain results.
`tests/daemon.rs` exercises real executable and restart boundaries. [Model](providers.md) and [retrieval](retrieval.md) jobs share that daemon.
Host integration and full-scale product acceptance retain their own criteria.

`src/config/` contains the shared configuration schema, atomic generation manager
and monotonic deadline contracts. Its controlled consumers are tested in
`tests/config.rs`; see [configuration](configuration.md) for integration boundaries.

Version output uses Cargo's compiled package version. The immutable Git commit and
CI run identify the exact source; no changing wall-clock timestamp enters the binary.

To package a clean checkout on Linux, run `python3 scripts/package-linux.py target/dist`.
The output directory receives a source-identified native archive and its SHA-256 file.
The archive includes the executable, operator documentation, configuration example,
license and source commit. See [Linux binary installation](linux-install.md).

During packaging, Ctrl+C or SIGTERM can take effect after the current archive
member finishes. The packager removes its staging directory and withdraws its
own unfinished archive. Once both files are published, it keeps the archive
and its checksum together. A forced kill can still leave partial output.

For a downloadable candidate, select **CI → Run workflow** in GitHub Actions and
choose the source branch. After the checks pass, the run publishes an artifact
named for the runner architecture and full commit. Extract the Actions artifact
to obtain the tarball and its SHA-256 file. The candidate is retained for seven
days. Tagged releases have a separate publication and download verification.
Run the [installed Pi and binary-upgrade checks][source-mvp026-linux-package] against the archive to verify the operator workflow and storage continuity.


Errors use one JSON line on stderr:

```json
{"schema_version":1,"error":{"code":"INVALID_ARGUMENT","message":"Use --help for supported arguments"}}
```

Exit 0 is success, 2 invalid command/argument, 3 daemon unavailable, 4 busy,
and 1 other failure. Invalid-command errors leave stdout empty and do not echo
untrusted arguments. See [the protocol](daemon.md). Unsupported features return an error;
they do not return placeholder success.

Implement one main Issue at a time, preserve its requirement/dependency mapping,
run the shared gate on the candidate commit, review the diff and record evidence
before merging and closing the Issue. Specification snapshots remain immutable.
See `docs/plan/issues-index.md` for the full required scope.

<!-- Source links for the Linux archive -->
[source-mvp026-linux-package]: <benchmarks/results/mvp026-linux-package/README.md>
