"""Run all frozen tasks serially. Resume from private receipts without repeating a model turn."""

import argparse
import fcntl
import json
import os
import subprocess
import sys
from pathlib import Path

from build_reference import BASE, observer_digest, product_commit, verify_observer
from reference_direct import ROOT, digest, model_catalog
from reference_suite import file_hash, plan, read_reference

PREFLIGHT = {
    "direct": "SYNTHETIC_DIRECT_READ_NO_MODEL_TURN",
    "consult": "SYNTHETIC_ADMISSION_NO_MODEL_TURN",
}
OBSERVERS = {
    "direct": ("reference-read", "reference_read.rs"),
    "consult": ("reference-service", "reference_service.rs"),
}


def status(path, task, arm, product, phase, inputs):
    row = json.loads(path.read_bytes())
    expected = (
        task["id"],
        arm,
        product,
        "offline_preflight" if phase == "preflight" else "model_arm",
    )
    actual = tuple(
        row[k]
        for k in ("task_id", "strategy", "requested_product_commit", "attempt_kind")
    )
    if actual != expected:
        raise ValueError(f"receipt identity mismatch: {path}")
    if row["status"] == "IN_PROGRESS":
        raise ValueError(f"unresolved attempt: {path}")
    if row.get("registered_input_sha256") != plan(task)["subject_sha256"]:
        raise ValueError(f"registered input mismatch: {path}")
    if row["status"] in PREFLIGHT.values() and row.get("git_source") != product:
        raise ValueError(f"preflight used a different product: {path}")
    started = row["status"] in PREFLIGHT.values() or row.get("model_turn_submitted")
    for field, expected_hash in (
        ("authority_build", inputs["observers"][OBSERVERS[arm][0]]),
        ("codex_sha256", inputs["codex"]),
    ):
        if (started or field in row) and row.get(field) != expected_hash:
            raise ValueError(f"receipt binary mismatch: {path}")
    native = row.get("native_import")
    needs_import = bool(
        task["sources"] or task["memories"] or task.get("missing_event_ids")
    )
    if native is not None or (started and needs_import):
        if (
            not native
            or native.get("binary_sha256") != inputs["observers"]["reference-import"]
            or native.get("compiled_library_commit") != product
        ):
            raise ValueError(f"receipt importer mismatch: {path}")
    if phase == "preflight" and (
        row["model_turn_accepted"] or row["model_turn_submitted"]
    ):
        raise ValueError(f"non-offline preflight: {path}")
    return row["status"]


def pin(path, inputs):
    if path.exists():
        if json.loads(path.read_bytes()) != inputs:
            raise ValueError(f"campaign inputs changed: {path}")
    else:
        with path.open("x") as stream:
            json.dump(inputs, stream, sort_keys=True)
            stream.write("\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("preflight", "model"))
    parser.add_argument("--product-commit", required=True, type=product_commit)
    for key in ("codex", "observers", "receipts", "scratch"):
        parser.add_argument("--" + key, required=True, type=Path)
    parser.add_argument("--auth", type=Path)
    parser.add_argument("--catalog", type=Path)
    parser.add_argument("--expected-catalog-sha256")
    args = parser.parse_args()
    if args.product_commit == BASE:
        parser.error("use a new candidate commit and a new private receipt directory")
    if args.phase == "model" and not all(
        (args.auth, args.catalog, args.expected_catalog_sha256)
    ):
        parser.error(
            "model phase requires --auth, --catalog and --expected-catalog-sha256"
        )
    for driver in (
        "build_reference.py",
        "reference_campaign.py",
        "reference_direct.py",
        "reference_episode.py",
        "reference_consult.py",
        "reference_suite.py",
    ):
        if file_hash(Path(__file__).with_name(driver)) != observer_digest(
            args.product_commit, driver
        ):
            parser.error(f"run the campaign from the selected commit: {driver}")
    os.umask(0o077)
    args.receipts.mkdir(mode=0o700, exist_ok=True)
    preflight = args.receipts / "preflight"
    preflight.mkdir(mode=0o700, exist_ok=True)
    _, tasks = read_reference()
    if args.phase == "model":
        profile = json.loads(
            (ROOT / "docs/evaluation/reference-v1/profile.json").read_bytes()
        )
        if digest(model_catalog(profile, args.catalog)) != args.expected_catalog_sha256:
            parser.error(
                "model catalog differs from the requested digest before the campaign"
            )
    inputs = {
        "product": args.product_commit,
        "codex": file_hash(args.codex),
        "observers": {},
    }
    for name, source in [
        *OBSERVERS.values(),
        ("reference-import", "reference_import.rs"),
    ]:
        receipt = json.loads((args.observers / (name + ".json")).read_bytes())
        verify_observer(receipt, args.product_commit, args.observers / name, source)
        inputs["observers"][name] = receipt["binary_sha256"]
    blocked = 0
    with (args.receipts / "campaign.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        pin(args.receipts / "campaign.json", inputs)
        if args.phase == "model":
            pin(
                args.receipts / "catalog.json",
                {"expected_sha256": args.expected_catalog_sha256},
            )
        for task in tasks:
            task_id = task["id"]
            if args.phase == "model":
                ready = [
                    status(
                        preflight / f"{task_id}-{arm}.json",
                        task,
                        arm,
                        args.product_commit,
                        "preflight",
                        inputs,
                    )
                    == PREFLIGHT[arm]
                    for arm in OBSERVERS
                ]
                if not all(ready):
                    print(task_id, "preflight blocked the pair", flush=True)
                    blocked += 1
                    continue
            for arm, (observer, _) in OBSERVERS.items():
                dest = (
                    preflight / f"{task_id}-{arm}.json"
                    if args.phase == "preflight"
                    else args.receipts / f"mvp027-real-{task_id}-{arm}-v1.json"
                )
                if not dest.exists():
                    cmd = [
                        sys.executable,
                        "-B",
                        str(Path(__file__).with_name("reference_direct.py")),
                        "--task",
                        task_id,
                        "--strategy",
                        arm,
                        "--product-commit",
                        args.product_commit,
                        "--codex",
                        args.codex,
                        "--scratch",
                        args.scratch,
                        "--observer",
                        args.observers / observer,
                        "--observer-build",
                        args.observers / (observer + ".json"),
                        "--importer",
                        args.observers / "reference-import",
                        "--import-build",
                        args.observers / "reference-import.json",
                        "--output",
                        dest,
                    ]
                    if args.phase == "preflight":
                        cmd.append("--preflight")
                    else:
                        cmd.extend(
                            [
                                "--auth",
                                args.auth,
                                "--catalog",
                                args.catalog,
                                "--expected-catalog-sha256",
                                args.expected_catalog_sha256,
                            ]
                        )
                    subprocess.run(cmd, check=False)
                current = status(
                    dest, task, arm, args.product_commit, args.phase, inputs
                )
                print(task_id, arm, current, flush=True)
                expected = (
                    PREFLIGHT[arm]
                    if args.phase == "preflight"
                    else f"NATIVE_{arm.upper()}_TERMINAL_COMPLETED"
                )
                blocked += int(current != expected)
    return int(blocked > 0)


if __name__ == "__main__":
    raise SystemExit(main())
