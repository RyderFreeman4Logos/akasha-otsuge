# Bulk index prefix benchmark

The paired trial runs the release daemon against the first 8,192 or 65,536 DBpedia
records in the licensed corpus inventory. Run it on Linux with the daemon's
managed cgroup limits. Supply the baseline and candidate
release binaries, the production corpus seeder, the retained Parquet directory and
a new output directory on the same disk as the desired test store. Repeat with
`--first candidate` and a new output directory to reverse execution order.

```sh
python spikes/data/bulk_prefix.py \
  --baseline "$baseline_binary" --candidate "$candidate_binary" \
  --seeder "$corpus_seed_binary" --auditor "$corpus_index_audit_binary" --corpus "$corpus_directory" \
  --output "$new_trial_directory" --rows 8192
```

The controller verifies each source shard against the pinned SHA-256, checks the
seed acknowledgements and copies the closed authority to separate extents for
each arm. It requests file-cache eviction for those copied seed files before
starting each daemon. Each arm runs `index sync` and checks the entire multiset of provider
input hashes and float32 vector hashes against the source. The closed store must
reopen with the same index status and pass eight hybrid searches, one per scope,
at the expected revision. The completed pair is saved in `paired.json`.

Index time includes job admission and completion polling. Process write bytes
come from Linux `/proc/<daemon-pid>/io` over that interval. The denominator is
the indexed UTF-8 text size plus four bytes per vector component. Each closed
store's allocation comes from file block counts. Device firmware caches and
concurrent host activity can affect wall-clock measurements.

## 8,192-source paired trial

The initial baseline-first trial used reflinks of the closed seed, in a fixed
order with no file-cache eviction. The baseline and candidate both indexed 8,191 vectors. One source exceeded
the vector input policy. The pair covered 2,833,337 UTF-8 bytes and 53,158,841
logical text and float32 bytes. Both daemons passed the eight reopened scope
witnesses and matched the source vector pairs.

| Measurement | Baseline | Candidate |
|---|---:|---:|
| Index seconds | 384.93 | 116.89 |
| Rows per second | 21.28 | 70.08 |
| Embedding requests | 3,621 | 937 |
| Daemon write bytes | 400,781,312 | 319,279,104 |
| Write bytes per logical byte | 7.54 | 6.01 |
| First closed store, bytes | 150,077,440 | 141,750,272 |
| Native index, bytes | 108,662,784 | 108,163,072 |
| Peak daemon RSS, bytes | 251,551,744 | 379,523,072 |
| Memory high events | 0 | 25 |
| OOM kills | 0 | 0 |

In this pair the candidate indexed 3.29 times as many rows per second and wrote
20.3% fewer bytes. Peak daemon RSS increased by 50.9%. The first closed native
index occupied 499,712 fewer bytes. The authority WAL measured after the reopened
queries occupied 9,838,592 baseline bytes and 323,584 candidate bytes. That WAL
sample follows both index completion and the eight query jobs.
[Trial receipt](8192-r1.json)

An offline audit subsequently opened fresh reflinks of both stopped stores.
It checked both indexes against all 16,390 covered outbox sequences per
generation. Each baseline generation had 16,390 individual completions. Each
bulk generation used nine contiguous ranges and zero individual completions.
Both stores had native FTS, IVF_FLAT, scope and key indexes.
