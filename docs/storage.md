# Authority storage format 2

The authority store uses Apache-2.0 SurrealKV 1.0.0 with the [upstream fix for
writers waiting on L0 compaction](https://github.com/surrealdb/surrealkv/pull/519).
On native hosts each tree can run one memtable flush and one level merge
on separate threads while the storage runtime services the write-ahead log.
Shutdown waits for both workers. Merges validate the selected tables before
hiding them and reuse cached data blocks without caching cold blocks.
When the source and target levels each contain strictly disjoint point ranges,
the default picker divides each candidate's size and deletion score by
`1 + overlapping_bytes / target_file_size`. For example, a candidate that
overlaps 8 MiB of data with an 8 MiB target receives half its original score.
The merge still includes every overlapping table.

Each level keeps an in-memory list of tables with range deletions. Reads
check those tables even when their point keys fall outside the requested
range. Reopening rebuilds the list from the existing table metadata.

Immediate commits sync the write-ahead log. They sync the value log first
when it has outstanding writes, including writes from earlier groups.
[Engine changes](https://github.com/RyderFreeman4Logos/akasha-otsuge/compare/ab449414f63c7701e2aae6c9395ccfe6371ea14b...dfb2c3189a09cdfdf59121f16771e910fa94dad2)

The memtable budget includes the buffers retained by keys and values across
batches. Large inline values can now trigger earlier flushes. Highly compressible
inline revisions release spare space before the engine takes ownership.
If a WAL segment spans multiple recovered memtables,
recovery flushes the entire segment to avoid rewriting its prefix on each open.
This can increase SST writes on the first reopen. Several recovered tables can
coexist during replay, so the per-table budget does not bound total process memory.

The native files and format-2 marker are unchanged. New recall receipts record
the exact writer revision pinned in Cargo.lock. This build also replays receipts
from `ab44941`, `2f8f820`, `76b0cde`, `6c9ce30`, `164e86c`, `4338a79`, `44b0e6c`,
`1f8ed2f` and `a543ffc`. Those builds reject receipts written by this revision.
Keep a pre-upgrade checkpoint for a complete application rollback.

LanceDB stores the derived indexes.

The offline [mempal converter](mempal-migration.md) uses bundled rusqlite only to
read an independently prepared immutable legacy snapshot. It writes the neutral
archive format; importing that archive still uses the same SurrealKV authority
store. Legacy SQLite is neither a writable backend nor a daemon state store.

`storage::Storage` is a library consumed by the following product modules.
`open(&ResolvedConfig)` uses `paths.data_dir/authority`, containing `format.json`
and the native `kv/` directory. The memory budget sets the storage profile.

| Daemon budget (MiB) | Memtable (MiB) | Read cache (MiB) | Target SST (MiB) |
| --- | ---: | ---: | ---: |
| Below 512 | 8 | 32 | 8 |
| 512–2047 | 16 | 32 | 8 |
| 2048 | 64 | 128 | 64 |

The default profile batches more writes before flushing to reduce repeated
level merges. Each active or queued memtable can retain more memory.
All profiles use a two-memtable stall threshold, 8 KiB value-log
threshold, 16 MiB value-log segments, full value-log checksums, Zstd compression,
unlimited native version retention and absolute-consistency WAL recovery.
The [storage ADR][source-storage-decision] records the original 256-byte cutoff.
The new cutoff keeps more small values in compressed SSTs after the memtable
flushes. Existing value-log records remain readable without a migration.

Each tree validates all value-log segments on open and caches up to 512
read handles. Reading an evicted segment may require reopening it. Active
reads, writers and SST files can use additional descriptors. Check the
[daemon's open-file limit](linux-install.md#open-file-limits-for-large-stores)
when sizing a large store.

On a 33,063-memory lexical index, closed authority files used 276.1 MB at
8 KiB and 293.3 MB at 256 bytes. Across two runs per setting, warm historical
point-read P95 through the daemon rose from 0.45–0.48 ms to 0.82–0.85 ms.
A single-client history query over 100 memories took 9.99 ms and 10.79 ms
at P95 respectively after the first traversal. A separate fresh-capture
workload occupied 7.6% less space at 8 KiB. Each package read back the
other package's original bytes. [Package measurements][source-storage-pressure]

## Records and transactions

The store provides four namespaces: `Evidence`, `Memory`, `State` and `Job`.
Each record holds exact UTF-8 content. Domain modules serialize their versioned
payloads into that content; MVP-005 owns actor/provenance, scope and adoption
validation. The raw storage API is not an authorization API or a user-facing
daemon command. Evidence records cannot be changed after their first commit.
Memory, state and job changes always create immutable revisions.

Format 2 stores each revision as Zstd-compressed JSON. Readers accept both the
original object and the compact sequence
`[[kind, id], commit_seq, previous, content, content_sha256]`. The field order
is fixed and the first revision has a null predecessor. Both forms can coexist
in one store. Online commits also encode receipts, outbox entries and their
nested references and keys as arrays in declaration order. Imports retain
named objects for byte-for-byte resume checks. Public JSON and archive records
keep their named fields.

`CommitRequest` contains a stable request ID, positive configuration generation,
optional policy revision and a nonempty batch of `Change`s. Every change names
a record key, exact expected previous commit sequence and new content. `None`
means the record must not yet exist. Retract, supersede and rollback are new
domain payloads/revisions, never a physical delete in this API.

One Immediate-durability transaction checks all previous heads, writes all new
revisions and heads, stores the `CommitReceipt` and an immutable `OutboxEntry`,
records its system-clock milliseconds and advances the application `commit_seq`.
No external work runs in it. An error
before native commit rolls back the entire batch, including an already staged
new evidence row. The native database lock excludes a second store owner.

Requests are normalized by sorting the unique record keys before hashing the
serialized request. An identical retry returns the original persisted receipt,
including after restart or later corrections. Reusing the request ID with changed
content/context returns `IDEMPOTENCY_CONFLICT`; an outdated expected revision
returns `REVISION_CONFLICT`. Cancellation or loss of a response does not establish
that a native commit failed: reconcile by the same request ID and retry the same
request. Admitted native commits retain the tree and writer lease in an owned
task even if their caller drops the future; retries, checkpoints and `close()`
wait behind that work. Await `close()` before shutting down the Tokio runtime.
A returned receipt means authority committed, not indexed or externally
delivered. Outbox entries describe a committed batch; later workers own durable
processing state in the job/state namespaces.

The writer marks the current WAL segment and offset in a private
`authority/.pending-wal` file while a commit is in flight. It reuses one
file per open writer and empties it before acknowledging the commit or
returning a snapshot that includes it. A cleanup failure returns
`COMMIT_RESULT_UNKNOWN`. A receipt lookup or identical retry reconciles
the marker before confirming the outcome.
After a process exits, strict replay can report a short final record. Only
on the same boot, with a matching segment inode and offset, can the opener
save an incomplete single-block `Full` fragment in a private
`authority/interrupted-*` file, sync it, truncate that suffix under the
native lock and retry strict replay. These files may contain private record
data. Complete records, including checksum failures, are never discarded.
All supported engine revisions switch to a fresh segment on successful
open. A marker from an earlier segment cannot authorize a repair. Without
a matching marker, including after reboot, strict replay errors remain errors.

Identifiers are 1–256 UTF-8 bytes. A batch contains at most 64 unique keys, each
content is at most 128 KiB, and total content is at most 1 MiB. Validation precedes
cloning, normalization or transaction creation. The bounds are fixed format/API
limits, not automatic truncation. Large source streams must be chunked by their
ingestion module while retaining source identity. Empty content is allowed.

| Native key | Value |
| --- | --- |
| `meta/schema_version` | Single byte `2` |
| `meta/commit_seq` | Big-endian u64; initialized to zero |
| `clock/{seq:020}` | Immutable big-endian u64 system-clock milliseconds since Unix epoch, staged in the same commit |
| `revision/{kind}/{id_byte_length:04x}/{id}/{seq:020}` | Zstd level-1 JSON revision with key, sequence, predecessor, content and SHA-256 |
| `head/{kind}/{id_byte_length:04x}/{id}` | Big-endian revision sequence, versioned at native timestamp `seq + 1` |
| `receipt/{request_id}` | Normalized request hash, committed sequence, revision references and configuration/policy context |
| `outbox/{seq:020}` | Immutable references to every revision in the batch |

`current`, `revision`, `receipt`, `outbox` and `sequence` read committed native
snapshots. Revision reads decompress at most 1 MiB and check content hash, record
identity, sequence and predecessor ordering. Missing commit metadata is
corruption, not sequence zero. `at(key, commit_seq)` resolves the durable native
head version; `recorded_at_ms(seq)` reads its immutable commit-time observation.
Commit sequences range from 1 through i64::MAX; zero is the empty read point.
The clock is not a monotonic ordering or a source/reality timestamp. Historical
pagination and RecallReceipt are described in [history.md](history.md).
No hard-delete or history-pruning API is exposed.

## Format admission and migration

New authority directories are private (0700 on Unix); the format marker is 0600.
Initialization durably commits schema/sequence before publishing the marker.
Existing authority and native roots must be real directories, not symlinks.
Configured parent-directory aliases are allowed. A missing native directory,
missing/unknown marker, or incompatible internal schema fails closed. Native
files are not opened when the external format marker is missing or unknown.

Format 2 adds mandatory commit clocks and atomic domain scope-membership writes.
Format 1 development stores are refused unchanged, including by restore; older
writers also refuse format 2 instead of silently omitting this index. The spike
layout is separate and is not imported. No in-place migration is currently defined.
A future migration must recognize the old version explicitly, preserve an
independent verified backup, write/validate a new directory, and publish the new
format only after durable completion. Never hand an unknown directory to a
native automatic migration. Failed initialization/restoration leaves an
unpublished directory for inspection; it cannot be reopened as an empty store.

## Checkpoint, integrity and restore

`checkpoint(new_destination)` holds the application writer and calls the native
checkpoint API. It never copies a live database directory directly or overwrites
a destination. Destinations cannot overlap the live authority directory. It
detaches native hard links before publishing `backup.json` with the application
sequence and every file's relative path, byte length and SHA-256. This is an
integrity manifest, not an authenticated signature. Backup directories must be
kept immutable while verification/restoration runs.

`restore(config, backup)` first checks the format and exact file/hash set,
rejecting missing/extra files, symlinks and malformed manifests. It only creates
a fresh authority directory. The native restore API installs the checkpoint;
the engine is closed, shared file links are detached, and the tree is reopened
so caches cannot retain backup-owned inodes. Source hashes, restored sequence
and internal schema are checked before publishing the product format marker.
Existing user data is never overwritten. An incomplete backup has no valid
manifest; an incomplete restore has no valid product marker.

Files are hashed in 64 KiB blocks. Hard-link detachment copies one file at a time
and syncs it before replacement, adding at most one native file's temporary
space rather than a second complete database. A backup still needs capacity for
one independent snapshot and a restore for one new database. Manifests are
bounded to 32 MiB/100,000 files, paths to 1024 bytes, and directory depth to eight.
No whole database or source corpus is loaded into memory for copying/hashing.

## Verification boundary

`cargo test --test storage` covers native reopen, immutable evidence/history,
atomic optimistic conflicts, concurrent and restarted idempotence, request bounds,
record checksums, format refusal, missing data/metadata, exclusive ownership,
backup integrity, existing destinations and independent backup/restore inodes.
The fixture inventory checks file names and magic bytes for SQLite artifacts.

`cargo test --lib storage::crash_tests::killed_transactions_recover_whole_batches_and_retry_exactly_once -- --exact --nocapture`
launches six isolated real child processes and SIGKILLs them before staging,
after the first staged revision, before native commit, after polling the native
commit future to Pending, after durable commit, and after the returned receipt.
Every recovery verifies the complete evidence/memory/state/job/head/receipt/outbox
set and sequence, preserves the baseline, and retries exactly once. The Pending
case permits either whole outcome; it does not claim interruption at a specific
filesystem syscall. The ignored child test is executed by this supervisor.
Crash hooks compile only into the unit-test executable, never the product.

The root `bash scripts/check.sh` remains the canonical gate. These are real
native persistence fixtures, not a rerun of the 50 GB spike or a claim of hardware
power-loss, encrypted-at-rest, daemon/worker, four-host or release acceptance.

<!-- Source links for the Linux archive -->
[source-storage-decision]: <benchmarks/storage-decision.md>
[source-storage-pressure]: <benchmarks/results/mvp024-storage-pressure/completion-write-threshold.json>
