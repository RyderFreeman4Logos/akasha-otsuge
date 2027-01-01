#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
python3 scripts/check_plan.py
python3 scripts/check_reference.py
python3 -m unittest discover -s scripts -p 'test_*.py'
python3 -m unittest discover -s scripts/evaluation -p 'test_*.py'
node --test scripts/test-claude-caller.mjs scripts/test_pi_extension.cjs
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
# cargo test already builds examples with the test-only dependency features.
python3 scripts/check_capture_command.py target/debug/examples/{reconcile,capture_verify}
python3 scripts/check_daemon_command.py target/release/akasha-otsuge --install
target/release/akasha-otsuge --help > /dev/null
target/release/akasha-otsuge --version
git diff --check
