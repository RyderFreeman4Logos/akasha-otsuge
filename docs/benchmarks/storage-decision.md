# ADR-001 — Storage candidate decision

Updated 2026-10-26. **Select SurrealKV 1.0.0 authority with LanceDB 0.40.0
and Lance 13.0.0 derived indexes as the sole backend.** Full concurrent rebuild,
acknowledgement, catch-up and activation acceptance passes on source3b3994a /
native860c32fa. MVP-003 stays open until final review and merge.
The [current evidence matrix](storage-evidence-matrix.md) is the acceptance map.
The dated records below retain historical states and failures, rather than
relabeling them as measurements of the latest executable.

## Selected backend and layout

The specified fallback is SurrealKV 1.0.0 authority at
`4338a790c8edc56ef5ea1e46157427af4815be3c`, with LanceDB 0.40.0 at
`b1b080b97c3edd2fd9f2aae8a3b71ff19487b1f8` and Lance 13.0.0 for derived
lexical/vector retrieval. All three use Apache-2.0; exact transitive identities
and licenses are retained in the isolated spike's Cargo.lock and
[dependency inventory](results/fallback-primitives/dependency-licenses.json).
Helix is excluded from the intended production path for the failures below.

Choose one original-content layout: compressed immutable content in the
SurrealKV authority, with native value-log separation. There is no separate
external blob backend and no SQLite metadata store. The experiment's format2
uses Zstd level1 and a 512 KiB decoded-record bound, VLog threshold256 bytes,
16 MiB VLog segments and full checksum verification. Production format/version
and migration APIs are implemented by #4; the experiment directory is not a
production data-directory format.

One Immediate authority transaction validates the expected revision and commits
immutable revision, head/scope membership, request hash/receipt, durable derived
job and commit sequence. Immutable sequence-keyed revisions plus versioned
head/scope keys support historical reads without replaying the entire event log.
No model, network or external process runs inside that transaction. Failed or
ambiguous calls are reconciled by durable idempotency identity.

LanceDB is reconstructible derived storage. Bounded outbox waves apply before
text/vector watermarks advance through a gap-free prefix; there is no cross-store
transaction claim. Queries combine bounded baseline/delta candidates and validate
current authority/head/scope/permission before returning. Candidate coverage does
not promise global ranking. Model/fingerprint/dimension/chunker identity binds
to the exact original import manifest; incompatible bundles are refused.
Activation requires complete native coverage and current watermarks, then commits
the active pointer under the ordinary writer lock. Public offline prune/retire
operations preserve authority history and receipts; this is not online GC.

## Measured operating envelope

| Parameter | Required low profile | Required high profile |
| --- | --- | --- |
| Steady RSS P99 / peak | 512 / 640 MiB | 2048 / 2048 MiB |
| KV memtable / block cache / target SST | 8 / 32 / 8 MiB | 64 / 128 / 64 MiB |
| Memtable stall threshold | 2 | 2 |
| Mixed workload clients | 100 | 100 |
| Operation / heavy-search admission | 4 / 1 | 4 / 1 |
| Baseline and delta build admission | one shared slot | one shared slot |

Native settings include retained version history, strict WAL recovery, one
shared Lance Session per authority, FTS shard1/partition32, bounded scan/shuffle
buffers and streaming IVF training. The measured GNU libc startup setting is
`MALLOC_MMAP_THRESHOLD_=131072`. Controllers record these values; production
consumers must preserve and validate the resource contract rather than assume
cache limits alone bound RSS. No upstream engine source was patched.

Both full 1,800-second mixed profiles pass, with original native identities in
the matrix. The final 3,840-second low-profile concurrent case executes 108,641
requests out of 108,672 planned, with zero operation errors and 10,391 expected
write conflicts. Throughput/P95: durable writes21.294/s/45ms, current2.4/s/55ms,
BM251.188802/s/28.447s, ANN0.249479/s/11.174s, history0.25/s/186ms and
correction0.2/s/47ms. Current/history/corpus/scope oracles pass. During construction,
3,123 BM25 and655 ANN requests complete; the workload includes768 actual corpus
corrections. The complete11,428,831-text/1,000,000-vector build takes2,632.432s;
whole measurement3,852.107s. RSS P99/max509,325,312/553,222,144B, no OOM.

There are371 ten-second disk samples. Total observed allocation peaks at
137,661,698,048B; minimum filesystem free space is397,265,436,672B. Native write
reservation and category caps remain unchanged. These samples do not prove an
instantaneous quota or exclusive Btrfs extent ownership. The42 compressed shards
occupy43,986,181,099B; the84,147,341,473B expanded stream is never retained.
Existing writable storage is sufficient; no extra250GB directory is required.

The full original-manifest binding separately passes139 commands/67 identical
before-and-after witnesses without reimport, state changes or extended deadlines.
[The final archive](results/fallback-full-rebuild-r3/summary.json) contains2,116
files/22,486,670B, SHA256
`ae38a323030c3b5058550945a7b1368f270ae975147f75457b0337c18272539a`.
All82,587 seed/workload acknowledgements match in323 native batches, with no
unlogged committed sequence. Eight original vector outputs replay in26 commands;
candidate5 catches up in552.448s and activates. Both watermarks equal392298.
The78 before/79 after witnesses preserve32 historical versions, eight original
current bodies,16 generation-specific receipts, eight BM25/eight ANN queries,
and reject four incompatible bundles after activation. Each follow-up satisfies
the low640MiB bound, exact process/unit exit and scratch cleanup. No model call
or regenerated vector was needed. Build-end370032 remains a separate checkpoint.

The archive includes frozen source/helpers, original commands/configuration,
manifest-binding results, workload/content oracles, raw process/disk samples and
all six follow-up receipts. Its files.json binds each member; archive readback
verifies every member and the complete set. The measured source3b3994a passed
its exact-HEAD gate, independent R3 source review and Linux CI40088656119 before
full admission. Final evidence/ADR review is a separate merge prerequisite.

## Acceptance limits and next dependency

Process-crash recovery is verified; arbitrary hardware power-loss safety is not.
The two earlier full concurrent OOMs, failed diagnostics and unlogged unknown
outcomes remain in their immutable archives. Production daemon hot reload,
automatic quarantine, worker containment, model timeouts, four-host integration,
backup/migration and protocol-level50GB acceptance are separate required Issues.
No spike receipt is attributed to an installed binary or a live user service.

The probes remain outside the root Cargo workspace. After #3 review/merge,
#4 adds the selected authority and persistence contract; #10 adds its derived
retrieval path. The rejected prototype does not enter either production path.
Do not retain multiple selectable storage backends or add an alternative store.

## Historical candidate and repair records

The following records describe their own checkpoints. Pending-state wording in
these historical entries is superseded only by the current matrix and final
receipts above; their metrics and failed outcomes remain unchanged.

## Helix candidate: failed full-data low-memory recovery

