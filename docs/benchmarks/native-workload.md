# Native 100-client storage workload

Run this workload against a dedicated test daemon and a separately identified
local embedding provider. It appends 4-KiB capture events and submits conflicting
patches to four specified memories. Every run needs a fresh request namespace
and an empty output path directly under the repository's SSD-backed
`.spike-work/` directory.

From the repository root, with Python 3.11 or newer on Linux:

```sh
python3 -m scripts.native_workload plan.json interval.toml .spike-work/native-workload-low
```

The daemon must allow its own capture input path
`.spike-work/native-workload-low/transcripts` in `access.read_roots` (absolute
path). Seed the store and sync the lexical and vector indexes before starting
the interval. The lexical scope must use keyword search. The hybrid scope
must grant embedding access and its queries must exist in the local provider.

The run plan JSON includes these fields:

| Field | Contents |
| --- | --- |
| `run_id` | Unique identifier, 1–64 ASCII letters, digits, underscores or hyphens. |
| `socket`, `daemon_config`, `scale_receipt` | Absolute paths to the Unix socket, effective daemon TOML, and the seed/coverage evidence for this store. |
| `daemon`, `lookup` | Linux process identities with `pid` and `start_ticks` from procfs. |
| `daemon_sha256`, `daemon_config_sha256`, `scale_receipt_sha256` | SHA-256 of the running executable and the two admitted files. |
| `concurrent_index` | Set to `true` for the mixed-load index-build check. The runner submits an incremental sync halfway through the interval. |
| `oracles.current` | Nonempty list of stable memories, each with `id`, `revision`, `scope` and UTF-8 `claim_sha256`. |
| `oracles.lexical`, `oracles.hybrid_vector` | Lists with `query`, `mode` (`keyword` or `hybrid`), `scope`, `top_k` equal to 20, one or more `required_refs` pairs of memory ID and revision, and optional `expected_rules` and `excluded_ids`. |
| `oracles.scoped_history` | List of snapshots with `scope`, fixed sequence `at`, and `members`, a map from each of 100 distinct IDs to its expected current-memory fields at that sequence. |
| `oracles.corrections` | Four distinct writable test targets, each with `id` and `scope`. Use separate memories for stable current reads. |

Use the native scope representation, including the user, project, session
and branch/version. Freeze `expected_rules` from the seeded memories and
the query's read grant before running the workload. Each entry contains
`id`, `revision` and the rule's own `scope`. The list specifies exactly
which confirmed rules must appear. A rule may omit a project, branch or
session constraint held by the query, provided its remaining constraints
match and the grant permits reading that scope. With this list, `required_refs`
checks scored hits in the query scope. For older plans that omit the list,
a rule in the query scope can satisfy an explicit `required_refs` entry.
An empty rule list requires a result without rules. Excluded IDs apply to
both rules and hits.

With `concurrent_index` enabled, the runner records when the daemon enters
and leaves the build using the process-local counter exposed by
`index status --build-epoch`. The counter continues across storage reopens. It accepts a write or correction only if two samples from the same
active build bracket the entire request. The sync must succeed and advance
the lexical watermark through its admitted target. If the submission reply
is lost, the runner looks up the saved job ID. The intent and terminal
receipts identify the job for later reconciliation.

Example low-memory interval:

```toml
[execution]
seconds = 1800

[reliability]
max_attempts = 1
request_timeout_s = 10
job_timeout_s = 600

[resources]
target_mib = 512
peak_mib = 640
service_total_mib = 2048
```

A scoped-history operation follows every `state_show` continuation at its fixed sequence,
including empty pages, until it can verify all 100 expected members and the terminal cursor.
Each page uses `request_timeout_s`. The complete paginated read uses `job_timeout_s`.

For a short functional check, use 55 seconds to exercise every client role and
duplicate original writes. The runner records each offer, admitted request,
outcome and resource sample. If the process stops early, keep its journals
and reconcile uncertain effects before starting a fresh interval.

For an idle client the offer and admission remain separate journal records
and share one sync before dispatch. If the previous operation is still in
flight, the runner syncs the offer first and checks the client again.
It checks the original deadline after admission in both cases.

The first write from each client creates its transcript exclusively and
syncs both the file and its directory before submission. Later appends
verify the file identity, size and timestamps and sync the file again.
If the file disappears or changes unexpectedly, the client stops.

Each client keeps its durable retrieval job ID in the journal. After submission
is acknowledged, a busy `job_show` is polled again for the same job within the
original completion deadline. If observation fails, that client stops dispatching
requests. The final report
lists operations still in flight at the interval boundary and retains their
eventual outcomes and latency. Each pair of dispatched corrections must share
one target and base revision and produce one committed revision and one
`REVISION_CONFLICT`. Partial rounds identify which participant dispatched.

