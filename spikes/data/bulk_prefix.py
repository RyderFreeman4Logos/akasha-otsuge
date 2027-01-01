#!/usr/bin/env python3
"""Paired native index benchmark on a bounded prefix of the licensed DBpedia corpus.

The output appears after the seed closes and passes validation. A hard kill can
leave a private .seed-* directory and a .seed-<hash>.lock beside the destination.
Check for live writers before manually removing either.
"""
import argparse
import collections
import contextlib
import ctypes
import hashlib
import itertools
import json
import math
import os
import pathlib
import re
import subprocess
import tempfile
import threading
import time

from download import available_bytes, publish, verify
from precomputed import Lookup, server
from prepare_corpus import records, vector_fingerprint
import prepare_vectors

MIB = 1024**2
RESERVE = 30 * 1024**3


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def allocation(directory):
    return sum(path.stat().st_blocks * 512 for path in directory.rglob("*") if path.is_file())


def headroom(root, *, admission_bytes=0):
    free = available_bytes(root) - admission_bytes
    require(free >= RESERVE + 2 * 1024**3, "SSD operation would breach 32 GiB reserve")


def read_proc(pid):
    io = dict(line.split(": ") for line in pathlib.Path(f"/proc/{pid}/io").read_text().splitlines())
    status = dict(line.split(":", 1) for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines())
    return int(io["write_bytes"]), int(status["VmHWM"].split()[0]) * 1024


def check_baseline(args):
    previous = args.reuse_baseline.resolve(strict=True)
    old = json.loads((previous / "admission.json").read_text())
    admission = json.loads((args.output / "admission.json").read_text())
    require(old["scripts"] == admission["scripts"] and old["rows"] == args.rows
            and all(old["binaries"][key] == admission["binaries"][key] for key in ("baseline", "seeder", "auditor"))
            and (previous / "inputs.json").read_bytes() == (args.output / "inputs.json").read_bytes(),
            "different benchmark inputs or baseline build")
    return previous


def read_baseline(args):
    def valid_digest(value):
        return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value)

    previous = check_baseline(args)
    seed = json.loads((previous / "seed.json").read_text())
    require(isinstance(seed, dict) and type(seed.get("rows")) is int and seed["rows"] == args.rows
            and type(seed.get("vectors")) is int and 0 <= seed["vectors"] <= args.rows
            and type(seed.get("indexed_text_bytes")) is int and seed["indexed_text_bytes"] >= 0
            and valid_digest(seed.get("acknowledgements_sha256")),
            "invalid baseline seed receipt")
    receipt = previous / "baseline/result.json"
    raw = receipt.read_bytes()
    result = json.loads(raw)
    require(isinstance(result, dict), "invalid baseline result receipt")
    witnesses = result.get("reopened_scope_witnesses")
    ratio = result.get("write_bytes_per_logical_byte")
    require(type(result.get("rows")) is int and result["rows"] == args.rows
            and type(result.get("vectors")) is int and result["vectors"] == seed["vectors"]
            and valid_digest(result.get("pair_multiset_sha256"))
            and type(ratio) in (int, float) and 0 <= ratio < math.inf
            and isinstance(witnesses, list) and len(witnesses) == 8
            and all(isinstance(w, dict) and isinstance(w.get("partition"), str)
                    and isinstance(w.get("id"), str) and w["id"]
                    and type(w.get("revision")) is int and w["revision"] > 0 for w in witnesses)
            and {w["partition"] for w in witnesses} == {f"p{i}" for i in range(8)},
            "invalid baseline result receipt")
    return seed, result, {"receipt": str(receipt), "sha256": hashlib.sha256(raw).hexdigest()}


