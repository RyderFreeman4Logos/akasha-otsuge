# Disk retrieval and progressive originals

MVP-010 adds retrieval jobs to the existing private Linux daemon. The indexes
contain **active Memory records**, not every captured message, source or historical
revision. `searched_content: "active_memories"` makes that boundary explicit.
The full acceptance queue and publication state are in [TODO][source-todo].

## Commands

Start the daemon using [the management commands](daemon.md). Write an absolute
scope file such as the following, replacing the user with the daemon's kernel UID:

```json
{"user":"uid:1001","project":"alpha","branch_or_version":null,"session":null}
```

```sh
akasha-otsuge index sync --idempotency-key build-1
akasha-otsuge index rebuild --idempotency-key rebuild-1
akasha-otsuge job show build-1
akasha-otsuge index status
akasha-otsuge search '离线 load_config v2.3.1' --scope /absolute/scope.json --idempotency-key query-1
akasha-otsuge job show query-1 --check-selected
akasha-otsuge receipt replay 'search/<request-hash>'
akasha-otsuge show SOURCE_ID --revision COMMIT_SEQ --range BYTE_START BYTE_END
```

Add `--config` or `--socket` before the command when using nondefault paths.
Sync/search return accepted job handles; inspect the job for its terminal state.
`job cancel ID` uses the same durable cancellation path as other jobs. Reusing an
idempotency key returns its original operation; use a new key for a new sync or
query after content/configuration changes. Plain `job show` on a completed search returns
the archived output with `retrieval_mode: receipt_replay`. `receipt replay` writes
the exact archived bytes without adding a newline and records transport delivery.

If the CLI sends a complete original-range `show` request and cannot verify
the reply, stderr includes its `request_id` and `error.recovery.receipt_id`.
The `commit_status` is `unconfirmed` because the CLI could not verify the reply.
Run `akasha-otsuge receipt replay ID` against the same daemon with that receipt
ID. A prepared receipt returns the original bytes under the current read grant.
`RECEIPT_NOT_FOUND` means the receipt was absent at the time of replay.

Before acting on a search result, read `job show SEARCH_JOB_ID --check-selected`.
While queued or running, repeat the same read. A failed job retains its error.
On success, `result.retrieval_mode` is `checked_selection`. Each selected item
and rule must still have the same active, valid revision. A changed selection
returns `STALE_RECALL`. A denied grant prevents delivery. Sync and search with
fresh keys to find a replacement. The output, ranking, coverage and any
`no_hit` describe the original `search_read_seq`. The check at `checked_at_seq`
does not discover later additions.

For the compact decision view, run `akasha-otsuge decision result SEARCH_JOB_ID`.
It waits for the existing search up to the workflow timeout and applies the same
live checks. On `WAIT_TIMEOUT`, repeat it with the same job ID. Use a new search
to discover later additions.

To pause ongoing indexing, cancel its job; completed prefix checkpoints remain.
Set `runtime.paused = true` and reload to stop new admissions/claims, including
across daemon restart. Restore it to false and submit `index sync` with a new key
to resume from the durable prefix. A running model call is not replayed implicitly.

`index rebuild` builds a replacement from authoritative records. Searches keep
using the published generation while the replacement advances through its
lexical and configured vector prefixes. The initial request can return
`RESOURCE_BUSY` while another reader holds the cache. `index status` shows
the candidate under `rebuild` during backfill and retirement. Each search checks current
authority and scope. After an interruption, use `index sync` with a fresh key
to resume the saved candidate. Automatic sync deadlines count the remaining
candidate work. A new `index rebuild` request also resumes a healthy candidate.
If a candidate table cannot be opened, an explicit rebuild reclaims the
candidate's tables and starts a replacement. Selecting a different embedding
generation for an unfinished candidate also starts a replacement.
If that switch is interrupted during cleanup, the idle daemon can finish
deleting the discarded candidate after restart. It checks that the new
embedding configuration is still active, verifies the local build and discard
receipts, and uses the saved original configuration to identify the candidate's
vector table. A later sync creates the replacement.