The report shows offers and successful completions by role for each minute. It
checks complete steady-state minutes against the published role rates, scaled
to 60 seconds. This window includes the ten-corrections-per-minute contract.
The whole interval includes any final partial minute. A completion after the
interval appears in the late count and the whole-run latency distribution.

Each one-second sample records the daemon status sequence and an authorized
`index_status` observation with `include_queue=true`. The observation reads
the bounded active-job index, reports queued and running counts and counts the
actual UTF-8 JSON bytes of waiting job records. Admission reservations use a
separate accounting rule. Index lag is the observed authority sequence minus
the watermark for each named lexical, configured vector and active vector
generation. Sampler calls have their own request IDs and throughput excludes
them. A missing queue or generation measurement leaves a coverage gap.

The runner syncs the preflight record to disk before dispatch. It checks each
new observation immediately while one writer saves samples in order, syncing
each journal entry before publishing its progress snapshot. Up to four samples
can be in flight, including the active write. If all four slots are occupied,
sampling waits for a slot. Missed seconds remain coverage gaps. A write failure
stops the interval.

Each metrics row includes `sample_timing`. The duration `slot_wait_s` covers
the wait for a writer slot, which can begin before the sample is due. It is
null during preflight. The monotonic timestamps `status_started`,
`index_started` and `local_started` mark the start of the daemon status
check, the queue and index check, and local measurements. Compare them with
`observed_monotonic_s` to locate delays. Coverage still uses the actual
observation time. Older journals omit these timings.

Before creating the output directory, the runner checks for 30 GiB of free
space on the output volume and the effective daemon storage volumes. It reads
the authority and search write paths from the daemon's mount namespace,
including nested table data and index mounts. If the search directory has yet
to be created, the check uses its parent. Each sample records the output volume in
`filesystem_free_bytes` and the free space by daemon path in `storage_free_bytes`.
A sampled value below 30 GiB stops the interval.

The initial status check must confirm the daemon and its resource limits.
During the interval, a status reply of `RESOURCE_BUSY` records the sample
number, error code and monotonic time in `metrics.jsonl`. Scheduled offers,
the queue query, procfs readings and fresh cgroup OOM counters continue.
That sample has a null daemon-group measurement and status sequence. Its
queue observation contributes to the high-water counts when available.
Resource coverage and the paired status/index coverage fail for the missing
sample. RSS statistics use only measured daemon groups.

Once the daemon and all other store users have exited, verify the durable
raw and normalized bytes for the interval's acknowledged originals:

```sh
cargo build --locked --example capture_verify
python3 -m scripts.native_workload.verify .spike-work/native-workload-low target/debug/examples/capture_verify
```

The verifier reopens the same store, matches journal identities to the
offered schedule, and checks every accepted capture against its publication
receipt. A completed interval that missed a performance target can still verify
its acknowledged originals. The output retains that interval verdict and its
gaps. When a prepared original has an error outcome, the verifier still checks
the acknowledged originals. If those checks pass, it reports their count and
the number of unresolved preparations (`unreconciled_originals`), then exits
with status 1. The failed writes still require reconciliation.

For those unresolved preparations only, the verifier also tries one
`capture_verify DATA --probe-unacknowledged` batch (up to 60 writers,
16 KiB per JSON line, 600 seconds). A complete batch at the acknowledged
read sequence adds `unacknowledged_readback.status = "checked"` and an
`events` entry per request. Each entry records `original_bytes_present`
with the verified publication revision or `event_missing_at_read` with a
null revision. Absence describes that snapshot only. An unsupported reader,
a changed sequence, a failed byte or receipt check, or an incomplete batch
gives `"unavailable"` without partial results. Neither outcome increases
the verified count, retries a write, or changes the failure exit.

When a correction pair has an invalid outcome, the verifier can still
check acknowledged originals when the complete request journal reproduces
the recorded request summary and the assessment records that failure.
The failure report lists each invalid pair and round in `invalid_corrections`
and includes `unreconciled_originals` even when zero. The command exits
with status 1. Inconsistent journals or failed readbacks of acknowledged
originals prevent a report.

If corrections were offered but no pair competed, the interval still
fails for insufficient coverage. That gap alone allows a successful
original readback with the failed interval verdict preserved.

A short run validates this path at its recorded scale. Corpus
coverage, historical revisions, ANN recall, overload and recovery have
separate acceptance criteria in [the storage specification](../spec/08.md).
