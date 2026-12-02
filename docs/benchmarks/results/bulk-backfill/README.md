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
Both stores' FTS and lexical scope/key indexes covered all 8,192 rows. IVF_FLAT
and vector scope/key indexes covered all 8,191 vectors. Each index reported zero
unindexed rows. The last native lexical/vector versions were 566/567 in the
baseline and 40/39 in the candidate.

The provider client enforces a 100 ms interval between request starts. Saving
2,684 requests reduced the minimum interval time by 268.4 seconds. The observed
build time decreased by 268.0 seconds. This pair therefore supports a
batching-related throughput improvement. It cannot isolate the latency
contribution of direct native appends. These vector-heavy prefixes cover the
beginning of the licensed corpus. The full 50 GB fixture also includes a much
larger text population.

## 65,536-source initial trial

The incremental baseline finished in 3,156.03 seconds (20.77 rows/s) with 29,056
provider calls. It wrote 3,847,393,280 bytes, or 9.04 per logical byte. The
closed store occupied 1,138,888,704 bytes including 863,260,672 for native
indexes. All eight reopened hybrid witnesses passed. Peak daemon RSS was
368,623,616 bytes. The cgroup recorded 4,227 high events and zero OOM kills.

The earlier bulk candidate stopped on a failed read-only job poll. A cold copy
of that store had 65,536 lexical rows and 65,530 of 65,531 eligible vectors
published. Both native tables had used direct appends in later windows. The
candidate did not produce a final footprint or a build time.

A second copy reopened at the same model identity and retried the final vector
work. Its IPC polls repeatedly timed out over a 15-minute diagnostic window.
Cgroup memory peaked at 580,825,088 bytes, with 84,669 high events and zero OOM
kills. The diagnostics preceded the change to bounded IVF training and append
checkpoints. [Partial trial and recovery probe](65536-r1-interrupted.json)

## 8,192-source reverse-order trial

The memory-sized IVF candidate ran first. Each arm used a new independently
allocated copy of the closed seed and requested file-cache eviction for that
copy before starting the daemon. The source and pair multiset were the same as
the initial trial. Both daemons passed all eight cold-reopened witnesses and the
complete authority and six-index coverage audit.

| Measurement | Baseline | Candidate |
|---|---:|---:|
| Index seconds | 368.51 | 96.79 |
| Rows per second | 22.23 | 84.64 |
| Embedding requests | 3,621 | 937 |
| Daemon write bytes | 404,758,528 | 264,065,024 |
| Write bytes per logical byte | 7.61 | 4.97 |
| First closed store, bytes | 150,089,728 | 142,176,256 |
| Native index, bytes | 108,675,072 | 108,613,632 |
| Peak daemon RSS, bytes | 265,326,592 | 332,472,320 |
| Memory high events / OOM kills / build poll timeouts | 0 / 0 / 0 | 0 / 0 / 0 |

The candidate delivered 3.81 times the throughput with 34.8% fewer write bytes
and 25.3% higher peak RSS. The first closed native indexes differed by 61,440
bytes. The WAL occupied 151,552 bytes in each store after the offline audit.

Before training, a live candidate sample saw 5,119 vectors and no IVF coverage.
The next sample saw 6,142 trained vectors and 256 unindexed tail vectors at
75.63 seconds. Its final closed IVF reported 8,191 indexed vectors and zero
tail rows. Later lexical and vector append transactions were present after both
watermarks had published. [Reverse-order trial receipt](8192-r4.json)