Published reads, candidate writes and table retirement use one daemon Lance
session and spill allowance. Once both prefixes cover the job's target,
the daemon checks the native data and index files referenced by the candidate
manifests. Publication waits for current readers, switches the active
generation and reclaims the superseded native tables. If cleanup stops after
publication, the idle daemon checks the local publication record and retries
when readers have drained, including after a restart. A fresh `index sync`
can also finish cleanup. If dropping an old table fails, the job returns
`INDEX_PRUNE_INCOMPLETE`. The verified generation stays active. While the
failure persists, a new `index rebuild` retries cleanup before it can create
another generation. For a legacy generation without a record of the
native file checks, `index status` reports `rebuild.phase` as `retiring`
with `rebuild.requires_verified_rebuild` set to `true`. The daemon keeps the
old tables even after a sync. Run `index rebuild` to verify a replacement
and reclaim them. Neutral archive imports
initialize local derived state from the imported authority.

`show` accepts UTF-8 **byte** boundaries and a half-open range. It returns actual
`start`, `end`, `requested_end`, `total_bytes`, `truncated`, output and receipt ID.
The character budget can shorten the requested range without splitting a code
point. A bad boundary, reversed range or out-of-bounds end is `INVALID_RANGE`.
Follow the returned end to read the next piece. A captured event can exceed one
Source record: its immutable normalized source spans identify the ordered pieces;
each piece uses this same command and retains its own exact hash/revision.

## Query and authority

The selected [storage ADR][source-storage-decision] supplies LanceDB's native
disk ICU full-text index and scope B-tree. Ordinary scored hits use the exact
requested scope. Applicable human-confirmed decisions, preferences and procedures
from that scope and its ancestors are returned separately in `rules`, even when
their wording does not match the query. Global and local conflicting rules remain
separate evidence; the search does not silently resolve the conflict. A narrow
read grant never authorizes an ancestor outside that grant.

With `retrieval.embedding`, a real query embedding searches a model-bound native
cosine IVF-flat index. Lexical and vector ranks are combined with reciprocal rank
fusion (`1/(60+rank)`). With `retrieval.reranker`, the configured endpoint ranks
the bounded candidates. Providers use the existing [model contracts](providers.md).
Embedding failures can yield keyword results with `embedding_unavailable`;
reranker failures retain the existing ranking with `reranker_unavailable`.
Cancellation, workflow expiration and interrupted calls fail the job. A missing
initial lexical index is `INDEX_NOT_READY`, not an empty successful search.

By default, the embedding profile covers all active memories. An explicit
`retrieval.embedding_scopes` list limits vector indexing to memories contained
by at least one configured scope ceiling; lexical indexing remains unchanged.
Queries outside the active vector generation's selection use lexical results
and report `vector_scope_excluded` without sending the query for embedding.
The selection is an indexing boundary; existing read permissions still apply.

Search takes candidates in fused rank order, up to `max_candidates`. It checks
each against the current authoritative Memory revision, scope, lifecycle, read
grant and validity window. Without a reranker, it stops fetching candidates
once rules and distinct valid hits fill `top_k`. With a reranker, search
checks the entire bounded ranking before sending eligible candidates for scoring.

Rule lookup can reuse the boundary of a fully checked prefix of active
non-rule memories across metadata commits. It rechecks the live grant, read
point and page budget. It retains at most 64 membership keys per scope
for up to 16 scopes. A memory or adoption write invalidates pages that
include that member. A scope membership write clears the affected page.
A rule outside its current validity window still counts as a rule for
this check. If the byte limit stops the scan, the cache also tracks the
first member that did not fit. A change to that member can move the page
boundary. The cursor stays on the last member that fit. Historical state listing
always returns the actual records. As with other cached reads, damage can go undetected
until the next physical read.

For a segmented keyword ranking with distinct candidates, the search cache
can keep the first page of Memory IDs and revisions alongside the row addresses.
The page contains up to `top_k` rows without fusion or reranking and up to
`max_candidates` otherwise. The page is limited to 1/32 of the search cache
and at most 64 KiB. A larger page retains only row addresses. On the same snapshot, a repeat search
can use the cached page if it covers the request.