The pinned Helix v3.5.1 / SDK 3.0.0 candidate imported the complete manifest:
11,428,831 documents, 50,000,002,783 eligible unique UTF-8 bytes and one million
real 1536-dimensional vectors. Its smaller transaction/history/search/concurrency
diagnostics passed. Full-size indexes and sustained workloads did not pass.

The original unique ordinal-index preparation exhausted its 7,200-second
observation window. That timeout alone did not eliminate the backend. After
implementing ordinary immutable-source lookup with duplicate rejection and an
exact-operation abort, the full cleanup was deliberately interrupted under 2GiB
and reopened under the low profile, with its original absolute deadline retained.

All three low-profile runs failed with systemd `oom-kill` under a 640MiB resource
group and swap disabled:

| Run | Native binary SHA-256 prefix | Changed setting | Seconds | Sampled native RSS max |
| --- | --- | --- | ---: | ---: |
| low-v1 | 4e50aeb7 | baseline | 175.399 | 595,562,496B |
| low-v2 | 2dea2798 | compaction ranges 4 to 1 | 44.399 | 674,660,352B |
| low-v3 | 006fbe3c | encoded prefetch 2MiB to 256KiB | 16.142 | 676,163,584B |

These are successive recovery states, not paired timing measurements. The
resource group includes the observer and page cache; RSS sampling may miss the
terminal peak. The first failure does not establish a sustained RSS violation.
All three do establish failed completion under the required recovery budget.
Observer exit events are absent after OOM; journal records supply the terminal
classification. Exact processes are gone, units inactive and retained artifact
hashes verified. Explicit abandonment preserves failed outcomes and unknown
effects; the database was not presented as cleanly aborted. It has since been
[retired as an unused experiment](results/retired-helix-database/summary.json),
with original metadata and failure evidence retained separately.

[Raw evidence and per-file hashes](results/compaction-range-recovery/) preserve
the controlled crash, three failed runs, exact settings, journal messages,
memory samples and single-setting RED/GREEN checks. Neither tuning change solved
the failure. This rejects the tested candidate for the frozen MVP contract; it
does not prove that every possible Helix configuration or future version fails.
No memory/latency threshold was weakened and no deadline was reset.

## Required fallback: validation in progress