def prepare(args, check=lambda: None):
    inventory = json.loads(pathlib.Path(__file__).with_name("sources.json").read_text())["sources"][0]
    sources = []
    count = 0
    from pyarrow import parquet
    for i, item in enumerate(inventory["files"]):
        check()
        path = args.corpus / f"vectors-{i:05d}.parquet"
        verify(path, item)
        sources.append(dict(item, path=str(path), layout="dbpedia"))
        with parquet.ParquetFile(path, pre_buffer=False) as reader:
            count += reader.metadata.num_rows
        if count >= args.rows:
            break
    require(count >= args.rows, "prefix exceeds corpus")
    manifest = {"rows": args.rows, "dimensions": 1536, "model": "retained-dbpedia-1536",
                    "repository": inventory["repository"], "revision": inventory["revision"], "sources": sources}
    publish(args.output / "inputs.json", manifest)
    if args.reuse_baseline:
        read_baseline(args)
    binding = args.output / "binding.json"
    publish(binding, {"source_manifest_sha256": sha(args.output / "inputs.json"), "observed_time_ms": 1})
    check()
    seed = args.output / "seed"
    seed.mkdir(mode=0o700)
    pairs = collections.Counter()
    witnesses = {}
    body_bytes = 0
    digest = hashlib.sha256()
    n = 0
    with subprocess.Popen([args.seeder, seed, binding], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            for n, row in enumerate(itertools.islice(records(args.corpus, (len(sources), 0), {}), args.rows), 1):
                check()
                raw = row["body"].encode()
                vector = row.pop("embedding")
                row["vector_cohort"] = len(raw) <= 4096
                child.stdin.write(encode(row) + b"\n")
                child.stdin.flush()
                receipt = json.loads(child.stdout.readline(4097))
                body_hash = hashlib.sha256(raw)
                require(receipt["body_sha256"] == body_hash.hexdigest()
                        and receipt["source_revision"] == 2 * n
                        and receipt["memories"] == [[receipt["source_id"] + "/0", 2 * n + 1]], "seed receipt mismatch")
                digest.update(encode(receipt) + b"\n")
                body_bytes += len(raw)
                if row["vector_cohort"]:
                    pairs[body_hash.digest() + vector_fingerprint(vector)] += 1
                    if len(raw) <= 2048 and row["partition"] not in witnesses:
                        witnesses[row["partition"]] = (row["body"], *receipt["memories"][0])
                if n % 256 == 0:
                    headroom(args.output)
        finally:
            child.stdin.close()
            child.stdout.close()
            child.wait()
        require(child.returncode == 0 and n == args.rows, "incomplete seeding")
    require(len(witnesses) == 8, "missing partition witnesses")
    publish(args.output / "seed.json", {"acknowledgements_sha256": digest.hexdigest(), "rows": args.rows,
            "indexed_text_bytes": body_bytes, "vectors": pairs.total(), "allocated_bytes": allocation(seed)})
    return manifest, pairs, body_bytes, witnesses


class AuditedLookup(Lookup):
    def __init__(self, manifest):
        super().__init__(manifest)
        self.pairs = collections.Counter()
        self.stream = hashlib.sha256()

    def respond(self, request):
        result = super().respond(request)
        for text, row in zip(request["input"], result["data"], strict=True):
            pair = hashlib.sha256(text.encode()).digest() + vector_fingerprint(row["embedding"])
            self.pairs[pair] += 1
            self.stream.update(pair)
        return result


@contextlib.contextmanager
def daemon(binary, config, socket, log):
    base = [binary, "--config", config, "--socket", socket]

    def cli(*args, timeout=30):
        require(process.poll() is None, f"daemon exited with {process.returncode}")
        read_only = args[:2] in (("job", "show"), ("index", "status"))
        try:
            reply = subprocess.run([*base, *args], capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired as exc:
            if read_only and process.poll() is None:
                raise TimeoutError(f"CLI polling exceeded {timeout}s") from exc
            raise
        if reply.returncode:
            diagnostic = reply.stderr.decode(errors="replace").strip()
            if read_only and process.poll() is None:
                try:
                    code = json.loads(diagnostic)["error"]["code"]
                except (ValueError, KeyError, TypeError):
                    code = None
                if code == "IPC_TIMEOUT":
                    raise TimeoutError(diagnostic)
            raise RuntimeError(f"{args[:2]} exit {reply.returncode}: {diagnostic}")
        return json.loads(reply.stdout)["data"]

    with log.open("xb") as output:
        process = subprocess.Popen([*base, "daemon", "run"], stdout=output, stderr=subprocess.STDOUT,
                                   stdin=subprocess.DEVNULL)
        try:
            until = time.monotonic() + 120
            while not socket.exists():
                require(process.poll() is None and time.monotonic() < until, f"daemon unavailable: {log}")
                time.sleep(.1)
            status = cli("daemon", "status")["resources"]
            group = status["cgroup"]
            require(group["enforced"] and group["complete"] and group["daemon_group"]["high_bytes"] == 512 * MIB
                    and group["daemon_group"]["max_bytes"] == 640 * MIB
                    and group["service_total"]["max_bytes"] == 2048 * MIB, f"missing original cgroup limits: {group}")
            yield cli, process, pathlib.Path(group["daemon_group"]["path"])
            cli("daemon", "stop")
            require(process.wait(timeout=60) == 0, "daemon did not close cleanly")
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def wait_job(cli, job_id, deadline, root, observe=lambda: None):
    while time.monotonic() < deadline:
        headroom(root)
        try:
            observe()
            job = cli("job", "show", job_id)
        except TimeoutError as error:
            with (root / "poll-timeouts.ndjson").open("a") as out:
                print(json.dumps({"job": job_id, "monotonic_s": time.monotonic(), "error": str(error)}), file=out)
            time.sleep(max(0, min(1, deadline - time.monotonic())))
            continue
        if job["state"] == "succeeded":
            return job
        require(job["state"] in ("queued", "running"), f"{job_id}: {job['state']} {job.get('error')}")
        time.sleep(1)
    raise TimeoutError(job_id)


def audit_native(auditor, data, mode):
    audit = subprocess.run([auditor, data, mode], capture_output=True, timeout=600, check=False)
    require(audit.returncode == 0, f"native audit failed: {audit.stderr.decode(errors='replace')[-2000:]}")
    return json.loads(audit.stdout)


@contextlib.contextmanager
def claim_output(data):
    # No-replace publication alone would allow two full seeds to be built at once.
    lock = data.with_name(".seed-" + hashlib.sha256(os.fsencode(data.name)).hexdigest() + ".lock")
    with lock.open("xb") as owner:
        try:
            if os.path.lexists(data):
                raise FileExistsError(data)
            yield
        finally:
            if os.path.samestat(os.fstat(owner.fileno()), lock.lstat()):
                lock.unlink()


@contextlib.contextmanager
def staged_directory(data):
    with prepare_vectors.defer_termination(cli=__name__ == "__main__") as check, claim_output(data):
        with tempfile.TemporaryDirectory(dir=data.parent, prefix=".seed-") as tmp:
            check()
            partial = pathlib.Path(tmp) / data.name
            yield partial, check
            check()
            # Linux RENAME_NOREPLACE also protects an empty directory created during preparation.
            libc = ctypes.CDLL(None, use_errno=True)
            if libc.renameat2(-100, os.fsencode(partial), -100, os.fsencode(data), 1):
                code = ctypes.get_errno()
                raise OSError(code, os.strerror(code), str(data))
    # Check after restoring the handler, including signals deferred during cleanup.
    check()


def copy_seed(seed, data):
    if os.path.lexists(data):
        raise FileExistsError(data)
    block = os.statvfs(data.parent).f_frsize
    required = 0
    for path in seed.rglob("*"):
        if path.is_file():
            info = path.stat()
            required += max(info.st_blocks * 512, (info.st_size + block - 1) // block * block)
    headroom(data.parent, admission_bytes=required)
    with staged_directory(data) as (partial, check):
        # Allocate separate extents and evict only this trial's copied files.
        subprocess.run(["cp", "--reflink=never", "-a", seed, partial], check=True)
        for path in partial.rglob("*"):
            check()
            if not path.is_symlink() and path.is_file():
                with path.open("rb") as stream:
                    os.fsync(stream.fileno())
                    os.posix_fadvise(stream.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)


def run_arm(args, label, binary, httpd, lookup, expected, text_bytes, witnesses):
    root = args.output / label
    root.mkdir(mode=0o700)
    data = root / "data"
    copy_seed(args.output / "seed", data)
    user = f"uid:{os.geteuid()}"
    scopes = ','.join(f'{{user="{user}",project="corpus/p{i}",branch_or_version="vectors"}}' for i in range(8))
    with tempfile.TemporaryDirectory(prefix="a178-") as tmp:
        socket = pathlib.Path(tmp) / "service.sock"
        config = root / "daemon.toml"
        config.write_text(f'[paths]\ndata_dir={json.dumps(str(data))}\nsocket_path={json.dumps(str(socket))}\n'
                          f'[runtime]\nmemory_budget_mib=512\n'
                          f'[retrieval]\nembedding="retained"\nembedding_scopes=[{scopes}]\n[models.retained]\n'
                          f'kind="embedding"\nmodel={json.dumps(lookup.model)}\ndimension=1536\nlocal=true\n'
                          f'endpoint="http://127.0.0.1:{httpd.server_port}/v1"\ntimeout="30s"\n')
        lookup.cached = None
        lookup.pairs.clear()
        lookup.stream = hashlib.sha256()
        before_calls = lookup.requests
        with daemon(binary, config, socket, root / "build.log") as (cli, process, group):
            def events():
                return dict(line.split() for line in (group / "memory.events").read_text().splitlines())
            initial_events = events()
            before_disk = allocation(data)
            before_io, _ = read_proc(process.pid)
            start = time.monotonic()
            cli("index", "sync", "--idempotency-key", "prefix-build")
            samples = []
            first_versions = {}
            later_versions = {}
            check_at = start
            ivf_coverage = []
            def sample():
                nonlocal first_versions, later_versions, check_at
                written, peak = read_proc(process.pid)
                now = time.monotonic()
                samples.append((now - start, written - before_io, peak))
                if now < check_at:
                    return
                check_at = now + (15 if later_versions else 5)
                if not first_versions:
                    progress = cli("index", "status")
                    if not progress["lexical_watermark"] or not progress["vector"]["watermark"]:
                        return
                try:
                    live = audit_native(args.auditor, data, "appends")
                    if set(live) != {"lexical", "vector"}:
                        raise ValueError("native tables missing from live observation")
                except (subprocess.TimeoutExpired, ValueError) as exc:
                    with (root / "native-observation-errors.ndjson").open("a") as out:
                        print(json.dumps({"seconds": now - start, "error": str(exc)}), file=out)
                    return
                vector = live["vector"]
                coverage = [vector["rows"], vector.get("ivf_rows", 0), vector.get("ivf_tail", vector["rows"])]
                if not ivf_coverage or ivf_coverage[-1][1:] != coverage:
                    ivf_coverage.append([now - start, *coverage])
                if not first_versions:
                    first_versions = {table: info["version"] for table, info in live.items()}
                elif not later_versions and all(live[table]["version"] > version for table, version in first_versions.items()):
                    newer = {table: [v for v in live[table]["appends"] if v > version]
                             for table, version in first_versions.items()}
                    if label == "baseline" or all(newer.values()):
                        later_versions = {table: {"observed_version": info["version"], "appends": newer[table]}
                                          for table, info in live.items()}
            try:
                wait_job(cli, "prefix-build", start + args.timeout, root, sample)
            finally:
                publish(root / "samples.json", samples)
                publish(root / "ivf-coverage.json", ivf_coverage)
            seconds = time.monotonic() - start
            io, peak = read_proc(process.pid)
            status = cli("index", "status")
            require(status["indexed_rows"] == args.rows and status["vector"]["indexed_rows"] == expected.total()
                    and status["lexical_watermark"] == status["vector"]["watermark"], "incomplete index")
            require(lookup.pairs == expected, "index-time provider input/vector pairs differ")
            require(events()["oom_kill"] == initial_events["oom_kill"], "daemon cgroup OOM kill")
            logical = text_bytes + expected.total() * 1536 * 4
            metrics = {"rows": args.rows, "vectors": expected.total(), "build_seconds": seconds, "rows_per_s": args.rows / seconds,
                           "logical_text_and_float32_bytes": logical, "process_write_bytes": io - before_io,
                           "write_bytes_per_logical_byte": (io - before_io) / logical, "daemon_max_rss_bytes": peak,
                           "before_allocated_bytes": before_disk, "live_after_allocated_bytes": allocation(data),
                           "embedding_requests": lookup.requests - before_calls, "peak_memory_events": events(),
                           "observed_pair_stream_sha256": lookup.stream.hexdigest(),
                           "pair_multiset_sha256": hashlib.sha256(b"".join(sorted(lookup.pairs.elements()))).hexdigest()}
            require(set(first_versions) == {"lexical", "vector"} and set(later_versions) == set(first_versions),
                    "missing live native transaction samples")
            metrics["native_versions_after_first_published_prefix"] = first_versions
            metrics["later_native_transactions"] = later_versions
            failed_samples = root / "native-observation-errors.ndjson"
            metrics["native_observation_errors"] = len(failed_samples.read_text().splitlines()) if failed_samples.exists() else 0
            metrics["ivf_coverage_samples_sha256"] = sha(root / "ivf-coverage.json")
            trained = [sample for sample in ivf_coverage if sample[2] > 0]
            if trained:
                metrics["first_observed_ivf"] = dict(zip(("seconds", "physical_rows", "indexed_rows", "tail_rows"), trained[0]))
            # 65k crosses several 32 MiB checkpoints. Observe growing native IVF coverage while the build is live.
            if label == "candidate" and expected.total() * 1536 * 4 > 2 * 32 * MIB:
                require(len({row[2] for row in trained if row[1] < expected.total()}) >= 2,
                        "no subsequent coarse IVF checkpoint observed before the final target")
            timeouts = root / "poll-timeouts.ndjson"
            metrics["build_poll_timeouts"] = len(timeouts.read_text().splitlines()) if timeouts.exists() else 0
            publish(root / "build.json", metrics)
        metrics["closed_allocated_bytes"] = allocation(data)
        metrics["closed_index_bytes"] = allocation(data / "search")
        with daemon(binary, config, socket, root / "reopen.log") as (cli, _, _):
            reopened = cli("index", "status")
            require(reopened == status, "cold-reopened status differs")
            witnessed = []
            for part, (query, identity, revision) in sorted(witnesses.items()):
                scope = {"user": user, "project": f"corpus/{part}", "branch_or_version": "vectors", "session": None}
                scope_path = root / f"scope-{part}.json"
                publish(scope_path, scope)
                key = "reopen-" + part
                cli("search", query, "--scope", scope_path, "--idempotency-key", key)
                job = wait_job(cli, key, time.monotonic() + 120, root)
                result = json.loads(job["result"]["output"])
                rows = [item["memory"] for item in result["items"]]
                require(result["mode"] == "hybrid" and all(row["record"]["draft"]["scope"] == scope for row in rows)
                        and any(row["revision"]["key"]["id"] == identity and row["revision"]["commit_seq"] == revision
                                for row in rows), f"failed reopened scope/revision witness: {part}")
                witnessed.append({"partition": part, "id": identity, "revision": revision})
        metrics["reopened_scope_witnesses"] = witnessed
        metrics["closed_ledger_and_native_indexes"] = audit_native(args.auditor, data, "bulk" if label == "candidate" else "incremental")
        publish(root / "result.json", metrics)
        return metrics


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "seeder", "auditor", "corpus", "output"):
        p.add_argument("--" + name, type=lambda s: pathlib.Path(s).resolve(), required=True)
    p.add_argument("--rows", type=int, choices=(8192, 65536), default=8192)
    p.add_argument("--timeout", type=int, default=14400)
    p.add_argument("--first", choices=("baseline", "candidate"), default="baseline")
    p.add_argument("--reuse-baseline", type=pathlib.Path,
                   help="Reuse a completed baseline from the same binaries, source, seed and controller")
    args = p.parse_args()
    headroom(args.output.parent)
    for path in (args.baseline, args.candidate, args.seeder, args.auditor):
        require(path.is_file() and os.access(path, os.X_OK), f"executable missing: {path}")
    require(sha(args.baseline) != sha(args.candidate), "baseline and candidate binaries are identical")
    with staged_directory(args.output) as (trial, check):
        trial.mkdir(mode=0o700)
        publish(trial / "admission.json", {"rows": args.rows, "first": args.first, "started_unix_s": time.time(),
                "binaries": {k: sha(getattr(args, k)) for k in ("baseline", "candidate", "seeder", "auditor")},
                "scripts": {p.name: sha(p) for p in map(pathlib.Path, (__file__, Lookup.__init__.__code__.co_filename,
                                                                    records.__code__.co_filename, prepare_vectors.__file__,
                                                                    verify.__code__.co_filename,
                                                                    available_bytes.__code__.co_filename))}})
        staged = argparse.Namespace(**vars(args))
        staged.output = trial
        manifest, pairs, text_bytes, witnesses = prepare(staged, check)
    with contextlib.closing(AuditedLookup(manifest)) as lookup, server(lookup) as httpd:
        thread = threading.Thread(target=httpd.serve_forever, daemon=True)
        thread.start()
        try:
            results = {}
            if args.reuse_baseline:
                # Recheck the external baseline after the potentially long seed build.
                prior_seed, baseline, provenance = read_baseline(args)
                seed = json.loads((args.output / "seed.json").read_text())
                require(all(prior_seed[key] == seed[key] for key in ("acknowledgements_sha256", "rows", "vectors",
                                                                     "indexed_text_bytes")), "different closed seed")
                require(baseline["pair_multiset_sha256"] == hashlib.sha256(b"".join(sorted(pairs.elements()))).hexdigest()
                        and all((w["id"], w["revision"]) == witnesses[w["partition"]][1:]
                                for w in baseline["reopened_scope_witnesses"]),
                        "missing baseline recovery witnesses")
                results["baseline"] = baseline
                publish(args.output / "reused-baseline.json", provenance)
            labels = ("candidate", "baseline") if args.first == "candidate" else ("baseline", "candidate")
            for label in labels:
                if label not in results:
                    results[label] = run_arm(args, label, getattr(args, label), httpd, lookup, pairs, text_bytes, witnesses)
            publish(args.output / "paired.json", results)
            require(results["candidate"]["write_bytes_per_logical_byte"] < results["baseline"]["write_bytes_per_logical_byte"],
                    "candidate write bytes per logical byte did not decrease; see paired.json")
        finally:
            httpd.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