After a sync, search ranks candidates for the current snapshot before it
can reuse a page. The version must advance on the same store, and every
winning physical address must match in order. Search also checks the data
directory, projected fields and winning fragments, including file paths,
column mappings and deletion files. Stable row IDs and overlays rule out
this reuse. Each candidate still goes through current authority checks.
To fill a short page, search rechecks permission and reads the rest from
the snapshot used for that request. A cache hit or an unvisited tail can
delay detection of file damage until a later read.

Vector rankings can reuse the same two physical columns within that budget
when the entire ranking fits. The Lance snapshot, scope filter, limit and
query vector must match. An oversized ranking keeps only row addresses and
rereads the columns on each hit. Reuse can delay detection of damaged files.
Search rechecks authorization before returning, and the daemon still
validates candidates against current authority.

Stale physical rows cannot make retired or corrected records current.
Publication rechecks the selected
revisions, all evidence/approval spans, permissions and wall-clock validity.
Permission changes during a provider call can therefore fail the job without
publishing its old output. Historical views remain available through the
[history commands](history.md), subject to current permissions.

Search output contains the actual items/rules, query/scope, ranking mode, provider
identities/traces and coverage. The RecallReceipt binds those exact output bytes
and hash to selected revisions, source spans, read/validation sequences, accepted
configuration and **actual lexical/vector generation**. Global index diagnostics
are returned only with an owner-wide read grant. Such receipts retain that owner-wide
requirement for every later show/replay, even if their query scope is narrower.
A scoped search otherwise emits
`index: null`. The standalone `index status` requires that owner-wide grant.

## Coverage and durable progress

Sync pins the authority target sequence at admission. It rechecks the live owner
grant for each record read, after provider queueing, and before progress or final
activation. Narrowing/revoking the grant interrupts ongoing calls and prevents
subsequent records from being sent. Management stays available during model waits.
Lexical and vector indexes
maintain separate contiguous prefixes. Every covered outbox entry has a durable
completion reason: non-Memory entries are `not_required`; Memory revisions are
`indexed`, `superseded` or `inactive`. Vector entries outside an explicit scope
selection are `scope_excluded`; they advance the prefix without a provider call.
A batch publishes its completion ledger and
watermark atomically **after** physical index updates. Replaying a crash before
publication replaces the same row keys; a completed prefix does not rewrite them.
A failed embedding stores its call error/trace without advancing that prefix,
including finite-f64 conversion overflow and zero/invalid pooled cosine vectors.

A fresh generation with at least 256 outstanding authority sequences or an
existing generation with a backlog of at least 2,048 uses bulk sync. The daemon
reads the outbox in ranges of up to 2,048 sequences. A sparse backlog can
span up to four ranges in one checkpoint, so a few edits among thousands
of job updates can share one native write. After the first 2,048 sequences
the checkpoint ends as soon as it has at least 256 Memory outcomes.
The 4,096-outcome limit still applies to dense ranges. Both limits include
the rest of the current transaction. The daemon publishes all ranges and
the watermark in one commit. An interrupted sparse checkpoint can replay up
to 8,192 sequences. Each range keeps the existing on-disk format.

During bulk lexical sync, two consecutive metadata-only reads allow a bounded
forward scan. The reader checks every outbox sequence and revision reference
and stops at the first Memory change. It releases the cursor before processing
that change. Scans stay within the current 32-entry snapshot and stop before
the next cancellation check. The vector pass can reuse the existing proof of
empty sequences. Incremental syncs and search tail checks keep point reads.

The State key `search/completion-range/<generation>/<first>` contains inclusive
`first` and `last` sequences. Entry `i` of `outcomes_by_outbox_memory_order`
corresponds to outbox sequence `first + i`. Its values follow that transaction's
Memory revision references in their stored order. An empty array means
`not_required`. Each full 32-sequence incremental window uses this same
range format. Short incremental windows keep individual completion keys.
Existing records stay in place across upgrades. For the benchmark seed corpus,
use `corpus_index_audit` in `mixed` mode to verify both formats. Its strict
`incremental` mode checks the historical all-single baseline.