Proceed only with the fallback already named in the specification: Apache-2.0
[SurrealKV 1.0.0](https://github.com/surrealdb/surrealkv/releases/tag/v1.0.0),
commit `4338a790c8edc56ef5ea1e46157427af4815be3c`, for authority, and
[LanceDB 0.40.0](https://github.com/lancedb/lancedb/releases/tag/v0.40.0),
commit `b1b080b97c3edd2fd9f2aae8a3b71ff19487b1f8`, for derived search.
No production dependency has yet been added. The isolated probe now pins the
lockfile and dependency licenses, and passes native transaction/crash/history,
small BM25/IVF, bounded resumable import, authority WAL-corruption and isolated
kernel ENOSPC checks. Initial inline-value WAL replay stalled under the low
profile; native VLog corrects that layout problem on 38,462 real vectors, with
all original bytes verified after direct low reopen. See the
[measured layout comparison](results/fallback-vlog/summary.json), including the
intentional stop and unchanged limits. Compressed full import and low-memory
verification of every original record now pass. Full-corpus 100k history and
all-record native backfill also pass; see the [retained receipts](results/fallback-full-history-backfill/).
Full native text/vector index coverage now passes with bounded scan I/O,
streaming IVF training, private scratch and one build worker. Both full required
sustained profiles, write burst/overload and offline version pruning now pass
below; fresh construction and the remaining recovery matrix are still unproven. All failed attempts and
the original native deadline remain retained. Reuse source shards and query oracles, and do not retain
an expanded corpus copy.

The [frozen contract](storage-contract.md) and [remaining checklist](../plan/todo.md)
apply unchanged. If this route also fails a required contract, report the concrete
failure and decision needed; do not choose a third backend or mark dependent
Issues complete.

### Shared workload and real-shard outbox

[Outbox receipts](results/fallback-history100k-catchup/summary.json) verify all
100,000 text-only jobs and activation on the real 38,462-vector shard.
[Shared workload receipts](results/fallback-shared-workload/summary.json) preserve
the original scheduler, thresholds, fixtures and independent Python oracle for
both candidates. Fallback passes burst, a 60-second mixed run (1,698 requests,
22.2 successful writes/s, write P95 219ms, sampled RSS max 299,061,248B), and
12,031-request overload with 0.621s drain. The 16-record mixed fixture additionally
checks unvectorized current/BM25 results in every scope. Helix compatibility is
retained separately; none of these diagnostics replaces full-size acceptance.

The final admission-only correction has a retained failing control and passing
controls for both rebuilt backends: malformed full-scale evidence is rejected
before authority initialization. Runtime measurements remain bound to their
recorded earlier binaries; the correction does not change scheduling or queries.

### Full index training bound

[Training receipts](results/fallback-index-training/summary.json) preserve two
failures. With scan I/O bounded, full FTS completes but vector training OOMs at
640MiB. The existing native streaming API keeps sample_rate=16 while limiting
each batch to four vectors per partition. At one million vectors it completes
training in 17.845s and assigns every vector to a partition; sampled RSS maximum
is 466,124,800B, with no OOM. The separate page-metadata spill finalization then
fails with ENOENT, so this is not full-index acceptance. The bounded syscall
diagnostic and following scratch correction are recorded below.

Release Clippy/build, six units and 48 native search checks pass for this change.
The locked Lance crate archives and the inspected training source hashes match;
no upstream source is modified. Partition count, total sample budget, iteration
limit, resource profile and original absolute deadline are retained. Cumulative
inner k-means iterations are not unique row coverage or a trustworthy total.

### Private native scratch

[File-syscall and cleanup evidence](results/fallback-private-scratch/summary.json)
reproduces the ENOENT: a scratch file is created, but its final rename fails; no
removal of that file or directory appears in the traced process tree. The actor
that removed it is not established. A private observer copy permits only its
exact strace parent for this diagnostic; its timings are not acceptance.

The ordinary observer now places TMPDIR beside its owned receipts and removes
it only after every native descendant exits. Three native controls cover success,
failure and live-descendant cleanup refusal; all four procfs controls still pass.
The same native binary then completes shuffle on full data, but OOMs at partition
584/1000 during merge. After exact process and unit exit checks, 6,150,127,616B of
that attempt's exclusive scratch is removed; authority and committed indexes stay
intact. The single-worker result is recorded below; sustained workload acceptance
remains open.

For new runs, `spikes/measure.py` creates a private `.akasha-scratch` directory
beside the sample receipt. Set `AKASHA_SCRATCH_ROOT` to an absolute, symlink-free
path on the desired measurement filesystem to share a root across runs. The
observer checks the actual scratch directory against the run’s disk reserve before
starting a worker with a disk plan. Each sample rechecks the temporary volume.
The worker can consume its planned workspace. If the available space drops below
30 GiB (or the initial minimum, if lower), or the probe fails, the observer stops
its worker and records a failed run even if the worker exits successfully.
Space can still fall between samples.

The observer records a lease under `leases/`. It includes the owner PID and start
time, service cgroup, receipt path, expiry and optional `AKASHA_SCRATCH_ISSUE`
label. Keep archives, packages, and receipts outside run directories.

The observer syncs samples and a `native_exit` event to disk before releasing
scratch. If executable inspection or sampling fails, the observer first stops
the worker and records its actual exit code and the observation error. A run
with an observation or space error fails even if the worker exits successfully
or reports the signal expected by an interruption test.
A failure to sync the exit record leaves a marked directory for crash
recovery. Without user extended attributes the observer attempts cleanup
while it still holds the directory open. Only the final `exit` event includes
the cleanup result. If that event is missing, the run is incomplete even if
scratch was already removed. A false `lease_retirement_confirmed` alongside
`removed: true` means the data is gone but the lease may reappear on restart.
Registrations expire after 86,400 seconds by default. Set
`AKASHA_SCRATCH_TTL_SECONDS` before starting a run to change that interval.
Inspect the registered paths and reasons for retaining them with
`python3 scripts/cleanup_scratch.py --root /absolute/path/to/.akasha-scratch`.
Repeat with `--apply` to remove eligible runs. Run the collector in the owner's
PID namespace with access to its same-user processes. Keep use of the private
run directory within the measured service. An inaccessible process,
open handle, mount, or nested Btrfs subvolume can keep a run in the report.
Version 2 leases record when the pinned directory has been unlinked. If its
path disappears without this confirmation, the collector retains the lease
because the directory may have moved. A cleanup result with `payload_unlinked`
true and `removed` false means the observer saw the deletion but could not
confirm persistence. Version 1 leases keep their original missing-path retry
behavior after a failed directory sync.
For crash recovery the observer persists a random registration ID on the native
directory itself. Filesystems without user extended attributes permit cleanup
by the live observer only. Unregistered directories and historical campaigns
require their own custody checks.

The generation diagnostic writes a separate `cleanup.json` in its output
directory. For new runs, require both `removed` and
`removal_persistence_confirmed`. If only the first is true, the directory
was removed but syncing its parent failed. The diagnostic fails and keeps
the reason alongside the original error. Older receipts lack this confirmation.

### Full native index coverage

[The single-worker receipt](results/fallback-full-index/summary.json) completes
all 1,000 IVF partitions in 164.265s. Native index statistics verify every declared
11,428,831 text row and 1,000,000 vector row is indexed, with no unindexed rows.
The generation is ready; pending work and activation are separate. The unchanged
640MiB hard limit, disabled swap and original absolute deadline remain in force.
Sampled RSS maximum/P99 is 610,480,128B, with no OOM; this build measurement does
not satisfy or substitute for the steady 512MiB P99 workload criterion. The
observer confirms private scratch removal after process exit.

The only change from the preceding merge failure is the existing native worker
limit from two to one. Total training sample, partition count and iteration limit
are unchanged. Full exact-ANN queries, ordinary-change catch-up/activation, both
30-minute profiles, cold reads and the remaining failure matrix are still open.

### Full-query memory and scoped dictionaries

[Query diagnosis and layout controls](results/fallback-scoped-fts/summary.json)
show the original full BM25 query cannot meet the low profile: the first query
times out at180s, including with I/O concurrency reduced to1. Native source loads
and retains all435 token dictionaries (861,893,690B of files). The same query,
unchanged low engine caches and I/O1 in a2GiB diagnostic group, returns in7.170s
with RSS1,157,300,224B. This diagnoses residency; it is not low-profile acceptance.

New generations place each source body in exactly one nullable scope column,
with a separate native FTS index for each of the eight frozen scopes. The query
selects that column explicitly and still filters scope. Original body bytes are
not duplicated among columns. Persisted layout identity preserves legacy
generations and the delta-table shape. Seven native units,70 native search and
legacy-layout checks, and103 lifecycle checks pass under the low group. Full
scoped-generation acceptance is pending; source/authority data is reused.

[Full scope-column backfill](results/fallback-scoped-backfill/summary.json) now
covers all11,428,831 text rows and1,000,000 vectors in974.591s; sampled RSS max
is276,017,152B. The first scoped index attempt is interrupted at205.737s by the
controller parsing an incomplete trailing progress line. Its last samples show
no OOM; there is no native terminal exit receipt. Exact process/unit exit and
owned scratch cleanup are verified before explicit abandonment. A deterministic
RED/GREEN check fixes the observer to read only newline-terminated records while
still rejecting malformed complete records. The successor uses the same native
binary and original persisted index deadline.

[The subsequent full scoped-index runs](results/fallback-scoped-index/summary.json)
retain two distinct outcomes. R2 completes all eight text indexes, then its unit
is OOM-killed during vector partition merge at812/1000 after2374.023s. Its observer
has no native exit record; systemd's journal establishes the unit OOM. Last sampled
OOM counters precede the failure and do not override the journal. Exact processes
and unit are gone before6,150,127,616 allocated bytes of private scratch are removed.
R3 uses the same native binary and640MiB hard limit in a fresh process, preserves
the original deadline, and completes full native coverage in193.798s without OOM.
However, sampled process-tree RSS reaches691,322,880B, exceeding the671,088,640B
peak criterion. Its functional recovery passes; its resource gate fails. The hard
cgroup limit does not replace the frozen RSS test. Uninterrupted bounded building
and sustained workloads still require acceptance.

The reference-query harness now retains all32 exact-ANN references and supports
an explicit generation. A timeout records the child identity, partial output and
exit before failing. The initial failed run lacked those child receipts; its
cgroup samples and that limitation remain archived.

[The full generation2 query run](results/fallback-scoped-query/summary.json) now
passes64 BM25/ANN queries across all eight scopes and1,292 native invocations.
It verifies1,195 distinct candidates against source authority. All32 ANN queries
are compared with their exact top20 references over the complete million-vector
corpus; mean recall@20 is0.9125. This is a measured value, not a newly invented
acceptance threshold. Elapsed time is334.933s; sampled RSS maximum/P99 is
392,826,880/359,129,088B, including the Python query driver. The group retains
memory.high512MiB, memory.max640MiB, zero swap and no OOM. All commands, identities,
artifact hashes and scratch cleanup verify. BM25 expected rank, full file-cache
coldness, live permission changes and sustained workload are separate tests.

### Cold-file preparation and workload reservations

[The real-shard cold case](results/fallback-cold-workload/summary.json) verifies
all2,383 owned database files have zero resident pages immediately before engine
launch, under the same exclusive database lock. This is measured with mincore
after per-file fsync/fadvise; host caches are untouched. Those files were already
nonresident at admission. A separate warm-file test proves eviction and unchanged
bytes, and rejects foreign locks, competing owners and symlinks.

The subsequent60s/100-client case completes1,698 requests,144 synthetic and144
corpus current checks,72 BM25 queries and15 ANN queries. All original rates and
latencies pass; sampled RSS maximum/P99 is324,235,264B. Raw cold-file receipts,
commands, memory and request records are hashed; completed reuse is unchanged.
This covers38,462 real vectors and does not establish full-corpus cold coverage
or either30-minute profile.

Full workload admission previously omitted the45GB rebuild allowance when the
pinned generation was2. Both the native shared scheduler and controller now
retain81,212,254,720B for either generation. Native and controller RED/GREEN
controls verify that boundary before database access. Both candidates' release
units and Clippy pass; no frozen acceptance threshold changed.

### Derived corruption and experiment cleanup

[The corruption fixture](results/fallback-derived-corruption/summary.json)
passes85 native checks. It truncates both text-token and vector-index files only
after their native processes exit. BM25 fails on the zero-sized token object;
ANN fails with UnexpectedEof. Neither returns a success body. The fixture moves
the damaged generation offline, builds a new generation from unchanged authority,
and verifies BM25 and ANN in all eight scopes. Complete authority verification
retains the original source hash before and after rebuild. This is explicit
offline quarantine on1,057 synthetic records, not product automatic quarantine.

The first fixture attempt expected a filename absent from Lance's memory-store
error. Its native failure and missing child-identity limitation are retained;
the corrected driver records command/PID/start before each invocation. The final
run takes6.910s, sampled process-tree RSS max142,204,928B. Native processes, unit,
temporary fixture and scratch are confirmed gone.

The unused rejected Helix database contained20,134 files with38,603,812,864
allocated bytes. Exact ownership, stopped known consumers, exclusive locks and
retained receipt hashes were checked before deletion. Its path is absent and
its import/failure metadata is archived. Btrfs free space rose from168,431,259,648
to206,998,777,856B at later verification; delayed reclaim and concurrent activity
prevent exact attribution of that delta. Source shards and active fallback data
remain available; this retired database cannot be reused by later acceptance.

### Full backlog, budget drain and activation

[The full-data transition](results/fallback-full-profile-drain/summary.json)
first advances256 of100,000 pending jobs in the low profile, then resumes under
the high profile with the same persisted deadline. At4,864 completions the harness
requests512MiB while reporting effective2048MiB and draining. The real exclusive
operation lock refuses new low-profile admission. The high native job finishes
naturally in34.092s, sampled RSS max215,044,096B; low reopen takes2.004s at
24,432,640B and leaves the completed checkpoint bytes unchanged. Both watermarks
reach100,000 and generation2 activates at that sequence. Exact child/unit exit,
artifact hashes and private scratch cleanup verify for every operation.

This verifies the experiment operation controller and controlled reopen. Product
daemon hot reload is still separate. The following historical recheck fails
explicitly because it reused the original verifier's expired durable deadline;
there is no content mismatch or OOM. That failure is retained. A new verification
identity is required to recheck history without extending the old operation.

[Explicit verifier identities](results/fallback-verification-identity/summary.json)
now provide that boundary. The old CLI rejects the new form in the retained RED
run. The new native/controller path passes22 cases, including exact same-identity
deadline reuse and malformed-ID refusal. A release unit proves a new identity
leaves the original expired deadline unchanged; the controller observes only the
matching checkpoint. Nine release units, three controller units and Clippy pass.
The independently identified post-activation check verifies all100,000 changes
and5,163 historical invariants in4.015s observed elapsed time, sampled RSS max
72,450,048B. This adds no seed changes and does not relax expired-job handling.

The [first full cold mixed workload](results/fallback-full-cold-workload-r1/summary.json)
fails with a journal-confirmed group OOM after2.749s. Before launch, the exclusive
owner verifies all47,108 files have zero resident pages, covering138,284,851,200
allocated bytes. This proves cold preparation only. The last durable checkpoint
has29/1,698 requests and commit100070; the native terminal receipt is absent.
Exact native/controller termination, artifact hashes and private scratch cleanup
are reconciled, then the run is explicitly abandoned without replaying writes.
Concurrent heavy searches share four general permits; bounding their combined
working set is the next controlled change. Single-query success did not prove
concurrent workload acceptance, and the separate build peak remains unresolved.

[Allocator isolation](results/fallback-allocator-diagnosis/summary.json) narrows
this failure. One heavy-search permit still OOMs. Keeping the low engine settings
under a diagnostic2GiB cgroup reveals about1.06GB RSS. A child-only malloc_info
sampler then observes29 glibc arenas retaining729,096,192B at shutdown, of which
728,283,099B is free; the largest sampled live-allocation estimate is244,664,286B.
These allocator samples are not simultaneous RSS measurements and do not account
for every direct mapping. They support retained free arenas as the dominant
cause, rather than a claim that every retained byte is live application data.

The GNU libc2.36 [allocation tunable documentation](https://sourceware.org/glibc/manual/2.36/html_node/Memory-Allocation-Tunables.html)
explains that a fixed mmap threshold disables its dynamic adjustment and allows
large allocations to be returned on free. A control changes only the launch-time
MALLOC_MMAP_THRESHOLD_=131072 setting, restores the original640MiB cgroup and
one-second observer, and removes the diagnostic preload. Full cold workload RSS
max/P99 falls to363,409,408B with no OOM. Content and derived-state checks pass,
but BM25 reaches only49 in-window successes in60s, below the unchanged1/s gate.
The result remains failed. A [two-search control](results/fallback-heavy-two-control/summary.json)
also meets short-run memory (max/P99 530,878,464B) but only44 BM25 and10 ANN
requests finish inside60s. It is reverted to the verified single-search policy;
the subsequent query-stage profiling below precedes another performance change.
Ten fallback and13 Helix release units plus both Clippy checks cover the shared
admission behavior. Waiting search requests leave general permits available to
ordinary reads/writes. Generation and case controllers now apply the fixed GNU
allocator threshold at child startup, and observer receipts record it. No
long-duration or build-memory acceptance is inferred from these controls.

[Isolated query-stage profiling](results/fallback-query-stages/summary.json)
measures the full cold60s case with one heavy-search permit. It completes all1,698
requests and content checks, with sampled RSS maximum360,960,000B. Mean baseline
result-stream time is0.391s for BM25 and1.108s for ANN; connection/table setup
takes milliseconds, and delta-text queries average0.035s total. The opened table
retains the shared Lance session; no early-connection-drop defect is demonstrated.
Instrumentation changes timing, so this pass does not erase earlier canonical
throughput failures. Their run-to-run difference remains unattributed because
host contention was not recorded. Subsequent observer samples now retain host
load and CPU/memory/I/O pressure; a dedicated-service smoke verifies those fields.
The next required measurement is the first canonical30-minute low case, using
the unchanged native binary and frozen thresholds, not another short diagnostic.


[The first canonical1800s low workload](results/fallback-full-sustained-low-r1/summary.json)
completes50,536 recorded requests in1811.135s. All current/history/source and
final derived-content oracles pass, including581 unvectorized current reads and
198 unvectorized BM25 queries across all eight scopes. Both watermarks reach
147083 and drain takes7.912s. RSS P99/max is430,141,440/453,545,984B with no OOM;
low sustained memory passes. BM25 reaches0.968889/s and BM25/ANN P95 exceed60s,
so the complete case fails. High and full burst/overload remain unrun.

The unchanged delta-text refresh replaces its entire FTS index on each batch.
The retained native callbacks show691 builds,8,286,832 repeated tokenizations,
1652.439 aggregate seconds in tokenization stages and467,116 progress events.
Each event currently persists a checkpoint. Host I/O pressure averages30.36%
for the sampled ten-second `some` values; this is pressure evidence, not device
bandwidth or attribution to another process. Source and measured repetition
justify investigating the pinned Lance incremental FTS path before repeating
full performance acceptance. Original thresholds and this failed result remain.

[Concurrent rebuild entrypoint](results/fallback-concurrent-rebuild/summary.json)
keeps the old generation active while the same authority builds its candidate.
The small60s/100-client fixture completes1,698 requests; nine ordinary commits
and one completed query of each search type fall within the build's sequence
interval. Eight corrupted receipts are rejected. All103 lifecycle commands and
six crash barriers pass separately; those direct subprocess checks are functional
evidence, not cgroup memory acceptance. Ten fallback and13 Helix release units,
both release Clippy checks and six controller units cover the shared plumbing.
The controller now accepts positive u64 generation identities so a fresh third
generation can exercise the full build. Full concurrent rebuild and bounded
uninterrupted full-build acceptance remain pending.

[Incremental delta FTS](results/fallback-incremental-text/summary.json) changes
only the text update path: merge the current index with new fragments, retaining
the original pending-wave deadline and complete native coverage before receipt
publication. A native regression observes three tokenized documents for one new
document before the fix and exactly one afterward. The104-command lifecycle
fixture covers six SIGKILL barriers and rejection/recovery of an incorrect FTS
budget; the same-authority workload again passes1,698 requests. Ten release units,
release all-targets Clippy and six controller tests pass. Child launch explicitly
supplies one FTS worker and32MiB because Lance omits build-time limits from stored
index metadata. Full-data measurements follow below.

[The subsequent full cold60s diagnosis](results/fallback-full-incremental-text-r1/summary.json)
passes all1,698 requests and unchanged short-run thresholds. BM25 achieves1.2/s
with P95 1.474s; ANN achieves0.25/s with P95 1.603s. RSS P99/max is367,230,976B,
and both watermarks reach148183 with0.044s drain. The observer verifies56,261
owned files have no resident pages after eviction. Delta FTS now tokenizes775
new documents across592 updates, taking4.776s aggregate in tokenization stages.
This short result does not establish sustained performance.

[The subsequent1800s low run](results/fallback-full-sustained-low-r2/summary.json)
fails sustained search performance after1,818.988s: BM25 achieves0.638889/s and
ANN0.2/s. Both histogram P95 values exceed60s; raw scheduled-latency P95 is
764.259s for BM25 and315.032s for ANN. These include scheduling debt before
native admission. All49,856 recorded operations have zero errors, current-content
and scoped oracles pass, RSS P99/max is441,647,104/452,685,824B with no OOM,
and both watermarks reach182001 with15.167s drain. Delta tokenization falls to
21,854 new documents across9,480 updates and97.313s of tokenizer stages.
An inference from request completion/scheduling times estimates search service
cost rising from0.85s to1.77s across successive five-minute windows. This includes
admission overhead and is not direct phase timing; inspect growing fragment and
metadata work before raising search concurrency. High, burst and overload remain
unrun. All exact processes, units, scratch removal and archived hashes are checked.

### Actual corpus-candidate lifecycle driver

[The small native fixture](results/fallback-corpus-lifecycle/summary.json) passes
16 cases across eight scopes and both search modes,64 logical revisions and756
native commands. It corrects, rescopes, retracts and restores real returned
candidates, checks stale-hit rejection and exact current/history bodies, restores
original vectors, and revokes/restores live permissions. A SIGKILL after a durable
commit but before reply-cache publication resumes with the identical receipt and
no duplicate revision. Completed reuse leaves all case files unchanged; changed
fixture/reply bytes and seven forged current-entry fields are rejected.

The initial collector incorrectly expected a `reused` field, and its first
continuation lacked an import path. Both failures are retained separately; the
continuation verifies the existing native result and runs only remaining controls.
All ten observer services and native children exit, and the owned fixture is
removed. This serial driver establishes neither full-data behavior nor simultaneous
query/build scheduling. No production code changed in this driver leaf.

### Delta scope-filter scan

[Direct phase diagnosis and the scope-index fix](results/fallback-delta-scope/summary.json)
retain32 successful full-data queries,35 native commands and the actual physical
query plan. Delta text spends0.579s on average streaming results, versus0.021s
opening the table; its scope filter scans all11,091 fragments. The baseline plan
already uses `scope_bitmap(Bitmap)`. The diagnostic collector's64-stage assertion
was incorrect because the vector delta is empty:48 actual stages are verified
without repeating the queries. No connection-lifetime defect is inferred.

Both delta families now build and incrementally maintain the same scope bitmap
as baseline tables. Indexed completion and activation require scope/search index
coverage. Existing pending-wave identity, original deadline and native append
reconciliation remain unchanged. A native regression fails on the old scan plan,
then passes both BM25 and ANN bitmap plans and scoped results. The initial
zero-test filter and missing fixture owner are retained as setup failures, not
behavioral RED. Eleven release units and all-targets Clippy pass;104 lifecycle
commands cover six SIGKILL barriers, including partial index-publication recovery.
The small concurrent fixture passes1,698 requests and eight negative controls.

The following full cold60s control passes all1,698 requests and original short-run
thresholds: BM251.2/s with P951.539s, ANN0.25/s with P952.462s, and RSS P99/max
385,216,512B. Both watermarks reach183192 with0.164s drain. The source and binary
are frozen, raw artifacts are hashed, all measured children and units exit, and
owned temporary fixtures/scratch are removed. Full sustained performance after
this change, uninterrupted bounded build and concurrent full rebuild remain open.

### Full corpus-candidate lifecycle

[The full-data serial lifecycle run](results/fallback-full-corpus-lifecycle/summary.json)
passes16 distinct real returned candidates across eight scopes and both search
modes,64 logical revisions and755 native commands in306.902s. It uses eight pinned
real vectors and a broad BM25 `history` term to select neighbors outside all3,840
fixed performance-query IDs; this fixture is not an ANN-recall benchmark. The
authority contains the same50,000,002,783 unique UTF-8 bytes,11,428,831 documents
and one million original vectors.

Corrections, scope moves, retractions and original-body/vector restorations all
pass committed/indexed receipt, stale-hit, exact current/history and live permission
checks. Active generation2 remains unchanged, both watermarks reach183256, and
pending waves are empty. RSS max is255,275,008B without OOM; raw reply/source hashes,
755 child identities, controller exit, service inactivity and scratch removal are
verified. This closes the serial full-candidate gap. Concurrent query/build
scheduling and sustained throughput are separate unfinished requirements.

### Required full low-profile sustained pass

[The corrected 1800-second low run](results/fallback-full-sustained-low-r3/summary.json)
passes the unchanged contract on the complete corpus and100 clients. All50,931
recorded requests and34,460 distinct commits pass independent content/history/
scope checks. BM25 achieves1.188333/s with P9516.712s; ANN achieves0.248889/s with
P9511.424s. Writes achieve18.916667/s/P950.077s, current reads P950.100s and
history pages P950.248s. Every operation category reports zero errors.

RSS P99/max is458,305,536/493,187,072B, below the512/640MiB limits. Both watermarks
reach217716; remaining work is zero after6.570s drain. The observer spans1810.039s,
including startup/drain. Owned-file cold preparation covers180,789 files and
reduces92,407 resident pages to zero. Artifact hashes, the independent request
oracle, exact native/controller exits, inactive unit and scratch removal verify.

The measured native binary remains `3ef94b16...8401` from7fba9f0. All raw receipts,
frozen controllers and source bytes verified against that commit are archived.
Earlier failed runs remain unchanged. The high-profile and burst/overload results
follow below. Fresh bounded full construction, concurrent rebuild and its peak
disk bound still block backend selection and Issue#3 closure.

### Full offline version reclamation

[Full pruning receipts](results/fallback-full-prune/summary.json) verify the
public offline operation on active generation2 after the passing low run.
Under the640MiB/no-swap group it completes in349.791s, with native RSS max
200,458,240B and no OOM. The kernel reports cgroup peak671,350,784B, including
page cache and the observer; that metric is retained separately from native RSS.
Four tables remove41,326 obsolete versions and40,540,456,938 native-reported bytes,
with zero failed deletes. Current versions and row counts remain unchanged.

All42 before/after JSON witnesses match exactly: authority/indexed receipts,
current source records, historical reads/pages and scoped BM25/ANN queries.
Active generation2, committed217716 and both drained watermarks are unchanged.
Exact process identities, inactive services, raw hashes and scratch removal
verify. Completed controller reuse leaves state unchanged and executes no native
command; its disposable binary copy is then retired, so later reuse of that
controller is not claimed. The first witness attempt omitted the8192 file limit
and failed its first read with EMFILE before pruning; its evidence is retained.

Per-inode allocated bytes decrease from172,911,669,248 to131,838,787,584B.
Filesystem free space increases from362,145,644,544 to402,619,510,784B at the
paired snapshots. Btrfs shared extents and unrelated host activity mean these
are separate measurements, not an exclusive-allocation assertion. Authority
and inactive generation1 remain intact; the latter still occupies48,655,896,576
allocated bytes. Safe inactive-generation retirement and the physical peak of
the next full concurrent build remain open. No online pruning is claimed.

### Required full high profile, burst and overload

[The remaining full workload cases](results/fallback-full-high-burst-overload-r3/summary.json)
pass with the same frozen `3ef94b16...8401` native binary and original configs.
The high1800s/100-client case records50,940 requests and36,049 distinct commits;
all content/history/scope oracles pass with zero operation errors. BM25 achieves
1.195/s/P958.489s and ANN0.248889/s/P958.805s; writes achieve19.799444/s/P950.072s.
RSS P99/max is709,939,200/763,740,160B, within the2GiB profile. The observer spans
1809.047s and the outbox drains in5.078s to committed/text/vector253765. Owned-file
cold preparation covers48,232 files and reduces73,573 resident pages to zero.

The low-profile100-client write burst completes all100 writes, P950.097s, with
RSS max313,585,664B and no remaining drain. The60s low-profile overload records
7,300 writes:6,507 succeed and793 return expected revision conflicts; none are
operation errors. Write P95 is2.051s, RSS max353,767,424B and drain1.434s, below
the unchanged300s bound. Both watermarks reach260472. These two cases exercise
writes, not additional BM25/ANN measurements. Their caches are not labelled cold.

Independent request oracles, all artifact hashes, exact native/controller exits,
inactive units and scratch removal verify for each case. The archive includes
per-case admission, source bytes verified against7fba9f0 and frozen controllers.
The high host supplement was captured during execution and is explicitly marked;
one1.008s missing-operation RED and small Python units ran alongside it, with no
Cargo build or full native fixture. This is a workload pass, not a paired causal
comparison of profiles. Full construction/recovery, actual corpus-candidate
mutation during query/build and the physical rebuild bound remain open.

### Full inactive-generation retirement

[Full generation1 retirement](results/fallback-full-retirement/summary.json)
passes under the low group with the native operation published at `d0aa672`.
It drops the two old baseline tables through public LanceDB APIs in4.333s;
RSS max is50,991,104B, cgroup peak68,915,200B, with no OOM. All42 before/after
current/history/query/receipt witnesses match exactly. Active generation2 and
committed/text/vector260472 remain unchanged, as do its index allocations.
Authority allocations change by-5,509,120B; retirement metadata is written,
so byte-identical authority storage is not claimed.

The retired tables occupied48,655,896,576 per-inode allocated bytes. Filesystem
free space increases from378,895,790,080 to426,862,743,552B; Btrfs shared extents
and other host activity remain separate from the inode measurement. Exact
process/unit exits, raw hashes and scratch cleanup verify. Completed controller
reuse is checked before its disposable binary copy is removed.

The initial service omitted its working directory and failed before opening the
database. The next42 native witnesses passed, but their collector compared
string memory-event counters to integers; a corrected collector reused those
unchanged receipts before admitting retirement. Both failures and the explicit
continuation are retained. Online deletion, extension of an expired retirement
deadline and the next concurrent build's physical peak are not established.

[Concurrent corpus-candidate corrections](results/fallback-corpus-concurrent/summary.json)
now reuse the existing eight correction clients, with pinned original bodies,
scopes, keys and initial BM25 candidate proofs. The160s/24-record diagnostic
passes32 corrections over all eight scopes,58 final derived-head checks, original
restoration, ten evidence-tamper controls and unchanged completed reuse. Both
old-generation search types overlap its rebuild (three BM25 and one ANN).
RSS P99/max is144,699,392/144,740,352B; all original performance thresholds pass.
This covers unvectorized candidates; serial vectorized coverage remains separate.

The first native attempt exposed an ordinal error: runtime requests start at1,
so the four stages must use `(ordinal-1)%4`. Its restoration failure and latency
failures are retained. The corrected candidate's following ordinary60s run
passes correctness but fails BM25 window throughput at55/60 requests. A retained
old-binary control passes. One bounded new-then-old comparison then uses identical
initial database file hashes and the same run ID; both pass at1.2 BM25/s, with
all original thresholds and content oracles. Host/cache/order effects remain
uncontrolled; this is not a causal performance-equivalence claim, and the earlier
failed measurement stays failed. All disposable fixtures, exact processes/units
and scratch paths are verified and collected.

The frozen native candidate also passes11 release units, release all-targets
Clippy for both spike crates, and eight Python controller units. Review is the
implementing agent's self-review. Full generation3 backfill is prepared, but its
bounded uninterrupted build, concurrent corrections/queries, recovery and actual
physical peak remain unmeasured. #3 and draft PR#31 stay open.

### Full concurrent OOM, direct-low recovery and acknowledgement reconciliation

[Retained failure and recovery evidence](results/fallback-full-rebuild-recovery/summary.json)
records the first full generation3 concurrent attempt: systemd terminates the
640MiB/no-swap group after403.420s, with sampled RSS686,899,200B. The observer
also dies, leaving no terminal correctness/performance receipt. Its10,942 complete
request records contain9,286 successful acknowledgements. Physical samples peak
at118,985,441,280 allocated bytes with at least401,853,628,416B filesystem free;
no category cap is breached. These are failed-run samples, not a completed-build
disk bound. The observer's original ru_maxrss included pre-exec lifetime highwater;
the corrected observer uses current VmRSS and retains an explicit accounting control.

The same frozen native binary completes build-only recovery directly under the
low limit, within the original index deadline:2342.712s, all11,428,831 text rows
and1,000,000 vectors indexed, RSS P99/max215,441,408/250,179,584B, no OOM.
Completed controller reuse, exact process/unit exit and scratch cleanup verify
before removing its disposable binary copy. This proves recovery, not a fresh
uninterrupted or concurrent build. The overlap-specific memory problem remains.

A bounded read-only authority verifier checks all9,286 workload and50 seed
acknowledgements against durable receipts, immutable revisions/outbox identity,
body/scope/active state and canonical original request hashes in37 batches.
No acknowledged loss is observed. Ten later committed sequences have no persisted
request outcomes and remain unknown. Guarded restoration returns eight sources
to their exact original bodies/scopes/keys at269819..269826, retaining history.
Old active generation2 drains to269826 and passes78 pre-activation witnesses.

Generation3 catch-up initially refuses eight earlier vectorized restorations
without their explicit embeddings. Replay checks the previously hashed original
vectors against current source bodies and model identities, then resumes the
unchanged catch-up deadline. Both watermarks reach269826; generation3 activates
and79 post-activation witnesses pass, including historical/current content,
generation-specific receipts, eight scoped BM25 and eight ANN queries, and four
bundle-mismatch refusals. All recovery steps pass their low resource group and
exact process/scratch cleanup checks. The collector field mismatches and the
missing-vector-input attempt remain failed receipts in the archive.

The verifier passes12 release units, release all-targets Clippy and77 native
authority commands with three real SIGKILL barriers. Review is implementing-agent
self-review. No build/query memory behavior changes in this leaf. Next, share
one Lance Session per authority so concurrent connections use one cache budget;
verify that ownership and freshness before another full measurement. Fresh
concurrent resource/performance acceptance and the backend decision remain open.

### One cache budget across each authority's Lance connections

[Shared-session diagnostics](results/fallback-shared-session/summary.json) change
ownership of the existing16MiB index/8MiB metadata caches and64MiB spill cap.
Previously every connection created an independent Session; the authority now
owns one shared Session used by baseline build/backfill, queries, delta writes,
pruning/retirement, activation and the workload oracle. Capacities, FTS/IVF
parameters, deadlines and dependency versions stay unchanged.

An actual two-connection dataset-session assertion fails before the repair.
Afterwards it passes, and fresh connections observe appended rows and their
indexes for both query families. All12 release units and release all-targets
Clippy pass. The179-command native lifecycle fixture passes two owner-contention
checks and12 SIGKILL barriers. The160s/100-client concurrent corpus fixture
passes4,528 requests, all correctness/performance checks and ten evidence-tamper
controls; RSS P99/max is210,034,688/210,227,200B. Exact processes, units, scratch
and disposable fixtures are collected. Review is implementing-agent self-review.

This repairs a demonstrated budget-ownership defect; it does not establish that
the defect alone caused the full concurrent OOM. A fresh full generation and
unchanged workload/resource thresholds remain required. #3 stays open.

### Full generation4 preparation with bounded retained storage

[Preparation evidence](results/fallback-full-generation4-preparation/summary.json)
uses the shared-session native binary from78ceb79. Public retirement removes
inactive generation2, then public pruning removes obsolete active3 versions.
All66 before/after authority, history, receipt and scoped-query witnesses agree
on content and candidate membership. One BM25 response changes the order of two
adjacent candidates; raw order is preserved. The initial exact-order comparison
failure is retained and no cause or stable-rank guarantee is inferred from it.
The interface promises a candidate set, so the continuation compares query sets
while keeping every other response field exact and reuses completed native work.

Retired generation2 accounts for48,621,268,992 allocated bytes; filesystem free
space increases48,113,942,528 bytes across cleanup. Inode allocation does not
measure exclusive Btrfs extents, and filesystem free space includes other host
activity. The same42 compressed source shards are reused; expanded input is
streamed without retention. Four disposable236,393,752-byte native copies are
removed after completed-controller reuse checks.

Generation4 backfill completes all11,428,831 text rows and1,000,000 vectors in
870.210s, with sampled RSS max158,670,848B and no OOM. It remains unbuilt, with
no index deadline allocated. Generation3 stays active at committed269826.
Exact process/unit exits and scratch cleanup verify. This preparation is not a
full build or concurrent acceptance result.

### Shared-session full concurrent failure and reconciliation

[Full r2 evidence](results/fallback-full-rebuild-r2/summary.json) preserves a second
failure with the unchanged3840s/100-client workload and640MiB cgroup. Systemd
reports OOM at1762.242s; no terminal observer or completed workload receipt exists.
Sampled RSS P99/max is579,792,896/608,862,208B: the P99 limit also fails, while the
sampled maximum stays below640MiB. The incomplete prefix contains48,627 complete
requests, including16 search errors and excessive scheduled-to-completion search
latency; prefix percentiles are censored observations, not full acceptance.

After exact process/unit termination and explicit case abandonment,156 native
batches verify all39,826 complete successful workload receipts and50 seed receipts
against durable content, requests and outbox state in46.590s. The first reader
refuses one incomplete trailing line before native verification; a controlled
complete-prefix reader retains the original log unchanged. Committed309703 has
no complete persisted request receipt; that outcome and the truncated line stay
unknown. Eight originals are restored under revision guards at309704..309711,
with historical values preserved. Active3 drains both watermarks to309711 in
1.173s. Generation4 remains partial and inactive; its original deadline is kept.

The separate disk observer has159 samples, no category-cap breach, a total
sampled peak123,707,609,088B and minimum free space406,743,638,016B. These readings
cannot establish the peak of a completed rebuild. The empty owned OOM scratch
directory is removed after exact process termination. Fifty obsolete native
copies with published digest references are removed separately:7,430,930,432B
of inode allocation and2,648,940,544B additional filesystem free space. Current,
recent recovery and unattributed copies remain; source archives and result
hashes are preserved. No corpus expansion, database deletion or build-cache
purge is used. The backend decision remains open.

## Single index-builder admission — 2026-10-24

[Immutable evidence](results/fallback-derived-admission/summary.json) records the
native baseline/delta admission defect and repair. Baseline construction now
uses the same derived mutex as delta application. A short writer scope persists
one original deadline before queuing, releases before native work, and refreshes
state after admission. The queued build expires without creating indexes while
ordinary authority writes continue; expired work is not revived.

All12 release units, release Clippy and179 lifecycle commands/12 SIGKILL barriers
pass. The first160s concurrent fixture retains a write-P95 failure of7.904s with
correct4,528-request content/rebuild overlap and RSS max196,808,704B. One subsequent
same-harness baseline/candidate pair passes; write P95 is61/99ms and candidate RSS
P99/max201,355,264/201,494,528B. The initial timing failure remains unexplained;
these are diagnostic observations, not a full-size memory or latency verdict.

The same archive retains four bounded controls. Reducing ANN scoring chunks from
64MiB to8MiB lowers sampled long-lived query RSS from424,198,144 to405,676,032B in
one64-query pair while preserving candidate sets. Child-only allocator samples
show substantial live allocations. A42.210s same-authority build/query observation
reaches462,958,592B in a diagnostic2GiB group, cancels the partial build and leaves
active3/committed309711 unchanged. It excludes ordinary writes/delta construction.
No production chunk/allocator setting or threshold changes on this evidence.

Next reclaim inactive partial generation4 safely and prepare a fresh full run.
No backend is selected, PR#31 remains draft and Issue#3 stays open.

## Reclaim incomplete inactive candidates — 2026-10-24

[Native evidence](results/fallback-partial-retirement/summary.json) removes the
ready-only restriction on the inactive retirement target. The active generation
must still be ready and drained, pending delta work is refused, and the existing
durable tombstone/public table deletion/original deadline behavior is preserved.
This avoids completing failed indexes merely to reclaim their derived files.

The223-command fixture covers empty tables, interrupted baseline backfill and
failed index construction,19 SIGKILL barriers, two competing-owner refusals and
unchanged active query/receipt results. Twelve release units and Clippy pass;
RSS max128,020,480B. The behavioral RED and an obsolete ready-only negative
fixture failure are retained. Full generation4 cleanup and a successful fresh
concurrent rebuild remain separate required steps. No backend is selected.

## Full partial-candidate retirement and generation5 preparation — 2026-10-24

[Immutable preparation](results/fallback-full-generation5-preparation/summary.json)
uses native8f0b fromddcf113. Public retirement removes incomplete inactive4 in
2.003s without finishing its indexes; its original index deadline1792836176755
remains in the tombstone. Public pruning removes old active3 versions in34.035s.
All66 before/after witnesses preserve authority/history/receipts and query
candidate membership. One BM25 result changes order only; raw order is retained.

Retired4 accounts for36,299,567,104 allocated bytes. Filesystem free space rises
40,334,372,864B across retirement/pruning, with426,668,142,592B free after candidate
preparation. Inode allocation and filesystem free space are distinct observations,
not exclusive Btrfs extent measurements. The42 compressed input shards are reused.

Full5 backfill completes11,428,831 texts and1,000,000 vectors in801.717s, sampled
RSS max164,487,168B and no OOM. It remains unbuilt with no index deadline allocated;
active3 and committed/text/vector309711 are unchanged. All four controller runs
pass completed reuse, exact process/unit exits, scratch cleanup and disposable
native-copy removal. This is preparation, not a concurrent-build acceptance pass.

Independent frozen-source review identifies a model-provenance defect at this
checkpoint: Begin can relabel existing corpus embeddings, and later generation
consumers trust that label. The measured corpus uses its correct pinned model
identity. No source record rewrite, deadline extension, threshold relaxation or
backend selection follows from this preparation.

## Original corpus identity binding — 2026-10-24

The [repair fixtures](results/fallback-corpus-identity/summary.json) freeze native
4028cb8e from parent0060e42. Import retains the original manifest bytes alongside
the existing SHA. Begin and shared generation reads validate encoder identity
against those bytes, including the pinned publisher inputs or explicitly declared
synthetic encoder. Schema-only upgrades remain valid. An existing import without
the bytes refuses generation access until an idempotent Begin binds the original
hash-matching manifest; records and original operation deadlines are unchanged.
The error path now awaits database close before returning its original error.

Behavioral RED demonstrates old-native wrong-model admission and the new unit
failing the same contract. Earlier Python-syntax and Rust compile failures are
retained but excluded from behavioral RED. Initial GREEN failures expose the
unawaited-close lock; the final unit passes without changing its assertions.
All13 release units and Clippy pass. Native231-command lifecycle validation covers
19 SIGKILL barriers and two contenders;21 import and85 synthetic search commands
also pass. A160s/100-client concurrent diagnostic completes4,528 requests with
RSS P99/max202,850,304/202,907,648B, no errors/OOM and write P95=59ms. Exact-process,
unit, fixture and scratch cleanup checks pass. The816-file archive is1,523,284B,
SHA256`bed58ab5094eda25425636130b61c1fd340424df7bb3280425bf88d82ad5c84b`.

Independent re-review and exact-HEAD root gates are pending at this checkpoint.
The full database still needs its bounded original-manifest binding and witness
check. The optional legacy text-layout binary fixture was not rerun; native unit
coverage proves legacy metadata binding. None of these small fixtures establish
full concurrent resource acceptance or select the sole backend.

## Legacy binding reservation — 2026-10-24

The second independent review closes the original model-identity and EOF findings
but identifies a new disk-reservation bypass: missing legacy manifest metadata
is committed before Begin checks a fresh generation's write budget; existing
generation reuse has no later mutation check. The
[focused successor](results/fallback-legacy-reserve/summary.json) adds one existing
reservation check immediately before this metadata transaction. Reads and reuse
of already-bound generations keep their existing admission behavior.

The fixture imports and backfills with retained native8f0b, then invokes the
candidate with an impossible reserve. Native4028cb8e wrongly succeeds; the fixed
native860c32fa passes15 commands covering existing/fresh refusal with metadata
still absent, normal binding, original state/deadline preservation and readable
reuse/status under the same reserve. All13 release units and Clippy pass. The
initial fixture OWNER-marker rejection is a retained setup failure, not RED.
The112-file archive is257,694B, SHA256
`80f8e5e0efe6dca11b002530d1ff57f758a862691c1a36e282ed0f00b605f3e1`.
This narrow follow-up does not repeat the earlier231-command lifecycle,85-command
search or160s concurrent fixtures; their prior native identities remain explicit.
The successor still needs exact-HEAD root gates and independent review before
full binding and resource acceptance.
