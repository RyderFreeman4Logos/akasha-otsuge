# Public storage experiment input

`sources.json` pins the available source shards and upstream SHA-256 values.
It is an inventory, not proof of download, indexing, 50 GB coverage or acceptance.
Prepared and database files stay outside Git in an owned temporary directory.

- [Qdrant's one-million-vector dataset](https://huggingface.co/datasets/Qdrant/dbpedia-entities-openai3-text-embedding-3-large-1536-1M):
  revision `4a9731217921bc476a0f03544f11f22ae4903fa5`; precomputed February 2024
  `text-embedding-3-large` vectors with 1536 dimensions, based on title plus text.
  The publisher declares MIT; the underlying
  [BEIR DBpedia text](https://huggingface.co/datasets/BeIR/dbpedia-entity) declares
  CC-BY-SA-4.0. Preserve both attributions. No paid inference or user credentials
  are used, and the experiment does not change the product's default model.
- [FineWeb-Edu](https://huggingface.co/datasets/HuggingFaceFW/fineweb-edu): revision
  `87f09149ef4734204d70ed1d046ddc9ca3f2b8f9`, `sample/100BT` pool. The dataset
  declares ODC-BY; original text rights remain with their owners. The content is
  local benchmark input, not relicensed or distributed as part of this repository.

Public corpora are untrusted data. They are never executed, loaded as model
instructions, or sent to private services. Source hashes are verified before
Parquet decoding; decoding uses a private environment with `pyarrow==26.0.0`.
No user sessions or preexisting memory databases are read.

To prepare an already downloaded, checksum-pinned vector shard:

```sh
uv venv .spike-work/data-env
uv pip install --python .spike-work/data-env/bin/python pyarrow==26.0.0
.spike-work/data-env/bin/python spikes/data/prepare_vectors.py \
  /owned/path/vectors.parquet /owned/path/new-vectors.jsonl
```

The converter checks dimension, finiteness and nonzero vectors, counts distinct
float32 vectors and content hashes, and assigns deterministic partitions from
SHA-256 of each source ID. Its manifest records actual bytes, counts, source and
prepared hashes. A shard manifest explicitly says indexes and the full acceptance
have not run. FineWeb conversion, global corpus deduplication, full lexical/vector
coverage and the historical oracle are still required before the scale gate.

The converter handles SIGTERM at batch and publication boundaries. Before
publication finishes, it removes its temporary directory and rolls back links
that still point to its own files. Allow the current I/O to return. If a link
cannot be removed, the converter reports its path on stderr and exits with
status 1. A forced kill or power loss can leave a partial output. Check for
both files and verify the recorded hash before reuse.

Downloads use immutable `resolve/REVISION/PATH` URLs from this inventory, verify
size and SHA-256 before renaming a `.part` file, and reserve at least 30 GiB of
filesystem free space. Never count compressed Parquet bytes as original UTF-8
content bytes. The first diagnostic shard contains 38,462 vectors, not one million.
# Resumable downloads

`python3 spikes/data/download.py OWNED_DIRECTORY 16` verifies/downloads all 26
vector shards and the first 16 text shards using four workers. The directory
must have an `OWNER` marker. Partial transfers are resumed; final names are
published only after size and SHA-256 validation. Existing final files are
revalidated. The command reserves 30 GiB of free space. On Btrfs, the preflight
checks allocated data and metadata headroom, unallocated device bytes, and
quota limits. For multi-device Btrfs it counts only space in allocated data
chunks because per-device totals do not establish chunk placement. Without
permission to read quota ancestry, it uses the smallest headroom of all possible parent groups.
On an overlay, the upper directory's filesystem ID and inode must match the
merged mount root in the target namespace. A directory present in both layers
can have a synthetic inode. For those descendants the check requires the same
upper mount, filesystem and Btrfs subvolume as the verified root.
A hidden upper, a synthetic overlay filesystem ID, or a bind mount rooted at
a lower-only or synthetic-inode directory can prevent verification. Use a directly mounted scratch
volume for those configurations. The download receipt does not count
downloaded bytes as eligible content or assert that 16 shards pass acceptance.

When a legacy import checkpoint retains rows but has lost its byte count, the
import controller can recover the required space credit from those rows. It
uses the frozen manifest and matching preparer, and requires Linux read leases
on the manifest and the shards it needs. Insufficient verified credit leaves
the database at its original location.

Downloads keep an fsynced `download-state.json`, per-file attempt receipts and
`download-progress.json` in the owned corpus directory. Resume a recorded run
with `download.py DIRECTORY TEXT_SHARD_COUNT --resume`; every completed file is
revalidated and interrupted GETs resume their byte offset. `download.toml` defines
bounded retries for transient transport errors, HTTP 429 and 5xx; each file records
the policy hash. A failed file is recorded while other files finish. Partial and
failed receipts are retained. Verified downloads are preparation, not indexed
benchmark coverage. ETA remains unavailable across unequal shard sizes.

## Reproducible full-corpus stream

`prepare_corpus.py scan DIRECTORY VECTOR_SHARDS TEXT_SHARDS NEW_MANIFEST` checks
source hashes, deduplicates content and counts real UTF-8 bytes and float32 vectors.
Long text is split on UTF-8 boundaries into at most 64 KiB records. Added title/text
separators are excluded from eligible bytes. All vectors precede text shards; text
stops once eligible content reaches 50,000,000,000 bytes. Smaller input produces an
explicitly diagnostic manifest. Synthetic revision-oracle text never contributes.

`prepare_corpus.py stream DIRECTORY MANIFEST` reproduces the same stream without
retaining another large JSONL file. It rejects code/environment drift before
output and verifies the complete statistics and stream hash at EOF. Consumers
must reject an import if the producer fails; receiving a prefix is not acceptance.
Run these commands with the pinned private PyArrow environment. Corpus preparation
memory is separate from measured database RSS. Neither command claims indexing.
Parquet prefetch is disabled to avoid retaining whole-file read buffers alongside
the full-corpus deduplication sets. Source records and stream ordering are unchanged.
Changing the preparer changes its manifest code hash: create a new manifest and
compare its complete corpus statistics before using the new source to stream.

`scan ... --wait-for-downloads` overlaps preparation with the managed downloader.
Only fully published source files are consumed. A missing source waits only while
the recorded downloader PID/start identity is live; a terminal file failure or
changed process identity fails the preparation. Per-shard progress is fsynced next
to the requested manifest as `.progress.json`. Incomplete preparation can be
restarted with a new manifest path: it rereads sources and does not claim saved
hash state or exactly-once execution. No database is modified by preparation.

## Unvectorized query coverage

`prepare_text_population.py DIRECTORY MANIFEST NEW_OUTPUT` replays the pinned
deduplicated corpus and selects 512 evenly spaced text-only queries across its
unvectorized tail. Each query binds the original body hash, global memory ID,
partition and an ASCII search term. It never invents an embedding or retains a
second corpus stream. Use the same pinned PyArrow environment as preparation.

`--resume` revalidates completed selections while replaying the source prefix;
completed runs verify their artifact and return without changing retained files.
The immutable code/environment/config identity, fsynced selection journal and
per-4,096-document progress are recorded in the owned output directory. Source
hashes and all corpus statistics are rechecked; this operation does not reserialize
the prepared byte-stream hash. A process-kill resume has not yet been exercised.

The retained full run selected all 512 queries from 11,428,831 documents in
454 seconds, with all eight partitions represented. Its separate 8 GiB preparation
limit is not an engine memory result. Native mixed-query consumption, lexical
ranking and file-cache-cold coverage remain separate checks. Receipts are in
`docs/benchmarks/results/text-query-population/`.

`merge_query_populations.py VECTOR_QUERIES TEXT_QUERIES NEW_OUTPUT` combines
completed populations bound to the same corpus manifest. It copies only the
small query-vector sidecar, verifies its hash and records both metadata hashes.
The output appears only after both JSON files are complete. A failed copy or
cooperative termination before publication leaves the destination free for retry.
After a hard kill, check for a live writer before removing a leftover private
`.seed-*` directory or lock next to the destination.
Text queries have no vector offset or fabricated embedding. The full combined
fixture contains 3,840 queries; its 20 MB sidecar remains outside Git.
`check_mixed_population.py VECTOR_QUERIES TEXT_QUERIES MIXED_QUERIES OLD_PROBE
NEW_PROBE NEW_OUTPUT` checks malformed inputs and native query admission, then
deliberately rejects resource configuration before opening any database.