The bulk writer appends first revisions in bounded native batches. After reopen,
each table checks for unpublished rows before it can append or skip deletion of
an excluded first revision. Metadata-only windows leave that check pending.
If a window first needs to update or remove a row, the writer can use keyed
merges for the whole window without scanning the revision column. Replay also
uses keyed merges when it could encounter an unpublished row.
The public lexical table builds FTS before exposing its first checkpoint.
A private rebuild can defer lexical indexing until the target. For large
candidates it builds the key, scope, and full-text indexes in groups of Lance
fragments. Each group has a row limit and a fragment limit. A single fragment
that exceeds the row limit runs alone. The writer reads missing row counts
from the data files. Each new group records its coverage so a retry can resume.
For an old index with missing coverage, Lance can recover a B-tree's fragment
IDs from its stored row addresses. When an index requires replacement, its old
segments stay registered until all new groups are ready for a single commit.

On an address-based table with aligned index coverage, a small append can
keep larger segments even after a row deletion. Queries still apply the live
deletion mask. When a merge is due, native maintenance handles the deletion.

When an update leaves a small gap in a heavily segmented lexical index,
the writer uses the recorded fragment coverage to train the new segment.
It can include smaller existing segments within the same row and fragment
limits, so repeated small writes can share a segment. It preserves the
index's tokenizer and postings format. Tables with ambiguous coverage or
unsupported index metadata use Lance's native maintenance path.
For a segmented tail, the writer validates each affected column and publishes
the key, scope and text segments together in one Lance version. If publication
stops, a reader can still search the unindexed rows. A retry also handles gaps
left by older writers that published one column at a time.

For up to 128 local scope index segments, the search cache can remember which
segments returned no rows for a scope. New segments and gaps in scope coverage
are checked on the current snapshot. Every search still applies current row
visibility and uses corpus-wide BM25 statistics.

For a single exact term, the reader can record one scope bit per entry in a
complete cached posting. The scope and text segments must cover exactly the
same fragments. Reuse requires the same store, scope, term, segment IDs and
ordered row addresses. The reader learns bits only from segments unaffected by
deletions, then applies the current deletion mask and recomputes global scores
on every new snapshot. Losing the posting restores the B-tree lookup. These
bits share the search cache, with at most one sixteenth of its budget per query.
The search cache takes one third of the metadata budget, capped at 3 MiB. The
rest holds file metadata. Together they use 1/64 of the configured memory budget.

For exact queries with up to 16 tokens of at most 256 bytes each, the search
cache can reuse document counts for the same set of terms in unchanged segments
without deleted fragments. Repeated tokens count toward the limit.
Longer text queries can reuse dictionary IDs when the ordered tokens,
positions and immutable storage binding match. Each occurrence takes 1–5
bytes per partition, including a one-byte marker for a missing term. The
reader still opens the postings and applies the current visibility mask
and global statistics. An eviction or an insufficient plan budget restores
native dictionary lookup.
For long exact text queries, a posting group with a single requested term
can supply that term alone. Groups shared by multiple terms retain read-ahead.
When an exact text plan has more than 16 tokens, the native reader fetches
offsets for the requested posting ranges. This avoids loading a full page of
offsets for scattered terms and can increase the number of small reads.
For long exact text searches on modern Lance indexes, the reader can
combine uncached single rows in groups of up to 12, within the store's
I/O concurrency limit. It reads nearby rows together, then restores query
positions before it combines terms. Phrase and fuzzy searches keep their
usual read order.

For a single term, the index cache can hold a complete list of row addresses,
term frequencies and scoring lengths for an immutable segment. Each row uses
2–20 bytes. The reader restores each address by adding a variable-length
delta to the previous address, wrapping at 64 bits. The length field also
records term frequencies up to three. Higher frequencies use one more
integer. The scoring length is always exact. Within each modern
segment, exact single-term text searches merge row partitions in partition
ID order so parallel reads cannot choose different winners at a tied cutoff.

A separate cache for these lists and numeric dictionary
IDs takes half of the existing index budget, capped at 16 MiB. A scope or
vector index scan cannot evict its entries. A dictionary plan must fit in
1/128 of this cache. Each posting list must fit in 1/64 and contain at most
32,768 matches. Larger lists and unsupported formats use native search.
Each new snapshot applies its own scope, deletions and corpus statistics before
choosing the highest-scoring rows.

The product creates address-based tables. If an externally created table uses
stable row IDs and lacks coverage for multiple indexed columns, an explicit
`index rebuild` reconstructs the candidate from authoritative records.

A fresh bulk vector table trains IVF at the target or when its vectors reach
one sixteenth of the memory budget, checked at each window. Later native
passes append a tail of that size.
An older interrupted table can already contain a larger unindexed tail. When
that tail exceeds twice the checkpoint size, the writer indexes disjoint groups
of existing Lance fragments and commits each group with the same IVF centroids.
A physical fragment larger than the checkpoint runs alone. A retry reads native
coverage to find the remaining fragments. Queries against active generations
remain available.

If synchronization leaves the vector table at its opening version, maintenance
keeps single-file fragments covered by the vector index when they have no
deletions or overlays. This avoids remapping an unchanged IVF segment on
restart. Unindexed rows still go through tail indexing. After a vector write,
normal compaction applies again.

Maintenance and version cleanup use the same writer table. Switching back
to a vector generation reuses its live handle, so readers see updates even
when cleanup must wait. Only the current handle stays cached after its
last user leaves. Lexical-only synchronization leaves the vector table alone.
If a reader prevents the final cleanup of a published index, the idle daemon
retries after readers leave. It checks the active configuration and publication
before pruning. This retry belongs to the open index. After a restart, a new
sync, or a configuration change, the next completed sync handles cleanup.
On Linux, cleanup checks names and file types first for local data directories.
It skips per-file metadata lookups only if every entry is a regular Lance data
file retained by a manifest. Unrecognized entries and listing errors fall back
to the full scan. The final sweep still checks for orphan files that have
reached the seven-day threshold even if the table version stayed the same.
If Lance omits cleanup statistics or reports failed deletions, the cleanup
job returns `INDEX_PRUNE_INCOMPLETE`. The last successful cleanup version
stays unchanged and a pending rebuild remains available for retry.

`index status` reports requested-generation progress, its model identity and
dimension, any explicit `embedding_scopes`, the active vector
generation/configuration, and `building`. Search
marks concurrent index mutation with `index_building`. A bounded outbox-tail
check can distinguish unrelated metadata writes from Memory lag; a tail larger
than 256 commits is conservatively `index_lag`. No count is a full-source coverage
claim or an ETA. `no_hit` applies to this bounded active-Memory query only; it
does not mean the user has no preference.

Changing embedding identity/dimension or the explicit scope list creates a
separate generation. Queries pin
the effective generation and its provider configuration at admission. The old
generation remains usable until both candidate prefixes reach the fixed sync
target and the active pointer commits atomically. In the meantime results carry
`generation_pending`; a generation with no completed prefix is explicitly pending.
Queries can run during indexing when the configured scheduler has spare slots.
The default one-job concurrency cap still queues them normally.
Until the new generation activates, queries use the old generation's selection
as well as its provider. Removing `embedding_scopes` restores the all-memory
generation identity and resumes its durable prefix.

A daemon restart fails ambiguous interrupted retrieval/model work instead of
automatically resending provider calls. Submit a fresh sync key to resume the
durable prefix. Missing native tables with a nonzero watermark fail
`INDEX_MISSING`; incompatible schemas/state fail closed. Do not delete authority
records or reset a watermark manually to hide a damaged index.

## Bounds and storage

Configuration validates `top_k` 1–32, `max_candidates` 1–100, `top_k` no larger
than the candidate budget, and embedding dimension 1–65536. Query text is at most
2048 bytes. Rule scans and native streams are bounded; incomplete scans are
reported. The original-character budget covers claims, rationales, conditions and
assumptions; the returned source-span union is at most 64 and serialized output
at most 128 KiB. Whole entries are dropped with an explicit budget gap/truncation
receipt instead of fabricating partial citations. The internal rule-scan page
allows 256 KiB so a maximum legal 128 KiB record and its revision envelope can
fit. Public page budgets and final search output limits are unchanged.

Reranker inputs use at most eight documents per call, each capped at 4096 UTF-8
bytes. The actual serialized provider request must fit 32768 bytes; escaping can
reduce that batch further. Clipped inputs add `reranker_input_truncated` while
returned Memory text remains intact. Long embedding claims are split into bounded
4096-byte UTF-8 chunks and mean pooled, with finite/nonzero dimension validation.
This preprocessing identity is part of the vector generation.

Vector indexing groups chunks from the same scope into requests of at most
eight inputs during incremental sync and 32 during bulk sync. The model dimension,
512 KiB response budget and 32 KiB serialized request limit can lower the count. Before sending each request, the daemon checks that the selected
revisions are still active. If a concurrent edit changes one, the daemon reads
the unpublished window again. This can repeat an earlier embedding call.
The completion ledger follows the original transaction order.

Jobs retain the original workflow clock across all stages. Explicit workflow
limits are honored. Automatic envelopes include configured queue/provider limits,
the pinned query model, the sync transaction/change/chunk maximum or worst-case
reranker calls. These are conservative safety envelopes, not runtime predictions;
there is no hidden 120-second execution cap.

There is one native Session/cache owner per daemon, with metadata/index cache and
spill bounds derived from the configured memory budget. Changing that budget
cannot open a second owner while an old request holds it (`RESOURCE_BUSY`); retry
after those requests drain. There is one index builder. Existing native FTS/ANN
indexes are incrementally optimized rather than rebuilt for every appended batch.

Native files live under `data_dir/search`. Authority revisions and receipts are
never removed by index updates. Model-change generations remain available until
an explicit quiescent rebuild retires old native tables. Repeated full-scale and
concurrent product rebuild acceptance remains #24. Per-record native merge/version overhead and whole-process memory
at 50 GB are not established by the small fixtures. The prior storage spike's
full-corpus results do not establish these production-daemon limits.

## Fixed regression baseline

The native fixture appends two immutable texts, then closes/reopens the real index:
`离线 offline query load_config v2.3.1` and
`在线 online publish send_message v3.4.2`. Each of the seven queries below must
rank the indicated source first; the test does not accept mere candidate presence.

| Query | Required first Memory |
| --- | --- |
| 离线 | first |
| offline | first |
| load_config | first |
| v2.3.1 | first |
| 在线 | second |
| send_message | second |
| v3.4.2 | second |

Public-daemon fixtures additionally cover two scopes, a semantic paraphrase,
conflicting global/local rules, stale retirement/correction, live grant shrink,
99,000-byte captured originals, exact output/receipt replay, provider unavailability,
long reranker inputs, source/output budgets and concurrent generation switching.
Two real SIGKILL points verify lexical prefix recovery. The local HTTP endpoint
is a controlled protocol fixture; its tiny vectors/scores do not measure a real
model's retrieval quality. The sourced 60-task evaluation is frozen in #11 before
#16 prompt tuning, and real product quality acceptance remains #27.

```sh
cargo test --locked --lib retrieval::tests -- --nocapture
cargo test --locked --test daemon retrieval_tests -- --nocapture
cargo test --locked --test domain --test config
bash scripts/check.sh
```

The [hashed development receipts][source-mvp010] retain
failed and successful runs with their actual commands and limits. The
[review repair receipts][source-mvp010-review-fixes] preserve
eight additional public regressions and two native authority controls.

Focused passes, the final committed-HEAD gate, independent review, hosted CI and
issue closure are separate evidence; [progress][source-progress] records them.

<!-- Source links for the Linux archive -->
[source-todo]: <plan/todo.md>
[source-storage-decision]: <benchmarks/storage-decision.md>
[source-mvp010]: <benchmarks/results/mvp010/README.md>
[source-mvp010-review-fixes]: <benchmarks/results/mvp010-review-fixes/README.md>
[source-progress]: <plan/progress.md>
