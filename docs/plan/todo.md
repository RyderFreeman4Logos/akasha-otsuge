# Active work and complete remaining checklist

The table records the outstanding acceptance work as of 2026-12-01 UTC. The dated entries below preserve earlier measurements and decisions. GitHub tracks current issue status. [Open issues](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues?q=is%3Aissue+is%3Aopen)

| Issue | Verified | Outstanding acceptance |
| --- | --- | --- |
| [#26](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26) | A downloaded Linux candidate passed first install, upgrade, rollback and restore. All four host guides passed their command checks, and Claude-only acceptance closed #12. On Debian 12, the downloaded `2df37ab3` candidate returned one JSON error for a refused write and passed all three bounded low-disk checks. [#115 closure](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/115#issuecomment-6994234461) · [Package](../benchmarks/results/mvp026-linux-package/hosted-4e7b3a2.json) · [Guides](../benchmarks/results/mvp026-linux-package/four-host-guide-commands.json) The guide from the `688ab304` archive matched all 28 source pages, 144 link destinations and 65 code blocks. [Archive checks](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-6996163976) The downloaded `2f037b17` package also preserved 340 commits and 129 events through upgrade and rollback. [Upgrade readback](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7177483189) The downloaded `8fb2b3d` package also passed upgrade and rollback. [Package readback](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7211715962) | Complete the original-scale checks in #65. [Remaining dependency](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-6986830762) |
| [#27](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27) | The 27 pairs cover all ten intent pairs. All 54 native receipt digests matched the published baseline. In 27 Consult runs the caller received only the public result. Main-agent use totaled 98,312 Direct and 67,556 Consult tokens. External investigation used 947,691 tokens. Four single-host routes and a four-route cycle passed with deterministic replies. [Per-pair measurements](../benchmarks/results/mvp027/caller-boundary-r1.json) · [Host checks](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/98) The downloaded package also passed C02 and H04 and excluded the withdrawn candidate from the C03 search results. These regressions used no model calls. [Package regressions](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-6996836860) | All 27 Consult results missed the expected status. The 54 anonymous answers await human scoring. No reviewer is currently available. The 33 other tasks returned authority denials on the frozen inputs, and V02 also lacked a precondition. [Original inputs](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-6987978368) |
| [#28](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28) | A downloaded candidate passed the nine-step Pi rehearsal. On the 69b007e package the provider succeeded after 1,605.170 s and timed out after 1,700.001 s in a separate control. Pi 1.4.0 completed one native request after 1,605 s of silence. [Rehearsal](../benchmarks/results/mvp028-pi-rehearsal/README.md) · [Package and clocks](../benchmarks/results/mvp028-pi-rehearsal/integrated-wall-clock-r1.json) The `688ab304` package passed four isolated host workflows and four cross-host routes. Its source passed all 16 Caller/Runner contracts. All 24 requirement rows have candidate-level dispositions. [Package and host evidence](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-6997255557) The December 1 matrix links all 24 requirement rows to their evidence. [Matrix update](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/148) | Once #26, #27 and #65 qualify, sign off the [24-requirement matrix](acceptance-matrix.md), link each result to the release commit, publish the final tag and package, and repeat installation and readback from that download. |
| [#65](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65) | A 30-minute private run verified 10,317 of 21,600 scheduled original writes (29,700 operations overall) and missed nine thresholds. At the successful-write P95 of 15.414 s, 15.105 s elapsed between acceptance and first worker claim. An earlier 90 s run of the same parent completed all 1,080 writes at 1.345 s P95. [Four private runs](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-6994285222) A separate small store passed a killed physical index build, hot reduction from 2 GiB to 512 MiB, two published-manifest failures and two authority corruption checks. Each recovery reread the same 630 original sources. [Sustained run](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-6991830188) · [Recovery measurements](../benchmarks/results/mvp024-storage-pressure/installed-recovery-69b007e.json) All 2,791 native receipt units matched the independent manifest for 11,428,868 records, 50,001,003,051 bytes, and 1,000,000 vector-cohort records. The stopped store has a hash for each of its 9,045 files. The official package opened the full store with a 512 MiB target and read four original texts, including the last row. [Full input reconciliation and startup](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7168165199) On December 1 the daemon exited with code 0. The first segment job reopened as `failed / PROVIDER_INTERRUPTED`. Its controller exited with code 1 when the extent check failed. Two cold reads found 318,573 lexical rows and 131,234 vector rows. The second segment reused the same SSD layer. Its lookup service exited, and the index job reopened as `failed / MODEL_UNAVAILABLE`. An independent read-only open recovered 463,101 lexical rows and 275,740 vector rows. [First segment](../benchmarks/results/mvp024-original-resume/segments-2026-12-01.json) · [Second segment cold read](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7312744559) | Finish the full lexical and vector indexes. Verify all physical counts, 100,000 changes, the three 100-client profiles, burst recovery and the remaining original-store faults. Publish the measured disk and memory use, latency and consistency results. |

On December 1, a cold read after the fourth segment found 494,221 lexical rows and 306,860 vectors. The fifth segment reopened the same SSD data and started with the lower-memory lookup. On one million inputs, the lookup’s peak RSS fell from 431.8 to 222.7 MiB. The 92 comparison requests returned identical status codes and response bodies. [Fourth segment and cold read](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7318293305) · [Lookup comparison](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/175#issuecomment-7320528308) · [Fifth segment startup](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7321710861)

The offline import writer exited successfully. Its controller missed the final RSS measurement, so the writer’s peak through shutdown remains unknown. On November 26, the `688ab304` index controller exited with code 1. The last job record then showed `running`. The December 1 cold open found `failed / PROVIDER_INTERRUPTED`. [Controller exit](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7210256229) · [Persisted job](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7210387622) · [Disk use](../benchmarks/production-scale.md#full-import-and-disk-use)

On 32,768 DBpedia and FineWeb records plus two scope markers, `688ab304` and `2f037b17` each indexed 33,063 lexical rows under the 512/640 MiB limits. In one run per package, the merged daemon recorded 45.0% fewer Linux process write bytes, including authority I/O. The samples ran immediately before the `index sync` request and after the completed `index status` readback. Its search directory occupied 5,136,384 more bytes after shutdown. [Paired measurements](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/139#issuecomment-7178749371)

On November 26 UTC, two SSD trials each used 512 DBpedia inputs and their 1,536-dimensional vectors. After a normal stop in one trial and a process kill in the other, the merged package reopened each index at 95 lexical and 79 vector rows, completed 512 of each, and returned the expected early and late records first in scoped queries. The read-only backing layers matched their earlier digests after both runs. Full-scale acceptance remains open in #65. [Recovery readback](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7178991617)

The corrected `25993628c54e` Linux candidate passed all ten read-recovery comparisons against `8fb2b3d`. A complete retry on the same original cleared its public gap and retained the private diagnostic. Partial reads and independent gaps still appeared. #27 retains its original 60-task denominator, recorded costs and pending human judgments. [#151 closure and package controls](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/151#issuecomment-7304705472)

On the `e2a30da8` candidate, a Pi principal using Grok 4.7 chose JSON without an operator vote. Given the captured source pointers, it applied the next conversational correction to that decision. After three native compactions with controlled summaries, another principal retrieved the corrected decision and implemented both outputs. All four consumer checks passed. A separate fixture with explicit project scopes preserved beta’s choice and both old receipts when alpha changed. [#153 closure, costs and package controls](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/153#issuecomment-7305986771)

After three native Pi compactions with controlled summaries, a no-hint Consult delivered the corrected decision in 1,079 bytes. A fresh Grok principal implemented both callers and passed four behavioral checks. In a separate Pi session, a principal located a new 177-byte user correction from its job, revised the decision, and read it back after restart. Both principals exceeded their preset cumulative token budgets. The 54 original human judgments remain outstanding. [Post-compaction action and costs](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7311098265) · [Current-turn correction](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/167#issuecomment-7312060251) · [Current answer fields](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/169)

A fresh Codex session submitted a scoped search for the Pi correction. The search found the revision. The agent neither opened the result nor changed the code. The run used 40,693 tokens against a 40,000-token limit. Three of five behavior checks passed. Agents can now use `job show SEARCH_JOB_ID --check-selected` to check their search results before acting. If a correction supersedes a selected revision, the command returns `STALE_RECALL`. [Codex session and costs](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7314042743) · [Current revision checks](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/174)

After a terminal Consult failure, an authorized caller can now use the scoped CLI search suggested in the public error. In a Pi protocol fixture, reading the failure started no job. An explicit search against the empty index returned `no_hit`. The original Consult kept its error and had no receipt. [#157 closure and package comparison](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/157#issuecomment-7306033753)

#117 now reads the active list and its jobs at one committed storage sequence. Its installed executable returned the expected fields for all four queue/build-epoch option combinations. The Linux gate cleanup race closed in #118 after the harness bound its cleanup signal and exit wait to the same Linux process handle (pidfd). [Queue verification](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/117#issuecomment-6993524688) · [Cleanup verification](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/118#issuecomment-6994093161)

The original store passed the boundary where the old writer had exceeded 640 MiB. The repaired writer replayed 4,096 rows, then committed 4,096 fresh rows. Both native receipts matched the private transition. [#99 closure and measurements](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/99#issuecomment-6987164146)

Claude-only acceptance closed #12. Claude Code 2.1.311 with the approved local Grok backend completed one Caller and four Runner requests. After restart, the daemon returned the same answer and receipt and verified the complete 146-byte source. The unavailable optional memory index remained visible in the public result. SDK fork and resume were also verified on 2.1.322. [Authenticated acceptance and limitations](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/12#issuecomment-6986770692) · [Fork provenance](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/102)

The 16 Caller/Runner API contracts passed. The native CLI evidence covers four single-host routes and a four-route cross-host cycle. A separate run on each of the two tested Claude Code versions verified a typed request, an independent Runner, and readback of the original with both hint settings. [Host matrix](../benchmarks/results/mvp027/native-host-matrix-r1.md) · [Claude terminal receipts](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-6989497475)

The full-corpus work in #65 has the following dependencies. Each result must identify its dataset, runtime and profile.

1. All 2,791 input and acknowledgement units have been reconciled. The stopped-store file inventory and four original reads under the 512 MiB target also passed. Retain the failed terminal memory check. The segmented index uses the same upper and work directories on the mirror SSD, with a 30 GiB free-space floor. [Native receipts and exit](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7168165199)
2. Build the full lexical and vector indexes. Verify source coverage, all 1,000,000 vectors, scoped warm queries, and cold and warm ANN recall at both required budgets.
3. Apply 100,000 revision changes. Read their original and revised contents, check each partition's exclusions, and verify retirement, restoration and scope precedence.
4. Run the 100-client workload for 1,800 seconds per profile. Verify acknowledged original bytes offline. Measure write completion during a physical index build, role-specific throughput and latency, memory, queue growth, simultaneous burst admission, and overload recovery. The release-matched 90-second parent confirmed 1,080 original writes at P95 1.35 seconds. The rejected candidate confirmed 604 at P95 12.08 seconds. [Paired runs](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/111#issuecomment-6990261991)
5. Verify low-memory startup and 2 GiB to 512 MiB hot reload, backlog recovery, correction during retrieval, generation switches, worker failures, invalid reloads, disk exhaustion and corruption. Check original receipts across each of the four specified process termination points and bind the real timeout results to the release. [Fault and resource criteria](../spec/08.md)

## Earlier status and measurements

Post-merge readback found #24 automatically marked completed at
2026-11-11T07:31:41Z even though PR64 covered only software controls.
[Issue #65](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65)
supersedes that incomplete closure and retains the entire unchanged MVP-024
acceptance. #24 is not counted as accepted. Partial PR descriptions must use
`Refs` links and avoid even negated closing-keyword references. All historical
#24 evidence below retains its original identity; remaining work is tracked in #65.

Issue #25 closed as completed after PR #62 merged as a500d53, with the same
tree as reviewed 014e15d. The [final migration archive](../benchmarks/results/mvp025-snapshot-delta-final/README.md)
preserves canonical 599 Rust passes/35 ignores, independent conventional PASS
with zero findings and four fresh delta tests, successful CI42878422485, and
all six real unchanged-snapshot acceptance units. The latter retained 27,511
commits and 1,687,022 revisions from 3,525,645 rows, proved complete output/repeat
equality and unchanged inputs, then removed the disposable native store/output.
Changed-source lifecycle is independently covered by the structural fixture;
it is not a claim that private source records were modified for this acceptance.
PRs #57 through #61 and their historical gates, failures and real-data identities
remain linked from the final archive.

The existing SSD worktree is reused on fix/mvp-024-windowed-maintenance, based
on PR #75 merge `a177d6e`. No additional corpus or Rust target is copied.
PR #67 is merged as b71b18d. PR #63 completed controlled budget-change drain/reopen and published
the migration evidence/TODO documentation from d6552b9. The merged tree matches
reviewed 0de2704 exactly; its canonical gate, independent R2 review and CI passed.
PR #64 completed measured job admission, native worker reservations and separate
daemon/runner accounting, retaining ownership through reopen. Its exact-source
gate (625 Rust executions, Python 34 / Node 7), independent review (zero findings,
44 fresh tests) and CI42977669246 passed. The merged tree matches reviewed fa88d7c.
The [software-control archive](../benchmarks/results/mvp024-software-memory/README.md)
retains failures, final evidence and public readbacks. PR #66 completed the
functional owned-cgroup leaf at reviewed 8442871, merged as 9253a8b with the
identical tree. Its [complete evidence archive](../benchmarks/results/mvp024-owned-cgroups/README.md)
retains all 19 attempts, exact gate (626 Rust / 39 intentional ignores, Python 34 /
Node 7), two separate committed real-kernel tests, independent PASS with 44 fresh
tests, CI42989102629 and public report readback. Production coverage/load is next.
All 42 retained shards were freshly rehashed (43,986,181,099 bytes). A small
[production corpus pilot](../benchmarks/production-scale.md) passed at 1,024 real
records: all 1,042 current claim hashes and eight partition witnesses matched.
Its 4,449,979 unique bytes produced 149,250,048 bytes of search data and 1,109
native versions in 32.330 seconds. The successor coalesces bounded native writes
for both search paths; causal version-count regressions, buffer/order controls
and related retrieval/seed checks pass (34 tests, one intentional ignore), with
all-target Clippy. The [paired measurement archive](../benchmarks/results/mvp024-production-pilot/README.md)
retains identical inputs/acknowledgements/oracle, all failures and both stopped
stores' cleanup: successor indexing took 10.559 seconds with 86,781,952 search
bytes, 912 files and 132 native versions. RSS sampled peak increased; no memory
improvement or scale extrapolation is claimed. PR #67's final exact gate passed
633 Rust executions (39 ignores), Python 35 and Node 7. Independent conventional
review passed with zero findings and 37 fresh tests; its complete report and
parent citation corrections are published. Hosted CI43009584075 passed; merge
b71b18d has exactly the reviewed e5746ac tree.
The next [exclusive version-pruning leaf](../benchmarks/results/mvp024-native-prune/README.md)
is committed as c0b9a96 after unchanged RED/GREEN and 33 related retrieval tests.
Its identical 1,024-record pilot retains all current-claim and partition oracles
with 5,332,992 allocated search bytes, 77 files and one native version. Both pilot
processes exited and their disposable store/socket were removed. Commit e36916a
also adds the missing BTree merge-key index to both native tables; an unchanged
behavioral RED/GREEN proves native indexed lookup, and 34 related tests plus
Clippy pass. Two earlier fixture compilation failures remain separate.
The larger identical-input pilots both failed: 8,192 records / 35,875,218 unique
bytes / 8,322 claims reached 3,140 and 3,380 indexed rows before the public status
IPC timed out. Sampled RSS peaks were 691,466,240 and 689,385,472 bytes, both over
640 MiB. The successor records growing anonymous memory and kernel high-pressure
events; the precise timeout cause remains unclassified. Neither reached complete
output oracles. All receipts are retained and both disposable stores were removed.
The full `b801af9` gate passed 640 Rust executions / 39 ignores, Python 35 and
Node 7, but independent R1 blocked publication for a missing per-prune execution
lease check. Commit `c0de454` repairs the shared rebuild/prune guard after an
actual native-deletion RED; unchanged-test GREEN, 35 related tests and Clippy
pass. The following `5163147` gate r4 timed out in the unchanged installed
daemon suite at 300 seconds; its last test and cause remain unavailable. The
unchanged installed-entrypoint diagnostic passed 172 daemon tests in 251.03
seconds, without explaining r4. Gate r5 then failed the incident root-revocation
fixture after it restored access before workflow settlement. The exact isolated
selector passed once; that does not override the failed full gate.

[PR #69](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/69) preserves the
existing runner barrier until the revoked runner exits, retaining the original
PATH_DENIED, unchanged-memory and no-replay assertions. Both exact `bcec374`
canonical gates pass 634 Rust executions / 39 intentional ignores, Python 35,
Node 7 and installed lifecycle/UID/TCP checks. Its full independent review passes
with zero findings and 26 fresh tests. Both hosted CI attempts failed in apt
before project checks because the Ubuntu mirror DNS lookup failed. The single
retry was exhausted. PR #69 subsequently merged through PR #70's reviewed
integration, whose hosted CI passed. The retained barrier prevents a
normal successful runner result; PID disappearance alone does not prove the
signal-level cancellation path. Historical r4 timeout causality remains unknown.

Local merge `2512229` integrated the reviewed fixture into the maintenance
branch without rewriting `5163147`. The
[integration archive](../benchmarks/results/mvp024-native-prune/README.md#integration-validation)
retains both failures, diagnostics, foundation gates, full review and CI failures.
Candidate `2987eb1` then passed its exact R6 canonical gate (641 Rust executions,
39 intentional ignores, Python 35 / Node 7 and installed lifecycle/UID/TCP),
whole-range independent R2 review (zero findings, 61 fresh passes / three ignores),
and hosted CI43942780707. PR #70 merged as `63acf39` with the exact reviewed tree;
PR #69 was also marked merged through that history. The
[final archive](../benchmarks/results/mvp024-native-prune/README.md#final-publication)
retains complete reports, logs and readbacks, including every earlier failure.

- [x] Pass the integrated maintenance candidate's exact canonical gate and
  independent whole-range R2 review; retain every previous failed attempt.
- [x] Restore hosted CI execution after the recorded package-mirror DNS failure,
  then publish PR #69 and the dependent maintenance changes with exact readback.
- [x] Verify and publish the independent native-startup resource leaf, including
  foreground/detached entrypoints, exact canonical gate and independent review.
- [x] Verify production defaults on the bounded real corpus, with complete
  current-claim/partition checks, original resource limits and exact cleanup.
- [ ] Complete the unchanged full corpus/load/recovery criteria below.
- [x] Implement explicit production vector scope coverage while preserving the default
  all-claim policy, old configuration digests, contiguous completion and generation
  activation. Verify actual provider calls, excluded-scope disclosure and reload.
- [x] Publish the vector scope leaf after its exact canonical gate, independent
  review and hosted CI. Full corpus admission remains a separate unchecked task.
- [x] Resolve the 37 oversized vector documents through verified licensed inputs
  and documented model/vector identity, without increasing the product limit or
  downloading another full corpus.
- [x] Publish the cohort seeder, exact-input lookup and bounded real-vector
  evidence after the final canonical gate, independent review and hosted CI.
  PR #73 merged with the reviewed tree; its final archive retains all limitations.
- [x] Reproduce the complete original corpus manifest and isolate preparation
  memory through one unchanged-budget prefetch control. Preserve the baseline
  resource failure separately from the successful source reproduction.
- [x] Freeze the repaired preparer and generate its new code-bound manifest;
  verify full corpus equality and its unchanged 2 GiB observed memory ceiling.
- [x] Publish the preparation leaf with exact local gate, independent review and
  hosted CI. PR #74 merged with the reviewed tree; source reproduction and memory
  passed while the 13-record production admission failure remains preserved.
- [x] Resolve the 13 empty-claim splits found by the complete production record
  census. Exact diagnosis found one whitespace byte at each tail. The source
  repair passes unchanged RED/GREEN and all five seeder tests while preserving
  bytes, UTF-8 spans and irreducible rejection. All 13 real bodies passed
  byte-identical replay and all 39 daemon current reads. The
  [claim-tail archive](../benchmarks/results/mvp024-claim-tail/README.md) preserves
  the cleanup/environment failures and their completed reconciliation.
  PR #75 merged with the reviewed tree. Its canonical gate passed 652 Rust
  executions, 35 Python tests and seven Node tests. Independent review reported
  zero findings; hosted CI44016475601 passed. The final publication archive
  retains the complete receipts. The original full admission run remains failed.
- [x] Import a bounded prefix of 65,536 real sources and check all current claims,
  original reads and 16 input-unit digests. This does not establish full coverage.
- [x] Collect both incomplete prefix-index attempts. R1 failed its disappearing-file
  observer. R2 ended through deliberate native cancellation after measured reclaim
  and read amplification. All owned processes exited and the socket was removed.
  The retained 2,354,728,960-byte store has a complete 14,079-file digest inventory.
- [ ] Publish bounded windowed native maintenance after canonical gate and independent
  review. The first candidate passed its canonical gate, but independent R1 found
  maintenance could select the old query generation. A deterministic native RED
  reproduced 48 writer rows left unindexed. The explicit writer-object correction
  passes eleven retrieval tests with one intentional ignore. Its own canonical
  gate and full-range review remain pending. The
  [evidence archive](../benchmarks/results/mvp024-windowed-maintenance/README.md)
  preserves the stopped baseline, diagnostics, rejected review and correction.
- [x] Measure the R3 prefix rebuild, index-period memory and I/O, eight keyword
  witnesses, read-only ANN recall and eight hybrid witnesses after reopening.
  The [R3 report and replay](../benchmarks/results/mvp024-windowed-maintenance/README.md#r3-real-prefix-index-and-search-recovery)
  retain the first warm hybrid timeout and the original job's recovered failure.
- [x] Admit a separate importer source epoch and grow from 16 to 32 verified
  units and 131,072 authority records. The derived search inventory stayed unchanged.
- [ ] Verify the incremental index over the additional 65,536 records and
  establish the cause and recovery behavior of the first warm hybrid stall.
- [ ] Integrate the bounded capture reader and finish the real 100-client controller.
  Focused native client, capture, current, scoped-history and correction fixtures
  passed. These small fixtures do not establish the required workload duration.
- [ ] Stream the full eligible cohort and unchanged lexical source data through
  bounded preparation and production import; verify actual counts and byte
  coverage before full load/recovery admission. The source census is not import.
The allocator observation supports retained free arenas but failed a disk census
race and lacked cgroup delegation because the preload reached helper processes.
A one-setting mmap control under enforced original limits still failed at
6,270/8,322 and RSS 679,796,736 bytes. Both failed stores/sockets were removed.
The setting alone is insufficient; full output oracles and exact IPC causality
remain unresolved. Pinned Lance source also shows creation-only FTS memory/worker
settings are not retained for default updates. The new
[bounded controls](../benchmarks/results/mvp024-native-memory/README.md) preserve
one further FTS-only failure and two complete arena-limited runs. FTS1/32 alone
failed at 3,622/8,322 with sampled RSS 692,056,064 bytes. Adding an explicit
two-arena setting completed all 8,322 claim checks and eight partition witnesses:
FTS1/32 used 203.635 index seconds and peaked at 406,609,920 sampled RSS bytes;
FTS1/1 used 795.438 seconds and peaked at 282,107,904 bytes. Every control retained
the original limits/deadlines; all three disposable stores/sockets were removed.
The 32 MiB setting is selected for the next production-startup leaf. These single
tuning observations do not establish full scale or a causal performance interval.
Commit `92031ea` also passed the same real corpus through its release daemon's
own startup defaults, with no external native tuning: all 8,322 claims and eight
witnesses passed, indexing took 218.891 seconds, and sampled RSS peaked at
414,588,928 bytes across 197 complete/enforced observations. Its store/socket
were removed after full file hashes and consumer checks. Its later final
canonical artifact was verified separately as described below.
Its first full gate failed an existing native-consult fixture's empty PID read.
Both readiness producers now publish the completed PID atomically; deterministic
source-derived RED/GREEN and 32 native consult tests pass without changing
ownership assertions or deadlines. The failed gate and isolated diagnostic are
retained. The repaired `b83cf3d` gate passed 643 Rust executions / 39 intentional
ignores, Python 35, Node 7 and installed lifecycle/UID/TCP checks. The exact final
binary also passed the identical corpus: 8,322 claims, eight scoped witnesses,
212.304 index seconds and 198 complete enforced samples. RSS maximum was
418,988,032 bytes and P99 413,306,880, with zero sampled OOM kills. Its exact
127,373,312-byte data directory and owned socket were removed.
The full independent review reports zero actionable regressions and 64 fresh
Rust passes. Its detached smoke remains a failed alternate-UID prerequisite;
the exact lower-level launcher failure was not captured. The unchanged helper
and same binary subsequently passed the parent environment's UID/lifecycle smoke.
CI43963794901 passed all 643 Rust / 35 Python / seven Node checks and installed
acceptance on the reviewed tree. PR #71 merged as `96e2b5f` with that same tree.
The [final archive](../benchmarks/results/mvp024-native-memory/README.md#final-artifact-and-publication)
retains the complete report, separate smoke outcomes, final pilot, gate and CI
logs, exact cleanup and publication readbacks. Full-scale acceptance stays open.
No production scale result is claimed. The 37 vector documents over 4,096 bytes
need an explicit input/model/generation solution before million-vector acceptance.
A licensed 37-row dictionary-vector supplement is prepared. The 2026-11-16
41-shard read-only census verifies 1,000,000 distinct original vectors,
999,963 eligible complete inputs and 37 nonoverlapping supplementary vectors.
All 999,963 eligible original inputs also have distinct text hashes. The full
10,959,509-chunk text-shard overlap scan is a superset of the old cutoff; the
historical lexical count was not recounted in that census. The subsequent
full-preparation runs reproduce all 50,000,002,783 eligible bytes exactly. Only 68,006
bytes of census receipts were retained, with no second corpus copy.
PR #72 adds optional explicit vector scopes while retaining complete lexical indexing
and the default all-claim policy. Its [focused evidence](../benchmarks/results/mvp024-vector-coverage/README.md)
preserves the unchanged-test behavioral RED/GREEN, two fixture compilation
failures, and 67 related Rust passes / one intentional ignore plus Clippy and
format checks. Generation switching retains the old selection until activation;
removing the selector restores the old all-memory identity. Excluded queries
report their coverage gap without embedding calls, and excluded records still
have contiguous completion entries. Its exact canonical retry and CI both pass
650 Rust executions / 39 intentional ignores, Python 35, Node 7 and installed
lifecycle/UID/no-TCP checks. The first gate's unchanged Codex `HistoryGap` remains
unclassified. R1's product review passed, but its overall FAIL remains because
it overwrote a parent scope receipt and left a stale report-hash attestation.
R2 independently recertified the intact gate/tests and final promotion evidence;
the unavailable original scope bytes were not reconstructed. Both complete
reports are published on [PR #72](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/72),
merged as `c51f97b` with the reviewed tree. Cohort seeding and exact-input lookup
are committed at `3b53674`; the [bounded real-vector evidence](../benchmarks/results/mvp024-vector-cohort/README.md)
retains 8,229 sources, all 8,359 current-claim checks and 1,061 exact retained-vector
input/output pairs. The first keyword query used the wrong branch and failed.
The same persisted store subsequently passed eight corrected keyword witnesses
and eight vector self hits with unchanged index identities and no seed/index
replay. All sampled daemon limits were enforced; helper memory is reported
separately. The 152,547,328-byte disposable store and owned socket were removed
after complete file hashes, terminal-process and consumer checks. The 3.4 MB
archive retains the failure and all receipts, without copying the raw corpus.
PR #73 merged as `1c6eed5` with the reviewed `235884d` tree. Its exact
canonical gate and CI pass 651 Rust executions / 39 ignores, Python 35 and
Node 7. Independent source/evidence review passes with zero findings and ten
fresh Python tests; its Rust invocation failed the read-only shared-target
prerequisite before tests. The canonical and separate parent example runs
each pass four tests. The [final publication archive](../benchmarks/results/mvp024-vector-cohort/README.md#final-publication)
retains these distinct results and complete public readbacks.
The [full preparation evidence](../benchmarks/results/mvp024-full-preparation/README.md)
retains a byte-identical baseline with RSS 3,829,080,064 bytes above its 2 GiB
ceiling, and a single prefetch-disabled control with the same complete manifest
and RSS 2,012,385,280 bytes below that unchanged ceiling. Both stream hashes
were computed without retaining the 84 GB JSONL expansion. Committed-source
`af8eb1f` also reproduces the entire corpus with RSS 1,992,634,368 bytes. Its new
manifest differs only in the preparer code hash. The complete shape census finds
13 empty-claim splits, so the overall admission run remains failed and full
production import/load/recovery remains pending. All 13 source identities and
the unchanged failed terminal are retained in the source-validation archive.
The supplement and functional coverage contract do not establish million-vector
or full-scale acceptance.
The first broader candidate regression had 167 daemon passes and one editor
delegation failure; its exact selector passed without explaining that failure.
A single diagnostic topology did not reproduce it and had 18 other IPC failures.
Both remain preserved and unclassified. The observed procfs child-exit mechanism
has a separate real-process RED/GREEN regression. The successor passes 98 library,
168 daemon and two actual kernel tests, plus Clippy. Bounded whole-census
resampling is not asserted to explain either historical suite failure.
The full corpus/load/recovery checklist below remains open. PR #56
provides observability only; it does not establish enforcement or scale acceptance.
All seven #24 dependencies are completed; its stale blocked label was removed.

Then finish #26 packaging, #27 fixed-reference quality evaluation and #28 final
release. #12's reviewed implementation is retained, but actual Claude
authentication is deferred. The owner authorized Codex, or Pi/Hermes through
localhost:48317, as a temporary substitute; substitute results are not
Claude-native evidence. mp SSH access remains a separate external blocker.
Every unfinished issue and its original dependencies is listed below.

The first pruning candidate 2e320a4 failed its canonical gate in an unchanged
Mempal test with an unexpected busy result. That occurrence remains unclassified.
The [separate Mempal lock leaf](../benchmarks/results/mempal-output-lock/README.md)
proves and repairs retained-descriptor lock lifetime without changing the original
assertion: five library and 17 public migration tests pass. Its exact e7cef25 gate
passes 634 Rust executions (39 ignored), Python 35 and Node 7; independent review
passes with zero findings and 23 fresh tests. PR #68 is merged as 9f2ba15 with
exactly the reviewed e7cef25 tree; the complete public review was read back and
CI43020682782 passed with an actual cache hit. Its final archive retains those
receipts. The integrated pruning branch's 767b39e canonical passed 638 Rust
executions, Python 35 and Node 7 before the key-index change; this historical
receipt does not qualify e36916a or the final documentation tree. Obtain the
complete candidate's fresh gate/review/publication. All original full-scale and
downstream acceptance remains open.

## Session operating rules

- Daybreak and red-team work are temporarily deferred by the owner. Continue
  normal development, existing functional regressions and conventional code
  review; do not launch new red-team campaigns or claim the deferred work passed.
- Load `/home/obj/.hermes/skills/software-development/wd/SKILL.md` before every
  non-CSA task expected to exceed 90 seconds, including after compaction.
- Resolve this session's active provider TTL afresh for each arm; keep one shared
  parent relay. No cache-hit claim without telemetry.
- Launch long executable tasks with `nohup`, detached stdin and durable logs,
  PID/start-time, admission and terminal receipts. Keep one completion listener.
- At check-ins verify exact process identity, durable progress, original campaign
  age and a bounded next action. Reconcile terminal work before any resume;
  never reset an existing operation deadline or replay ambiguous effects.
- Keep one database writer. Reuse the 42 retained compressed source shards and
  existing writable SSD; reverify hashes before new acceptance and stream the
  84 GB expansion without retaining it.
- Keep `target` and `.spike-work` at the corresponding
  `/ssd/mirror-rootfs/home/obj/project/github/RyderFreeman4Logos/akasha-otsuge/`
  paths, reached through checkout symlinks. Do not recreate large artifact roots
  on the home filesystem. Remove owned obsolete build/probe/diagnostic outputs
  after their consumers finish; preserve compact receipts and reusable corpus.
- At a requested restart barrier, let native agents and non-durable jobs end
  naturally. Do not launch commits, long gates or new native agents; no handoff
  file unless requested. Resume only after the user confirms the restart.

## Restart review and process improvement

#1/#2 are merged and closed. #3's repeated full-scale failures held up all later
Issues. The final fixed 3,840-second concurrent case has now passed; its final
commit is 392298, distinct from the build interval's ending commit 370032.
The prior pause was intentional: measured work and reviewers ended naturally,
while follow-up validation, archive, final ADR/review and merge remained undone.

The six follow-up phases, final archive verification, exact-HEAD gate, independent
review and Linux CI passed; PR #31 is merged and #3 closed as completed. Reuse unchanged passing receipts, preserve each
historical binary's identity and retain all failures. Consolidate the remaining
checklist instead of appending stale running snapshots. Then implement one Issue
at a time in the specification's dependency order, with focused regressions and
one final exact-HEAD gate/review per candidate. No speculative parallel writers
or repeated full-corpus acceptance on unrelated intermediate changes.

The 2026-10-30 audit finds 10 open Issues (#12, #20–#28). #4–#11 and #13–#19 are closed
with merged PRs #32–#38/#40/#42/#43/#44/#45/#46/#47/#48; no verified implementation waits for closure. #7's
review found an anchor race and its sibling; both have causal regressions, and
the final candidate passed its own gate, independent R3 review and CI. Finish
one dependency leaf through publication before merging the next. During a fixed
long acceptance, independent preparation may use one isolated SSD checkout and
the shared build cache, without changing the frozen source or release executable.
Keep one build writer and remove the temporary checkout after publication. Keep
passing unchanged full-data receipts, rather than rerunning them for each leaf.

#10's final exact-HEAD gate and hosted CI passed before the intentional restart.
After resume, the unchanged receipts were collected, independent R2 review
passed with zero actionable findings, and the PR/Issue were closed promptly.
The cold hosted build took about38 minutes; the independent CI-cache PR #39
merged before #11. CI40717707611 actually restored its1.94GB cache and ran the
full gate in about144 seconds. This one run proves restoration, not a general
benchmark. #11's exact gate and fresh whole-candidate R2 review passed; PR #40
merged and #11 closed. Collect terminal review/CI results promptly instead of
letting completed work wait through the next implementation phase.
The sole deferred host acceptance is #12. Codex, Hermes and Pi have genuine
model evidence; controlled fixtures are still distinguished from authenticated runs.

## MVP-003 completed acceptance

The unchanged [storage contract](../benchmarks/storage-contract.md),
[specification](../spec/issues/MVP-003.md) and
[evidence matrix](../benchmarks/storage-evidence-matrix.md) define acceptance.
The [decision record](../benchmarks/storage-decision.md) and immutable archives
retain exact commands, identities, original failures and scope limits.

- [x] Freeze both allowed candidates, licenses, exact source pins, manifest,
  oracle and thresholds. Helix fails three retained full-data low-memory recovery
  OOM runs; only the specified SurrealKV 1.0.0/LanceDB 0.40.0 fallback is evaluated.
- [x] Import and verify 50,000,002,783 unique UTF-8 bytes, 11,428,831 originals,
  1,000,000 real 1536-dimensional vectors and 100,000 deterministic changes.
  Historical verification has 5,163 assertions at its frozen commit point.
- [x] Verify complete lexical/vector coverage, 64 full scoped queries and 1,195
  authority-checked candidates; 32 ANN references cover all million vectors,
  with mean recall@20 0.9125. Freeze 3,840 distributed mixed queries and exclude
  their IDs from mutation.
- [x] Pass both 1,800-second/100-client file-cache-cold profiles, write burst and
  overload. Low RSS P99/max 458,305,536/493,187,072 B; high
  709,939,200/763,740,160 B. Their original native identities remain explicit.
- [x] Verify full backlog drain, high-to-low reopen and direct-low interrupted
  build recovery within the original deadlines. Production reload remains #8/#24.
- [x] Verify immutable history, permissions, real corrections/rescopes/retractions
  and restored bodies/vectors: 16 full-corpus candidates, 64 revisions, 755 native
  commands. Retain native crash, atomicity, derived-corruption, authority/WAL/VLog
  corruption, real kernel ENOSPC and configuration fixtures separately.
- [x] Reclaim full obsolete versions and inactive/partial generations through
  public operations; before/after witnesses preserve history, receipts and query
  candidate sets. Preserve filesystem versus inode-allocation distinctions.
- [x] Repair shared cache ownership and single baseline/delta builder admission;
  keep their causal regressions and failed diagnostics. Bind generation identity
  to the original import manifest and check reserve before legacy binding writes.
  Source 3b3994a passes the exact-HEAD root gate and independent R3 review.
- [x] Bind the existing full database with 139 native commands and 67 identical
  before/after witnesses, preserving state/deadlines without reimport.
- [x] Pass the complete 3,840-second/100-client concurrent rebuild on source
  3b3994a/native 860c32fa: 108,641 completed requests, zero operation errors,
  82,587 distinct seed/workload commits and768 corpus corrections. Both search
  types overlap the full11,428,831-text/1,000,000-vector build. RSS P99/max
  509,325,312/553,222,144 B; no OOM. All latency/throughput/content gates pass.
  108,672 is the planned count, not the executed count.
- [x] Verify completed-run sampled disk bounds: 371 samples, total peak
  137,661,698,048 B and minimum free 397,265,436,672 B; no category cap violation.
  Ten-second inode-allocation samples are not an instantaneous quota or exclusive
  Btrfs extent measurement. Completed reuse, exact process/unit exits and scratch
  removal pass. Retain both earlier full concurrent OOM failures and unknown
  outcomes unchanged.
- [x] Finish six already-prepared phases: all acknowledgements, pre-switch
  witnesses, eight original-vector replays, generation5 catch-up, activation and
  post-switch witnesses. 323 acknowledgement batches verify82,587 receipts; all
  514 follow-up commands pass. Active5 and both watermarks equal392298; immutable
  history/current bodies, indexed receipts and incompatible-bundle refusals pass.
- [x] Archive the full run, manifest binding, follow-ups, frozen source, commands,
  hashes, resource samples and prior gate/review receipts. All2,116 archive
  members pass hash/readback verification; compressed archive size22,486,670B.
- [x] Reconcile the complete crash/resource/config matrix against immutable
  receipts. Distinguish experiment recovery from product daemon/worker behavior;
  do not rerun unchanged checks without a concrete missing acceptance case.
- [x] Publish the sole-backend ADR and unchanged measured operating envelope.
- [x] Final exact-HEAD gate and independent whole-candidate review PASS at
  `8baaccc`; Linux CI40437740462 passed, PR #31 merged as `13065fc`, and #3
  closed completed. Product Storage and all later requirements stay below.

## MVP-004 completed acceptance

- [x] Implement the pinned authority engine and atomic revision/head/receipt/outbox
  transaction; preserve original evidence and append-only revision history.
- [x] Enforce durable idempotency, optimistic revision checks and bounded requests.
- [x] Define and guard storage format/schema; refuse unsupported formats safely.
- [x] Verify before/during/after commit crashes and whole-batch restart recovery.
- [x] Implement checksummed native checkpoints and restore into a fresh directory;
  verify content hashes/revision identity and reject invalid backups.
- [x] Record storage layout, migration policy, dependency/runtime no-SQLite audit,
  focused results, canonical gate, independent review, CI, merge and Issue closure.
  Candidate `5654abf` passes the complete gate and independent R2 review (0 findings),
  including the deterministic cancelled-commit/checkpoint fix. CI40446328008 passed;
  PR #32 merged as `95ff8f5` and #4 closed completed.

## MVP-005 completed acceptance

- [x] Define bounded source, actor, provenance, scope, conditions, evidence-span,
  memory-kind, validity, adoption and review schemas on the real Storage.
- [x] Separate untrusted payloads from verified server ingress; reject forged
  authority fields and keep worker messages outside trusted human adoption.
- [x] Enforce source applicability and project/version/session boundaries;
  preserve global taste alongside local exceptions and distinguish technical facts.
- [x] Bind review to the exact semantic content hash; retain old revisions,
  drop inherited approval on edits, and preserve durable retry/conflict behavior.
- [x] Test explicit trusted decisions under one-time policy, tentative statements,
  manual candidates and delegated active conclusions without human relabeling.
- [x] Publish schema/permission rules and misleading-input fixtures; complete
  focused tests, exact-HEAD gate, independent review, CI, merge and Issue closure.
  Candidate `664e49c` passes 10 native domain fixtures, the complete canonical gate
  and independent R1 review (0 findings). CI40450661442 passed; PR #33 merged as
  `9b9f483` and #5 closed completed. Real host authentication remains #11–#15.

## MVP-006 completed acceptance

- [x] Add bounded native revision/as-of reads and immutable commit-time metadata;
  keep source/reality time separate from when the system committed a decision.
- [x] Persist a scope/adoption index in the same authority batch, with fixed-point
  state/history pagination, bound cursors, byte/scan limits and no event replay.
- [x] Preserve pending, rejected, active, superseded and retired history; later
  corrections or backdated validity must not rewrite an earlier known-state view.
- [x] Store actual prepared/returned output bytes and hashes, selected revisions,
  source refs, invocation binding, read/validation points, config/index/storage
  identities, coverage/truncation and explicit delivery phases in RecallReceipt.
- [x] Recheck current read permissions for historical results without changing
  history; keep current and historical retrieval modes distinct and honest.
- [x] Verify temporal/pagination/replay/corruption/restart fixtures on real Storage,
  then complete docs, exact-HEAD gate, independent review, CI, merge and closure.
  Candidate `e98d4cb` passes 17 Domain and 17 Storage fixtures, the canonical gate
  and independent whole-candidate R1 review (0 findings). CI40454932598 passed;
  PR #34 merged as `42035bd` and #6 closed completed. Actual transport is #8;
  real indexes and host binding remain their dependent Issues.

## MVP-007 completed acceptance

- [x] Define source identity, raw payload, normalized events and derived-summary
  references with session/entry/parent/branch/fork cutoff and visibility.
- [x] Archive exact original bytes before derived work, with bounded chunks and
  durable atomic event/checkpoint publication on the formal Storage.
- [x] Preserve distinct identical-text events, deduplicate stable replay, reject
  conflicting identity reuse, and link deltas/final without final duplication.
- [x] Handle incremental/offline reconcile, incomplete tails, file rotation and
  truncation; expose missing, pending and unavailable coverage without guessing.
- [x] Keep compaction originals and branch inheritance cutoffs; verify late/out-of-
  order events, repeated resume/fork/compact and crash recovery with real fixtures.
- [x] Provide the reusable reconcile operation and executable component command,
  document its production CLI/IPC seam in #8 and actual host parsers in #12–#15.
- [x] Pass focused capture/domain/storage and four capture SIGKILL points;
  verify the actual command's JSON, exits, reopen, backfill and FIFO refusal.
- [x] Fix independent R1's accepted-frame/checkpoint-anchor rewrite race; retain
  causal RED/GREEN, bounded boundary regressions and release-command readback.
- [x] Sweep the saved-cursor sibling: preserve validated anchors on resume and
  verify both real reconcile boundaries and append-only control with ordinary
  temporary-file fixtures. R2 interruption remains no final review verdict.
- [x] Candidate `41a984d` passes its complete 23.181-second gate and independent
  R3 source review (0 findings). CI40506461591 passed; PR #35 merged as
  `960320a`, and #7 closed completed.
  [The protocol](../capture.md) records coverage and known uncollectable items.

## MVP-008 completed acceptance

- [x] Implement private Linux Unix socket ownership/modes, peer UID validation,
  version/capability/size handshake and bounded requests with stable errors.
- [x] Provide thin CLI daemon start/status/stop/doctor and bounded explicit
  DAEMON_UNAVAILABLE behavior, with no TCP or MCP listener.
- [x] Persist accepted jobs, immutable configuration plans, leases, bounded retry
  and cancellation state. Real SIGKILL/restart preserves all256 original/event
  receipts and no-op replay; queue/cancel/pause/overload and graceful restart pass.
  Durable recovery fixtures retain exhausted attempts and the original deadline.
- [x] Wire validate/reload/status/effective config and watcher to one transactional
  generation pipeline. Invalid-repeat/FIFO/rename/profile/large snapshot/pending
  restore pass; failed durable publication keeps active/pending/history unchanged.
  Validate/reload/startup share the original base paths when an override is removed.
- [x] Expose real memory/history/state/diff/RecallReceipt via IPC/CLI with current
  read permissions. Cursor/range parity, retirement/byte limits, revocation across
  restart and stdout delivery ACK pass; `/dev/full` does not mark delivery.
- [x] Verify another kernel UID denial with a working accessible control, no
  daemon-owned TCP listener, oversized/version-incompatible/busy refusal.
- [x] Audit disk use with dua; remove owned obsolete outputs, checksum-migrate
  target/.spike-work to the SSD mirror and verify all42 original shard hashes.
- [x] Complete installed release executable/API parity through the first canonical
  gate at `71090cf`; repeat for the repaired final candidate below.
- [x] Repair the four R1 review classes: collect mutation/scheduler owners on every
  shutdown path, activate requested paths on explicit restart, check live capacity
  at claim, and reject success after the last physical batch crosses its deadline.
  Causal RED/GREEN receipts and bounded lifecycle/restart regressions are retained.
- [x] Candidate `7552d97` passes its complete installed gate in78.23s:88 Rust
  tests,8 Python tests and9 installed daemon cases, including SIGTERM/SIGINT.
- [x] Independent whole-candidate R2 PASS,0 findings; CI40537161260 passed.
  PR #36 merged as `a3d278d`, same candidate tree, and #8 closed completed.

## MVP-009 completed acceptance

- [x] Reuse configured independent text/embedding/reranker routes; validate all
  outputs, bounded request/batch/response sizes, rate limits and explicit errors.
- [x] Add production CLI/IPC model jobs to the existing durable scheduler, pin
  accepted generations, keep provider clocks separate from queue/CLI clocks,
  support cancellation and never replay ambiguous interrupted external calls.
- [x] Cover success/malformed/slow/disconnect for all three endpoint contracts;
  virtual1699/1700 boundaries, sequential stages, cancellation and endpoint reload.
  Queue-clock and cancellation-trace defects have causal RED/GREEN receipts.
  Three near512KiB responses expose and repair aggregate archive overhead;
  the same requests now survive job reads and daemon restart.
- [x] Actual GB10 production-daemon compatibility passed at candidate `69853f1`:
  text returned OK, embedding4096 dimensions, reranker2 finite raw scores.
  The exact release0596d114 and routes are retained; this is not model quality.
- [x] R1 review exposed workflow renewal during config-restore admission. Causal
  executor RED/GREEN covers before/after expiry and already-expired execution;
  the original durable start/budget survives, and expired work sends no request.
  Provider admission also rechecks expired queue/workflow clocks before dispatch.
- [x] Repaired source `986a027` passes its82.535s canonical gate:98 Rust tests,
  8 Python tests and15 installed daemon cases. Whole-candidate R2 review passes
  with0 actionable findings. Actual GB10 text/embedding4096/reranker pass on the
  exact release6b6cc71; prior release receipts retain their own identities.
- [x] Historical release0596d114 passed the nohup production-daemon1605.029s
  success and1700s provider timeout, one physical send each; all owned processes
  ended and scratch was removed. This predates the R1 workflow repair.
- [x] Repaired release6b6cc71 passes its own real-wall run in1702.594s:1605.030s
  success and1700.001s timeout, one physical send each. Original job/workflow
  start and2010000ms budget match; owned processes and scratch are gone.
- [x] Archive148 original receipts/logs/reports (228200B), verify every hash,
  and document examples, exact identities and limits in
  [the acceptance report](../providers-acceptance.md).
- [x] Final candidate `6c23e1a` passes its 63.238-second canonical gate and
  independent R3 review with 0 findings. CI40560732248 passed; PR #37 merged
  as `a09d9d6`, and #9 closed completed. Exact gate and review are published in
  [the final PR receipt](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/37#issuecomment-6450384881).

## MVP-010 completed acceptance

All five independent R1 findings are repaired with causal regressions. The final
candidate `e27dc53` passes its exact-HEAD gate, fresh R2 review and CI. Its21 public
retrieval fixtures and five native index controls support the published acceptance;
PR #38 merged as `d566101` and #10 is completed. The historical gate at `987d369`
does not attest those repairs.

- [x] Implement real on-disk ICU keyword search and exact receipt replay/reopen.
- [x] Implement actual vector/embedding and reranker paths, model/dimension
  generation identity and explicit keyword fallback when models are offline.
- [x] Return applicable ancestor rules separately, preserve live scope grants,
  and test UTF-8 original ranges and truthful character-budget truncation.
- [x] Bound configuration, status permissions, source-span/output budgets and
  reranker documents; verify public IPC capability declarations.
- [x] Validate retired/corrected/current-validity and permission races at final
  output publication, including stale physical indexes and daemon restart.
- [x] Verify mixed Chinese/English, code identifiers, versions and conflicting
  global/local rules against a fixed retrieval quality baseline.
- [x] Persist separate contiguous lexical/vector prefixes, explicit skipped or
  superseded coverage, failed model-call diagnostics and crash-safe replay.
- [x] Use incremental native index updates and one bounded shared cache owner;
  prove queries continue while indexing waits and budget changes drain owners.
- [x] Preserve old-generation reads until safe new-generation activation and
  bind receipts to the actual model/index identity; reject incompatible state.
- [x] Keep the original workflow budget across every model stage and validate
  immutable sync targets; expose ongoing progress and coverage limits honestly.
- [x] Cover progressive reads of retained capture originals as required, without
  widening grants or pretending Memory-only indexes cover all capture content.
- [x] R1: Recheck live sync authority at every record read, provider admission,
  progress publication and activation; test a held embedding across grant shrink.
- [x] R2: Preserve the owner-wide permission required by archived index metadata
  across receipt show/replay and job show; retain narrow receipt access.
- [x] R3: Install both protoc and its standard definitions in CI and document them.
  Repaired-candidate hosted CI40581193846 passed.
- [x] R4: Persist zero/overflow cosine-vector failure diagnostics and the original
  prefix; verify identical diagnostic readback after restart.
- [x] R5: Admit a legal maximum-size wrapped Memory in the internal rule scan;
  retain public byte limits and bounded, honest search output.
- [x] Publish search/show documentation, quality and withdrawal fixtures, focused
  results, final exact-HEAD gate/review, CI, merge and Issue closure. Then #11–#28.

## MVP-011 completed acceptance

- [x] Versioned bounded JSONL envelopes, request/sequence correlation, capabilities,
  structured externally constructible errors, cancellation and terminal results.
- [x] Immutable runtime invocation binding before work; concurrent identities and
  missing/ambiguous/session-only/turn-specific capability refusal tests.
- [x] ContextSource with captured lineage/fork cutoffs, explicit gaps, authorized
  handles and current live read permissions; bounded workspace reads and hashes.
- [x] AgentRunner input/events/result and read-only tool policy; pinned generation,
  deadlines and shared start/depth/read/output budgets; immediate child refusal
  when no execution slot is available, including simultaneous parent delegates.
- [x] Out-of-crate adapter contract tests across all16 Caller/Runner combinations,
  including source failures, protocol errors and permission boundary failures.
- [x] Freeze at least 60 sourced reference intent tasks in #11 before any #16
  research-prompt tuning, with oracles, critical cases, at least10 confusing intent
  pairs, counting rules, fixed reference profile and commit/hash verification.
  Freeze commit `7356d17f0a373ade3520e6e1a1249fc52e17ba8d`, manifest SHA-256
  `6b6dffd7882dc703e393686d327f8aaae6becad1f5566e761b8cae8f4fad6ac7`.
  The gate pins this original baseline and refuses coordinated resealing.
- [x] R1 finding 1: retain the earlier Runner timeout after both Runner/Workflow
  deadlines expire, preserving cancellation and poisoned-state rejection.
- [x] R1 finding 2: preserve v1 and freeze a separate S04 permission-denial erratum,
  retaining the real revocation barrier, all60 cases and critical scoring.
  Erratum manifest `09bbd47c0080af5b9982438f6e75a1af40c8d57e7eb394d36c93767dab82db16`.
  Erratum freeze commit `f0dcef99bdc6aaae9635aa77054df525b688f5aa`.
- [x] Publish protocol/trait/binding/permission documentation and evidence, pass
  exact-HEAD gate and independent review, then merge and close #11. Candidate
  `639e991` passed146 Rust,17 Python and36 installed daemon cases in140.200s;
  R2 whole-candidate review passed with0 actionable findings. CI40717707611
  passed; PR #40 merged as `19efca1`. Full originals are published in the PR.
  The four real
  host integrations remain #12–#15; full quality/combination acceptance remains #27.

## MVP-012 draft PR #41 acceptance and remaining work

- [x] Verify the installed Claude2.1.311 executable against its official manifest;
  validate a native plugin and execute a non-model native metadata command with
  isolated config, unchanged user files, no other host CLI and no MCP server.
  The native TUI also executed that local command in a controlling PTY and exited
  normally, without model requests. This does not establish model acceptance.
- [x] Add the daemon-independent bounded CLI version probe and native transcript
  import through the existing durable capture cursor. The first slice preserves
  root-message parent links, visible text/tool results and partial-tail recovery;
  private thinking is excluded and a user role remains unverified authority.
  Focused regression:77 passed/5 existing ignored; all-target Clippy passed.
  Native child/fork/compaction coverage and live caller registration remain below.
- [x] Implement the smallest native plugin and Rust bridge for actual caller
  identity, parent/child registration, per-call turn/fence and immutable binding.
  Re-read identity after resume/clear; unknown child identity must refuse.
  The private root registration/binding bridge now passes durable retry/restart,
  identity replacement, missing-tip, unknown-field and live read-root withdrawal
  regressions; all-target Clippy passed. Actual native hooks now pass startup and
  resume, fork and native child binding plus13 durable backfill jobs against local
  synthetic SSE. The child registry preserves parent identity and rejects
  unregistered identities, changed parents and mismatched native source frames.
  Re-registration preserves call identity; a delayed transcript flush is retried
  within the original bound. Native sync waits for its persisted target event
  within the original job deadline. Native lifecycle reasons are retained;
  fork-parent session IDs are not exposed by the supported hook and remain
  unknown. Root tokens cannot claim child identity.
- [x] Capture original prompts, visible outputs and tool results; normalize native
  transcripts with bounded resume/backfill, partial-tail/gap handling, exact
  parent/fork/compaction lineage and no private-thinking extraction or false approval.
  Capture and binding now pass7 regressions and all-target Clippy,
  replaying the actual2.1.311 transcript. Attachments retain rendered visible
  text when present; native attachments without rendered bodies retain identity
  and an explicit omission marker. The fixture preserves that native absence.
  Summary flags remain recorded as session information. Missing original
  ancestry stays explicitly pending. Ordinary native children retain their own
  transcript ancestry and their registered runtime parent separately. Native
  fork replay retains copied originals and excludes later parent/sibling events;
  the unexposed fork-parent ID remains an explicit coverage limit.
- [ ] Implement a standalone Claude Runner using existing lawful CLI auth,
  structured terminal events plus exit status, bounded output, cancellation and
  original deadlines. Disable built-in/unrelated tools and enforce shared Rust
  read capabilities; verify denied writes, network and out-of-scope reads.
  The native process/read-bridge phase is implemented:23 focused tests and
  all-target Clippy pass. Native2.1.311 loads the actual plugin and completes
  list/read/final-output through real CapturedContext under a local SSE fixture;
  initial model input contains no original. Replayed native fixtures cover
  authentication, retries, tool pairing and incomplete/unsafe output. Native
  Bash/Read/WebFetch/ToolSearch denials, bounded output, original deadlines and
  process-group cancellation have separate evidence. This phase does not prove
  authenticated model acceptance or live Caller identity. Fixture provenance and
  reproduction are in `tests/fixtures/claude/2.1.311/README.md`.
- [x] Provide install/uninstall/rollback that preserves unrelated hooks and
  configuration; expose actual version, capability and coverage in doctor.
  The owned session plugin uses explicit native `--plugin-dir` loading. A new
  directory allows upgrade/rollback without overwriting the previous plugin.
  Integrity/extra-file/symlink guards and preserved native settings pass the CLI
  test; actual2.1.311 validates the generated plugin, captures a turn through its
  unmodified bridge, verifies doctor and uninstalls successfully. Runtime model
  authentication and loaded-session self-test are explicitly not asserted.
  Actual TUI type generation is supported: owned files remain hash-verified,
  generated type/config files and user edits within them are preserved on removal.
- [ ] Prove real TUI and Runner behavior with the other three CLIs absent:
  concurrent sessions, resume, compact, interrupted backfill, tool results,
  cancellation and denied operations, with traceable inputs/final output.
  Controlled local fixtures do not substitute for authenticated model acceptance.
  The unmodified installed plugin now captures a real controlling-PTY turn with
  native input/output UUIDs and cursor hashes, then passes doctor/uninstall.
  Permission metadata, duration events and nonpersistent local-command UUIDs
  have causal native evidence and regressions. A fixture-tool execution failure
  remains unclassified; richer diagnostics were added before the next passing run.
  Subsequent native checks pass concurrent sessions, TUI resume, manual compact
  and a turn after compact, retaining input/output UUIDs and original ancestry.
  A real daemon restart during an unfinished backfill preserves its deadline;
  the same job succeeds once the original arrives. Cancellation remains terminal.
  Authenticated model acceptance still needs an available lawful Claude login or
  provider configuration; the existing request for that input remains pending.
- [ ] Retain sanitized native fixtures and failures, official API/version evidence,
  reproduction commands and limitations; pass exact-candidate gate, independent
  review and CI, then merge and close #12. Continue every queue entry below.
  Candidate `0aede7c` passed the full local gate and exact-candidate native Caller
  and Runner protocol checks; draft PR #41 is published. Independent review found
  three defects that must pass new regressions, a fresh gate and re-review:
  - [x] Match the native read-tool schema to the shared 16 KiB reader limit.
    The actual native schema assertion fails before the fix and passes after;
    bridge tests accept 16,384 bytes and reject 16,385 bytes.
  - [x] Make uninstall recoverable after partial failure and preserve replacements.
    Permission-failure retry, detached-tree edits/replacements, resumed cleanup
    and preserved native configuration pass four unit and two real CLI tests.
  - [x] Bound Runner/probe reap waits while retaining cleanup ownership.
    The pending-reap regression fails with an unbounded wait and passes with
    a non-renewable one-second grace. Child/workspace/lease ownership survives
    caller drop; 17 focused tests and all-target Clippy pass.
  - [x] Diagnose and repair fixture startup before the fresh candidate gate.
    Gate2 at `bfc301b` failed before cancellation at executor startup. A later
    native spawn diagnostic reproduced `ETXTBSY` (OS26); script creation now
    occurs in an isolated writer process. A distinct procfs `ESRCH` observation
    is treated as an exited process. All33 focused cases, Clippy and20 parallel
    rounds pass; both earlier failures remain retained.
  - [x] R2: Reject changed native workspaces before binding root or child calls.
    The production JavaScript hook's child and grandchild regression fails on the
    old implementation. The repaired hook keeps the immutable session workspace;
    a cwd change requires a new native session. Root/child/grandchild and fresh
    session controls run in the shared gate with Node.js. Candidate `62ef371`
    passed its full gate, native checks and CI40776089474, but R2 found this
    binding defect; those passing checks do not approve the repair candidate.

Candidate `5424ead` passed the full159.958-second gate, fresh native Caller/Runner
checks, independent R3 review (zero actionable findings) and CI40778944541. The
[full review](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/41#issuecomment-6482322686)
records all four repaired findings. Its clean SSD checkout was removed after the
remote SHA was verified; branch and draft PR #41 retain the source. This section
records that draft implementation, which is not yet merged into main. Real Claude
authentication is the outstanding external prerequisite; #12 stays open.

The four original TUI onboarding probes remain setup failures. A distinct probe
used a controlling PTY and task-only trusted workspace configuration, ran the
local native command through the actual TUI, and exited successfully. User files
were unchanged. Real model/compact/cancellation acceptance is still required.

Host preparation: Claude Code2.1.311, Codex0.164.0, Hermes0.22.5+1914 and Pi0.78.0
are executable. Claude's broken link was repaired through mise onto SSD; the
native digest matches the official manifest. Non-billable auth status reports
unauthenticated. Its startup config migration was restored byte-for-byte; future
startup may migrate again. #12 still needs real host/model acceptance. PATH/version
checks do not prove host protocol capabilities or an authenticated Runner.

## MVP-013 completed acceptance

- [x] Pin native Codex0.164.0 schemas, hook fields and tool policy to the installed
  executable and official tagged sources. The native executable SHA-256 is
  `b93f6811d3f653f0fb83be4050d857fb9abbb111dfa2ce160563327daff7f306`.
- [x] Capture bounded native ordinal chains and original public messages/tools,
  preserve compaction originals and fork cutoffs, suppress duplicate replay and
  resume interrupted backfill. Missing history stays observable. Controlled
  native fixtures include a separate-process resume after fork; private reasoning
  and binary bodies remain outside explicit `visible_text` coverage.
- [x] Bind registered root session/turn/call/workspace to an immutable call-ordinal
  fence before tool execution. Reject ambiguous, explicit child or unknown native
  identity; never infer a child from a parent session. Cover concurrent roots,
  permission changes, restart, bounded catch-up and replay. Daemon registration
  and capture use the existing durable scheduler. The shared test-only empty
  readiness-marker race was fixed in `8aec4ac` without changing product timeouts.
- [x] Implement the standalone native app-server Runner with four scoped context
  tools, bounded frames/output, original deadlines, structured final/exit checks
  and retained process-group/lease cleanup. Fourteen ordinary Codex tests include
  19 injected failure scenarios; two explicit native tests are ignored by default.
  Capability negotiation advertises the actual four context operations.
- [x] Provide opt-in single-file install/undo and free version/capability doctor.
  Actual hooks bind outside the native sandbox and prepare a private per-call
  result for its offline reader. No credentials enter that file. Concurrent
  calls share no current-context file; installation conflicts preserve user data.
  The launcher explicitly exposes `functions` directly because nested Code Mode
  calls lack a provable rollout identity. No native configuration file is edited.
- [x] Verify actual authenticated Runner and two simultaneous authenticated TUIs,
  with other agent CLIs absent from PATH. Both TUIs have controlling terminals,
  distinct session/call/fence identities, isolated synthetic context and zero exit.
  Controlled native tests separately force denied writes, networking, outside
  reads, patch/MCP tools and unissued context handles. They prove the actual native
  tool boundary, while authenticated runs prove configured-model operation.
  [Sanitized acceptance](../adapters/codex-0.164.0/README.md) records exact binary,
  receipt and source-base hashes plus reproduction steps. Failed probes remain
  preserved. The successful TUI fixture allocated about4.9MiB, measured without
  following symlinks, and was removed after all consumers ended.
- [x] Run the canonical full gate on final clean candidate `329bba1`, then obtain
  independent full-range review. Gate3 passes165 Rust/17 Python tests plus40
  installed-daemon cases; R1 review passes with zero actionable findings.
  Historical gate1 timing failures remain unclassified. Gate2's private-TMPDIR
  UID fixture error has a separate causal RED/GREEN repair, preserving all checks.
- [x] [Hosted CI40801384231](https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/40801384231)
  passes at `329bba1`; PR #42 merged as `d49be08`, and #13 closed completed.
  Source worktree removed after all consumers ended; shared SSD target retained.

## MVP-014 completed acceptance

- [x] Qualify the installed Hermes version against official plugin hooks,
  canonical session/export and stream-json interfaces. Record mode/version limits
  and actual capabilities; keep doctor free of model calls.
- [x] Parse one session per native JSONL export, retaining stable message UIDs,
  visible text/tool records, inactive compaction originals, parent/child lineage
  and interrupted-round backfill. Never tail obsolete session JSONL or invent
  human-input answers absent from native telemetry. Size guards, unsupported
  records, source changes and export failures must remain observable.
- [x] Bind native session/task/turn/call identity and the owning profile before
  tool execution; persist an immutable fence, preserve retry identity, enforce
  current grants and prove simultaneous sessions/profiles cannot cross contexts.
- [x] Ship the minimal native plugin and Rust bridge, opt-in install/undo and
  durable background capture. Verify hooks across real CLI/TUI and interruption,
  rather than assuming gateway-only or successful-turn callbacks cover all work.
- [x] Implement independent native plugin CLI Runner with profile selection,
  four scoped context tools, final-result plus exit-status checks, bounded output,
  original deadlines and process-group cancellation/cleanup. Disable unrelated
  native/MCP tools and verify writes, network and outside reads are denied.
- [x] Run real authenticated CLI/TUI Caller and Runner with the other three
  CLIs absent; test at least two profiles, pre-compaction originals, native child
  sources and interrupted recovery. Retain actual export fixtures, source/binary
  hashes and sanitized receipts; distinguish controlled fixtures from model runs.
- [x] Publish support/install/recovery documentation; pass final canonical gate,
  independent full-candidate review and hosted CI. Merge and close #14 with
  evidence, remove its owned scratch/worktree, then proceed to #15.

One source writer works in the SSD mirror and reuses the existing shared target.
#12 is deferred under the explicit temporary host substitution; #15 is complete.
#16 is the sole feature writer and reuses the shared SSD target.

Completed #14 implementation evidence:

- `d0ceccb`: bounded, free native version doctor; `e4b949d`: canonical export
  decoder and durable capture; `541c0e1`: immutable profile-scoped Caller fences.
  Four decoder and six Hermes tests pass, including repeated compaction, retries,
  concurrent homes and child provenance. Export fixtures use native SessionDB/CLI
  with synthetic content; they do not claim authenticated model acceptance.
- The private daemon bridge now obtains native exports, binds an immediate call,
  and queues normalized background history through the existing capture scheduler.
  Its end-to-end fixture, the preceding ten tests and all-target Clippy pass.
  Immediate and background capture share the ingress identity to prevent false
  event conflicts. One earlier IPC timeout remains unclassified; a diagnostic run
  passed at 346/41/53 ms for first bind/retry/sync without changing deadlines.
- Native plugin/install/undo now pass focused tests. Actual Hermes loader/hooks
  and daemon capture pass in two isolated profiles (`in_process` and `host`),
  including interrupted backfill; the synthetic fixture used962,560 bytes and
  was removed. [Support and recovery](../adapters/hermes-0.22.5/README.md) retain
  scope limits and the repaired native-launcher fixture failure.
- The independent native plugin CLI Runner passes11 focused Hermes tests and
  two authenticated profiles using existing native auth. Each model run calls all
  four scoped context tools;229,376bytes/27files of scratch were cleaned. Native
  Gateway CLI detachment and version-label fallback required separate fixes;
  retained failures are not relabelled as acceptance. One broader Codex concurrent
  Caller test returned HistoryGap; its unchanged isolated selector passed0.168s,
  leaving the original broad failure unclassified for final-gate follow-up.
- Actual oneshot CLI Caller passes with an immutable cursor3/profile/session
  binding. Two simultaneous interactive TUIs also pass in separate `in_process`
  and `host` profiles, with distinct bindings, final answers, zero exits and two
  completed capture jobs. The successful TUI harness took71.103s and removed its
  23,113,728-byte fixture after all consumers exited. Two earlier `-q` startup
  probes and one scripted-exit failure remain separately recorded.
- Eight actual native hook denials, a real model's unissued-context request and
  cancellation after a real context-tool request pass. The native control harness
  took38.343s and removed163,840bytes of scratch. The final product source remains
  `2786c7a`; the new explicit authenticated regression selectors are opt-in.
- Candidate `ada3e9e` passed the final83.276-second canonical gate, independent
  whole-candidate R1 review with0 findings and CI40827971067. PR #43 merged as
  `24eda5a` with the reviewed tree; #14 is closed and its checkout removed.
  [Original gate/review evidence](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/43#issuecomment-6489449325)
  retains the earlier gate failure. The Codex identity fixture now seeds history
  before concurrent binding; this removes cold-capture timing from that fixture.
  Product deadlines are unchanged; the earlier runtime cause remains unproven.

## MVP-015 completed acceptance

- [x] Qualify native Pi1.4.0 and preserve the existing default installation.
- [x] Capture native trees, fork cutoffs, original text, edits, compaction and
  interrupted/replayed tails with explicit gaps and without private thinking.
- [x] Bind actual runtime/session/workspace/leaf/tool identity and enforce current
  grants, immutable retry fences, concurrent isolation and nested-call refusal.
- [x] Install/remove the opt-in extension recoverably, preserving unrelated files.
- [x] Execute the standalone RPC Runner with verified four-tool inventory,
  native settlement, zero exit, original deadlines and process-group cleanup.
- [x] Pass real localrouter `mp-cpi/grok-4.7` Runner roundtrip, denial and cancel;
  six RPC bindings/19 capture jobs and four foreground-TUI bindings/11 jobs,
  including native model compaction, fork, reload, resume and interruption.
- [x] Preserve controlled hostile-tool/protocol controls and earlier failures.
  The original OAuth401 and small-fixture compaction refusal remain recorded;
  the real model fixture uses native keepRecentTokens256 only in its owned profile.
- [x] Source `a11130f` passes canonical gate, independent full R4 review and
  CI40860874178. PR #44 merged as `c43c087` with the reviewed tree; #15 closed.
  User settings stayed unchanged, owned scratch and the completed checkout were
  removed, and shared target/corpus inputs were retained.

[Final native acceptance receipt](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/44#issuecomment-6497475368)
links exact identities and preserves the distinct controlled/native results.

## MVP-016 completed acceptance

- [x] Verify #11's frozen60-task/31-critical/10-intent-pair reference set, original
  commit/hash and separate permission erratum before research prompt changes.
- [x] Persist trusted Consult jobs with durable idempotency, accepted configuration,
  original deadline, terminal receipts and cancellation/restart/crash recovery.
  Current profile/read authority is revalidated before execution and publication.
- [x] Connect the native optional-hint tools and Codex hook to durable Consult,
  preserving runtime identity, empty hint and continuation through show/receipt.
  Claude controlled plugin coverage is retained; its authenticated host acceptance
  remains deferred under the owner's explicit substitute authorization.
- [x] Expose the nine shared research tools with current context/memory/code
  authority, issued references, durable workspace identity and exact source versions.
  Named executors pin accepted routes/native homes; fallback stays explicitly ordered.
- [x] Share token/read/output/start/depth/time/concurrency budgets across retries
  and descendants. Persist lineage separately from the main result. Controlled
  regressions cover a single worker, two simultaneous parent delegates, descendants,
  immediate resource refusal, recursive requests, failed branches and whole-tree cleanup.
- [x] Enforce strict structured conclusions and real source/memory expansion.
  Return bounded found/no_hit/incomplete results, conditions, conflicts and gaps.
  Receipt/show/original expansion preserves authority and historical versus current
  semantics; oversized answers retain their complete immutable detail receipt.
- [x] Qualify actual Codex0.164.0, Hermes4960e41 and Pi1.4.0 default-self empty-hint
  samples plus Pi descendant delegation and Pi-to-Codex at dd6418b. These read the
  actual policy file with its expected SHA256 and public/receipt equality. Extra
  failed searches remain explicit incomplete results. All owned disposable roots
  were removed. The Codex pin is isolated on SSD; native user settings stay unchanged.
- [x] Qualify native long execution after repairing Pi's300-second inner limit.
  Actual Pi1.4.0 with a1605s controlled first-response delay completed1612.327s
  within the original1700s budget. The10s timeout case cleaned up in11.200s.
  All binary identities were unchanged; processes ended and scratch was removed.
  This proves native timeout behavior, not paid-model quality. R1/R2 failures remain.
- [x] Repair queued private greetings in Pi and Hermes using the original run
  deadline after bounded connect/peer checks. Deterministic controls fail on old
  code;49 affected Rust tests,11 Hermes tests, fmt and Clippy pass after repair.
  Actual Pi empty-hint/delegation and Hermes empty-hint samples pass on ec95da5,
  including policy source SHA, receipt equality and complete owned cleanup.
- [x] Archive compact selected [acceptance evidence](../benchmarks/results/mvp016/README.md)
  and correct all current host guides. Retain the model's disallowed gaps_note,
  removed Codex path, Hermes profile setup failure, directory argument/oracle defects
  and historical parent PROTOCOL_INVALID observations beside the successful samples.
- [x] Fix CI104's early native cancellation acknowledgement. A deterministic
  shared-reaper control fails before the repair; all 73 affected Rust tests,
  Clippy and formatting pass after it. Five real Pi protocol cases pass without
  owned process/scratch residue. The leader PID/resources stay reserved until
  the observed native group exits; guarded daemon cleanup is unchanged.
- [x] Candidate `6418c92` passes canonical R4 (196.204s), independent R6 review
  (zero actionable findings) and CI40953882208. PR #45 merged as `bbce316` and
  #16 closed completed. The completed SSD checkout was removed before #17.
  [Published source reviews and exact receipts](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/45#issuecomment-6508345541)
  preserve the earlier failures and each native sample's own source identity.

#16 process correction: finish a verified leaf through publication promptly.
Keep native model schema violations as failures and preserve strict parsing.
Reuse unchanged expensive transport receipts only for the behavior their source
hashes actually cover. #12 alone retains deferred Claude authentication.

## MVP-017 completed acceptance

- [x] Add the first text-profile extraction path through durable jobs, strict
  versioned output validation and source-backed candidate publication. The
  conditional-source end-to-end regression passes with automatic review configured;
  extraction still creates only candidates and duplicate delivery reuses the job.
  Focused job tests, 102 integration tests, Clippy and formatting pass. An initial
  default-parallel run had 18 IPC timeouts; bounded-concurrency isolation and one
  observed unchanged default-parallel run passed. Preserve that failure: its
  historical cause is unknown, and no timeout or durability policy was changed.
- [x] Add asynchronous extraction to existing durable daemon jobs. Persist raw
  input first; model failure must leave sources and recoverable work intact.
- [x] Support configured text profiles and existing authenticated CLI Runners,
  including the single-CLI path without extra text/embedding/reranker API keys.
- [x] Add `extract run PLAN_JSON --idempotency-key ID` and the configured
  `executor:NAME` route, sharing existing native-home admission, model options,
  deadlines and cleanup. Controlled native extraction and forbidden-tool tests
  pass without model profiles. Config, shared Runner and all four adapter suites
  pass; actual authenticated extraction remains below. Two unrelated Codex
  privacy/restart fixtures now await durable async prefix capture rather than
  assuming cold storage work fits the two-second binding catch-up window.
- [x] Version the prompt/output schema. Resolve model source indices to exact
  immutable source spans; preserve scope, conditions, assumptions and generator
  identity. Extraction produces candidates, without claiming human confirmation.
- [x] Persist idempotent progress, merge duplicate candidates with all sources,
  keep contradictory candidates, and mark internal memory-service origins to
  prevent recursively extracting derived discussions.
  Real SIGKILL at durable response and partial candidate publication resumes
  without repeating the model or candidate revision. An interrupted call without
  a saved response fails durably and requires an explicit new job. Preserve
  revised candidate identities, bound source unions without discarding evidence,
  and stop publication on the original workflow deadline. Eighteen job tests,
  three extraction integration tests, Clippy and formatting pass; retained RED
  receipts distinguish real failures from the corrected test harness/selector.
- [x] Cover conditional, negated, quoted and temporary statements, malformed or
  forged sources, duplicate delivery, partial publication/restart, unavailable
  models and later retry. Verify the existing index pause/resume/rebuild and
  retraction filters with extracted records.
- [x] Run actual single-CLI authenticated extraction on a compact source/answer
  sample; retain failures, source/binary identities and owned cleanup evidence.
  Pi 1.4.0 / mp-cpi grok-4.7 through localhost:48317 produced six candidates
  from five conditional/negative/quoted/temporary/automated source statements.
  No extra model profiles were configured; every candidate retained source
  identity and candidate authority. Original Pi settings stayed unchanged and
  the 3 MiB disposable profile/fixture was removed. This compact sample is not
  the broader quality evaluation owned by #27.
- [x] Add explicit native index rebuild through the existing bounded index jobs;
  verify missing derived files, a fresh generation, quiescent cache ownership,
  original sources retained and obsolete native tables reclaimed. Existing sync
  alone cannot rebuild a missing completed index. Keep full-scale concurrent
  generation/performance acceptance under #24.
  Six index library tests, four extraction integration tests and 21 retrieval
  integration tests pass, including an active-reader refusal and repeated native
  table replacement. Clippy and formatting pass. Compact evidence and the actual
  source/candidate comparison are archived under `docs/benchmarks/results/mvp017`.
- [x] Final canonical `just check` passed on `d55bd8f` / tree `e5e176d`
  in198.68 seconds, including installed release execution. Independent Hermes
  R2 review after the gate passed with zero blocking findings on the same tree.
  CI40967915492 passed; PR #46 merged as `d64051e` and #17 closed completed.
  [Final gate and full review](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/46#issuecomment-6510231207)
  and [CI receipt](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/46#issuecomment-6510404684)
  retain separate final and historical native source identities. The finished
  SSD worktree was removed after all consumers exited; shared target retained.

## MVP-018 completed acceptance

Original task start2026-10-29T22:50:15.286265+00:00; base `d64051e`.

- [x] Configure interviewer/expert/reviewer with one or mixed native executors;
  pin role/model/thinking and finite rounds/questions/starts/token/time budgets.
- [x] Execute independent initial answers, bounded cross-questioning and evidence
  checks using isolated contexts, with no new endpoint/subscription requirement.
- [x] Preserve source events, dependencies, assumptions, strongest opposition and
  unresolved disagreements; apply existing review policy without human relabeling.
- [x] Persist phase progress and usage; test round/budget/user stops and recovery
  without resetting an existing clock or replaying ambiguous native work.
  Controlled native single-CLI discussions, round/start/token limits, forbidden
  tools and real child cancellation pass. Saved-response/partial-publication
  SIGKILL tests preserve original deadlines and usage; ambiguous native work
  fails without replay. Manual/policy/automatic publication retains automated
  provenance and never claims human approval. Clippy and formatting pass.
- [x] Execute actual single-CLI and mixed-Runner samples through authorized
  profiles; archive compact source/candidate mappings and cleanup receipts.
  Pi1.4.0/mp-cpi/grok-4.7 and Pi plus native Codex0.164.0 each produce four
  source-linked hypothesis candidates. Observed output-budget stops retain
  disagreements and unresolved dependencies. R5 single-case PASS is preserved
  inside a failed combined harness; isolated R6 mixed-case PASS includes a real
  Codex initial answer and Pi cross-questioning. Prompt ID ambiguity and duplicate
  dependency admission are repaired without weakening evidence validation.
  See [compact evidence](../benchmarks/results/mvp018/README.md).
- [x] Final clean `196f33e` / tree `98267dd` passed `just check` (192.901s),
  independent whole-range Hermes/Grok review and hosted CI40977248284.
  PR #47 merged as `2da9a2e`; #18 closed completed. Original failed gate and
  native attempts stay archived. SSD worktree removed after exact consumer census,
  including cleanup of its completed reviewer's orphan Python kernel; target retained.

#17 process correction: the initial overlapping review was provisional only.
Dispatch paid final review after the free canonical gate passes; collect terminal
results promptly. New managed admissions bind dirty and untracked source hashes
in addition to HEAD, preventing ambiguous historical source claims.

#28 also owns final remote dependency-index validation: completed dependencies
are historical links, not active blockers. Reconcile the legacy checker's literal
`Blocked by` requirement with current Issue status without deleting dependencies.

## MVP-019 completed acceptance

Original task start 2026-10-30T00:16:35.991085+00:00; base `2da9a2e`.

- [x] Persist review open/investigating/resolved/dismissed independently of memory
  lifecycle and notification acknowledgement, with immutable target/version/history.
- [x] Provide a usable bounded review CLI and trusted operator confirmation path;
  preserve original proposals, exact edited hashes, differences, reasons and sources.
- [x] Prove manual/policy/automatic flows and new-operation configuration reload;
  pending proposals and open reviews must not retire unrelated active decisions.
- [x] Prove human taste priority, local scope exceptions, explicit successors,
  permission rechecks, stale-version refusal, retries and crash recovery.
- [x] Archive compact real CLI examples and policy/state-machine evidence; run the
  canonical gate, independent review, hosted CI, merge and verified closure.
  Candidate `ae086e6` passed its227.27-second canonical gate, including98 installed
  daemon cases. Independent R2 review corrected two R1 report errors on the
  unchanged tree and passed with no actionable findings. CI40983567511 passed;
  PR #48 merged as `4609349` and #19 closed completed. Synthetic PTY/controlled
  extractor evidence is distinct from physical-human or native-model proof.

## MVP-020 completed acceptance

Original task start 2026-10-30T01:15:59.632765+00:00. The restart gap is paused time.
PR #49 merged as `dc2134f`; #20 closed completed on 2026-11-09. Main's tree equals
frozen `a6cebf1`, after the independent #50 prerequisite merged.

- [x] Atomic bounded patches, exact revision/scope/evidence checks, immutable
  originals, live permissions and machine provenance without forged human approval.
- [x] Configured native investigation, policy-controlled candidate/adoption, durable
  response recovery without Runner replay or duplicate revision, and current-query
  filtering with immutable old receipts.
- [x] Real Codex 0.164.0 Runner investigation and scoped candidate revision. The
  report's explicit conflict/index gap requires review; it is not auto-activation
  proof. Failed Pi endpoints and original fixture failures remain archived.
- [x] R2/R3 coverage-class repairs with behavioral RED/GREEN: daemon errors,
  successful incomplete/truncated context, descendant warnings, recovery and
  legacy checkpoints. The CLI shares the bounded 64 KiB patch limit.
- [x] Exact R6 `just check`: 455 Rust passes including installed repeats, 29 explicit
  ignores, 120 daemon passes in each vector, installed lifecycle and UID checks.
  Whole-range R4 passes 53 targeted cases. CI42692585442 passes with a cache hit.
  [Closure and receipts](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/20#issuecomment-6751041658).

R5's installed tests used the exact old main-based release binary despite 120
ordinary passes. Package-only release cleanup/rebuild proved the replacement
before R6. On worktree source changes, clean this package in **both development
and release profiles**, preserving dependencies; verify the effective binary's
hash and required commands. Earlier unrelated wait failures stay unclassified.

## Issue #50 completed gate repair

PR #51 merged as `6319cb5`; #50 closed completed on 2026-11-09. Capture waits use
admitted clocks and one wall/monotonic mapping across queue-to-running. Positive
identity fixtures explicitly backfill; production deadlines, durability and
parallelism remain unchanged. The original observed premature timeout is diagnosed;
the filesystem latency cause is unknown.

Corrected `74f726c` passes its exact gate (103 normal/installed daemon cases),
independent R2 (14 targeted cases) and CI42694200233. Its initial cold CI saved a
cache before the corrected push, avoiding duplicate cold builds. Failed R1 and
clock-transition RED/GREEN remain archived.
[Closure and receipts](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/50#issuecomment-6751005394).
The two finished SSD worktrees were removed after all consumers ended; `dua`
reported 411.55 MiB combined. Shared target/dependency caches remain.

## MVP-021 completed acceptance

PR #52 merged as `94b22af`; #21 closed completed on 2026-11-09. The merge tree
matches frozen `f817c6c` / `4c1c6f3` exactly, and local main is clean.

- [x] Bounded immutable outcome submission/show with verified invocation/scope,
  current permissions, actual receipt membership and separate attributed claims.
- [x] Command wrapping records argv/exit, dirty tracked/untracked workspace and
  artifact hashes; missing artifacts and failed execution remain observable.
- [x] Capture retains lossless paged logs, bounded previews, source coverage and
  complete/partial/unknown status. Legacy status is recovered without inventing
  completeness. No nonzero-exit or recalled-memory causal inference.
- [x] Four focused integrations include real rustc failures, repeated artifacts,
  240,000 text bytes and 537,600 binary bytes, restart/replay and revoked access.
  Controlled Caller/Consult/delivery fixtures are not native authentication.
- [x] Archive original failures and the valid R1 coverage-loss counterexample;
  causal RED/GREEN and a third real compiler case remain byte-verifiable.
- [x] Exact repaired `just check`: 463 Rust passes including installed repetition,
  29 explicit ignores and 124 daemon cases in each vector. Independent R2 passes
  with zero actionable findings and four independent test passes. Hosted
  CI42707538943 passes and restores the existing Cargo cache.
  [Closure and evidence](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/21#issuecomment-6752745239).

The finished 190.91 MiB SSD worktree was removed after its processes ended;
shared dependencies remain. Package-only development/release artifacts were
cleared before switching to #22, preserving dependency caches and source evidence.

## MVP-022 completed investigation and acceptance

Original start 2026-11-09T22:01:41Z (earliest local worktree reflog). Base `94b22af`.

- [x] Validate opt-in trigger policy, named executor, finite shared start/token
  budgets and computed deadlines; preserve old configuration digests and hot reload.
- [x] Persist authorized outcome/maintenance signals atomically with deduplicated
  incident state; retain every event reference and recurrence count across restart.
- [x] Derive explainable priority and expose a usable scoped incident inbox,
  inspection and operator state transitions. Keep investigation state separate
  from memory lifecycle and notification acknowledgement.
- [x] Read immutable outcome and paginated lossless logs through the existing
  context tools; complete auto/manual and partial-source controls pass. The
  scoped ledger, dispatch and context phases are committed through `4893aa9`.
  Grouping/priority configuration passes all 21 config tests, four incident
  integrations and all-target Clippy. These were intermediate focused phases.
- [x] Reuse the configured Editor/Research path for receipt/run/code/log evidence,
  compare memory error, stale conditions, missing recall, misuse, code defects,
  environment failures, changed requirements and insufficient evidence.
- [x] Enforce incident budgets, current permissions and live disabling; recover
  checkpoints without replaying ambiguous Runner work or duplicating patches.
  Eight live-policy/budget/restart controls pass. The actual SIGKILL admission-gap
  RED showed a lost job association after queue expiry; `e67a77f` reconnects that
  job without renewing clocks. Five Editor recovery tests and six incident
  integrations passed with Clippy after the repair.
- [x] Apply only evidence-backed, authorized, exact-scope/version patches;
  reduced coverage, unavailable investigation and manual policy retain review.
- [x] Cover old API, network outage, code bug, missing recall, unresolved causality,
  all maintenance triggers, duplicate events and independent scope/version cases.
- [x] Retain a real command failure through trigger, investigation and handling,
  with model/controlled-fixture boundaries and priority evidence made explicit.
  Native Codex R7 passed on `2f334fa`: actual rustc failure, v2-only correction
  candidate, retained gaps and previous adoption, high-priority review, unchanged
  v1/unrelated memories, successful independent compiler control and idempotent
  replay. Controlled tests cover automatic adoption; no native-auto claim.
  [Acceptance and failed attempts](../benchmarks/incident-acceptance.md) retain
  192 compact evidence files (176,664 bytes; manifest
  `1bd3b9ed0dc698958623af23625784fa2a9f128bfe6c884be49a601128479fd0`).
- [x] Archive compact receipts, document policy/limits, pass exact canonical gate,
  independent review and hosted CI, then merge and verify #22 closure.
  First exact gate on `c17c272` passed; independent R1 review found a pre-budget
  outcome read. A counter-based RED proved it, and `4063f86` repairs the shared
  description/text admission. Six Editor unit tests, nine incident integrations
  and Clippy pass. The 22-file repair archive retains the FAIL report and both
  RED/GREEN receipts. Repaired candidate `79446fd` passed `just check` in325.531s
  (485 Rust executions including installed repetition;133 daemon cases per run),
  [whole-range R2 review](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/53#issuecomment-6754874973)
  with zero actionable findings, and
  [CI42724758445](https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/42724758445).
  [PR #53](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/53) merged as
  `554796b` on2026-11-10; #22 closed completed. Merge tree
  `53413514a194369cfd7b1b3337847b75b458ab03` matches the reviewed candidate.
  Full R2 report SHA-256:
  `131c56f0d49a5e6a533d55667962684b28621aabf70812bba7ad43eea7789ec5`.
  Final release SHA-256:
  `bd4d3ad5b242605b87fa69703af49531db0c05cbff2c807c70170d9de873031b`.
  [Closure evidence](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/22#issuecomment-6754990687)
  was read back. The completed worktree was removed after a zero-consumer census;
  dependency/build cache was retained. No block-reclamation claim from directory removal.

## MVP-023 completed notifier acceptance

Original start 2026-11-10T00:11:56Z; completed 2026-11-10T03:32:52Z.
Local PR #54 merged as `6eb77a1`; stdio PR #55 merged as `37d4d77`, with the exact
reviewed `fc88baf` tree. [Closure](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/23#issuecomment-6758197600)
and the [final archive](../benchmarks/results/mvp023-final/README.md) retain all
command identities, hashes, raw checks and public readbacks.

- [x] Scoped local inbox/list/show/ack, atomic revision outbox and bounded paging.
- [x] Independent executable reference plugin, minimal protocol, updates and
  durable effect/receipt identity; 100 reports merge without losing escalation.
- [x] Finite persistent retry, stable accepted envelopes and destination-specific
  provider IDs/budgets, pre/post-effect SIGKILL and detached-child cleanup.
- [x] Live priority/quiet/digest/timeout, route/credential and read controls;
  successful-generation suppression, explicit duplicate risk and bounded history.
- [x] R1 malformed-state/fifth-claim repairs, R2 native-error/destination recovery
  class repairs and R3 invalid-update marker ordering, all with causal regressions.
- [x] Exact `just check` (407.988s, 535 Rust passes, 155 daemon per run, 34 Python),
  independent R4 PASS (zero findings; 5 Python/2 config/4 unit/22 daemon), exact
  CI42748687256 SUCCESS, guarded merge, completed issue closure and worktree cleanup.

Historical IPC timeout causality remains unknown; current gates pass. Provider
idempotency is declarative, the file inbox is bounded at 2 MiB, and product stress
is #24. Do not promote these focused guarantees into scale or model acceptance.

## MVP-024 production scale and recovery acceptance

Implement against the merged notifier candidate. Keep successor #65 open until the full
production acceptance below passes; #3 spike receipts remain historical evidence.
Use the existing 42 SSD parquet shards and deterministic streaming preparation.
Measure a small import before admitting full storage; retain no second raw JSONL.

- [x] Verify all seven source-transition import cases with the retained seeder,
  including changed inputs, bounded growth, complete replay and partial acknowledgment.
- [ ] Qualify vector maintenance at the real partition split threshold. The
  retained prefix timed out at 62,970 vectors. Verify full coverage and scoped
  queries within the low memory profile before admitting the next input prefix.
- [x] Exercise the workload client against a native daemon on a small fixture.
  In 55 seconds, 100 clients finished 908 requests with 11 expected conflicts.
  The offline export matched all 660 originals (2,703,360 bytes).
- [ ] Publish provider batching after its 31 focused retrieval checks, integrate
  the workload runner and measure the required 1,800-second real-corpus intervals.


The first independent leaf adds backward-compatible target/peak/total configuration
and on-demand process-tree RSS/PSS reporting, including guarded external children.
It truthfully reports current enforcement as absent and retains the budget used
to open storage across reload. Three public behavioral REDs reproduced the missing
contracts. The initial implementation check stopped at a compile error in two
backup-restore constructors; that failed attempt is retained, not counted as GREEN.
The repaired focused run passed 24 config, three unit, two real daemon cases and
all-target Clippy in 40.735 seconds. [Its compact evidence](../benchmarks/results/mvp024-observability/README.md)
binds the final source bytes; the exact canonical gate and independent review
have now passed on `ffc279f`. PR #56 merged as `c059fda` with the identical tree:
`just check` 453.478s, 541 Rust passes including installed repeat, 157 daemon per
run; independent R1 PASS with zero introduced findings; CI42753418883 SUCCESS.
[Final evidence](../benchmarks/results/mvp024-observability-final/README.md) retains
the full report/public readback, gate and CI. The finished worktree was removed
after zero consumers were found; shared target and corpus inputs remain.
Controlled budget-change drain/reopen is a completed leaf. The first real-daemon
regression passed for running/queued job preservation. Two additional REDs exposed
missing busy replies during close/open and failure to retain the active snapshot
when the configuration file was rejected; both now pass. The final focused run
passed 17 budget-related daemon cases, both retrieval-generation controls, nine
scheduler cases, all-target Clippy and the plan check. [Causal evidence](../benchmarks/results/mvp024-storage-reopen/README.md)
retains the failed attempts and their classifications. Candidate e814024 passed
the canonical gate (611 Rust executions/35 ignores) and CI42946605310, but
independent R1 found blocking native initialization and lost first-error
precedence. Both have causal REDs and repaired regressions, including a prior
scheduler-error control. The repaired focused run passes 111 executions/11
intentional library ignores, all-target Clippy and plan validation.
[Review-fix evidence](../benchmarks/results/mvp024-storage-reopen-review-fixes/README.md)
preserves the full published FAIL report and old gate/CI separately. Candidate
622fc8a passed its local canonical gate (613 Rust executions/35 ignores), but
CI42949516550 failed in an unchanged Codex caller bind with HistoryGap. The same
selector passed locally; its remote failure cause remains unclassified.
A final owner-before-accept control exposed another first-error path. The shared
close path now records each collected error immediately; all three orderings,
the budget cases and both retrieval controls pass (30 executions), with Clippy
and plan validation. [Owner-order evidence](../benchmarks/results/mvp024-storage-reopen-owner-order/README.md)
retains this RED/GREEN and both historical gate/CI outcomes. Final candidate
0de2704 passed its exact-source canonical gate (613 Rust executions/35 ignores,
Python 34/Node 7, release and installed UID controls), CI42951891062 and independent
R2 review (zero actionable findings, 30 fresh functional tests). PR #63 merged
as 8e14ee6 with an identical tree. The [final leaf archive](../benchmarks/results/mvp024-storage-reopen-final/README.md)
preserves the complete report, five explicit parent line-coordinate corrections,
public readbacks, gate/CI logs and merge identity. PR #64 subsequently completed
software measured-memory admission and worker reservations; its
[final archive](../benchmarks/results/mvp024-software-memory/README.md) binds
fa88d7c, all retained failed attempts, the exact gate, complete independent review
and CI. PR #66 adds dedicated cgroups and kernel peaks; those functional checks
do not satisfy the full production stress acceptance.

- [x] Finish controlled storage drain/reopen: same PID/socket, retriable busy
  replies, original accepted job snapshots/deadlines, watcher reload, repeated
  or reverted budgets, pending/rejected configuration and explicit stop/signals.
  Exact-source gate, independent conventional review and merge completed in PR #63.

- [x] Enforce software measured-memory admission for new jobs, queued claims and
  workers, including configured estimates, retained sampled profile peaks and
  reservations that survive actual process cleanup. Total-only decreases pause
  new work without cancelling accepted workers or changing their identities and
  original deadlines. Health/receipt access remains available. PR #64 merged.
- [x] Own separate daemon/runner/service cgroups when delegation is available;
  preserve ownership, limits and peaks through storage reopen, account for every
  helper/descendant, and report software-only operation honestly when unavailable.
  Verify owned setup/cleanup, limit readback, kernel peaks for later admission and
  safe budget lowering with distinct requested/effective/draining state.
  The final candidate passed its full committed gate, two separate real-kernel
  normal lifecycle/worker tests and independent conventional review. Worker/guardian
  membership and total-only post-drain convergence each have a retained causal
  RED; an earlier mutable-fixture callback compile failure is separately labeled
  harness failure. The real procfs exit regression also has RED/GREEN evidence;
  prior unexplained suite failures remain retained. PR #66 merged with the reviewed
  tree; [the archive](../benchmarks/results/mvp024-owned-cgroups/README.md) preserves
  final verification, CI, publication and cleanup. No full-scale or new Daybreak
  acceptance is claimed.

- [x] Repair the independently reviewed per-operation index-maintenance lease
  gap through the shared rebuild/prune callback. Retain the native version-set
  RED/GREEN and valid-owner controls; commit `c0de454` passes 35 related checks.
  Final successor canonical gate, R2 review and publication remain separate.
- [x] Bound effective FTS update memory/worker settings after index reopen;
  pinned Lance omits creation-only limits from persisted parameters. Preserve
  original resource/timeout thresholds and prove the production path. Allocator
  observation and the failed single-setting control are diagnostics, not fixes
  or full-scale acceptance; preserve their confounds and unexplained IPC failures.
  PR #71 delivers the verified startup defaults; full corpus/load remains below.
- [x] Validate a small production corpus/coverage pilot before full-data admission.
  Source chunks can be 64 KiB, while production claims are at most 32 KiB and
  vector input uses 4096-byte chunk means. Prove UTF-8-safe full-span coverage,
  original byte counts and real precomputed vector identity without silently
  changing the model policy or claiming fresh inference. Select a bounded seed
  path after verifying its production contract; measure disk amplification and
  indexing progress before allocating the full store.
  The cohort archive distinguishes the failed initial witness from corrected
  queries on the same store; index row counts alone do not prove every body is
  searchable. Complete full-corpus lexical/vector coverage remains unchecked below.
- [ ] Freeze source/binary, machine/filesystem/cgroup state, corpus manifest,
  source licenses/hash/seed, actual UTF-8 bytes, document/partition identities,
  vector distribution/dimension/coverage and 100,000-change history oracle.
  Reverify retained shards before claiming current corpus integrity.
- [ ] Reconcile production resource configuration and status with 512/640 and
  2048/2048 MiB target/peak profiles, separate runner_group/service_total budgets,
  bounded queues/build slots and explicit unavailable hard-limit reporting.
  Low-budget admission must drain safely on reload; workers and descendants
  remain charged. Preserve existing effective snapshot and cancellation rules.
- [ ] Establish real production import/index coverage with a small causal fixture
  first. All declared eligible body bytes must enter lexical coverage; actual
  1,000,000 nonzero/nonidentical precomputed vectors must be queryable through
  production paths with model/generation identity. Do not hide truncation,
  filtered bytes, helper memory or spike-only routes.
- [ ] Build the real CLI/daemon workload controller: 100 independent clients,
  unique request IDs, at most one in-flight heavy request per client, fixed
  write/current/BM25/ANN/history/correction rates and shared-key conflicts.
  Persist fsynced run admission, immutable source/config/input identities,
  per-unit receipts and progress/rate/ETA; refuse ambiguous resume effects.
  Use nohup and a fresh-provider WD relay for every long run.
- [ ] Run 50,000,000,000 actual UTF-8 bytes with real indexes, both required
  profiles, cold/warm provenance and at least 1,800 seconds of steady load each.
  Report p50/p95/p99 including failures, throughput, queue/byte/lag watermarks,
  RSS/PSS/current/peak cgroup limits, daemon/runner/service totals and disk peaks.
  Enforce original P95 and throughput thresholds with no routine refusal dodge.
- [ ] Prove current/history/scope/retract/retry/conflict oracles across partitions;
  verify full coverage and ANN recall separately from authority correctness.
  Exercise simultaneous 100-client burst and overload with fair bounded recovery.
- [ ] Exercise full backlog and concurrent index rebuild; high-to-low reload,
  direct low-budget reopen, provider outage, child timeout/budget failure,
  oversized input, disconnect, real ENOSPC/corruption, invalid config/reload races
  and model/index generation switch. Keep old readable generations on failure.
- [ ] Inject crashes before commit, after durable commit/before response, after
  index application/before watermark, and around activation. Reconcile accepted
  request IDs with the oracle; distinguish SIGKILL from hardware-power-loss proof.
- [ ] Archive compact raw measurements, oracle/corpus/index statistics, failures,
  exact commands and resource limits. Reclaim exact owned large scratch only
  after all consumers exit. Canonical gate, independent review, hosted CI,
  publication and issue closure remain separate stages for each safe leaf.

Original #24 start: 2026-11-10T03:34:44.812218Z (SSD worktree creation/reflog).
Branch `feat/mvp-024-stress`; base `37d4d77`. No full-data product acceptance
has run yet. Retained compressed shards total 43,986,181,099 bytes; all 42 hashes
were revalidated on 2026-11-11. The real paired pilot and bounded native batches
are recorded in the production-pilot archive. Its first canonical gate passed
all test suites but failed the final installed process census; the observed
values are unavailable. An independently reproduced scheduling-state comparison
defect now has unchanged RED/GREEN proof and a narrow repair. The successor still
requires its complete exact-HEAD gate, independent review and publication.
Storage/daemon fixture success does not close this issue.

## MVP-025 read-only migration and neutral archive acceptance

Original start 2026-11-10T04:22:08.149789Z (SSD worktree creation/reflog).
Initial branch `feat/mvp-025-migration`; base `c059fda`. Export merged in PR #57
as `3b6bf74`; offline import merged in PR #58 as `b37c613`. Fresh runtime
authority continues on `feat/mvp-025-import-runtime` from that merge, reusing
the same worktree and preserving the original issue start. Existing mempal work is read-only:
it has unrelated uncommitted changes. Initial frozen source candidate is
`4593a5c5e6a9ea1140256cd42fa5838511a24e14`; exact code constants are upstream
schema **21** and fork extension **28**, not the stale v4 description. The complete
table/field/history mapping is recorded by bounded source discovery; a read-only
real snapshot now confirms both schema axes and inventories 42
schema objects. Full field/content mapping and migration acceptance remain open.

The bounded source explorer finished in 280.956s; all 14 cited frozen source
blob hashes and the version/open/admission seams were independently checked.
The ordinary mempal `open_read_only` path writes coordination state, so migration
must use an independent SQLite reader. Missing old full text and human review
facts remain unknown. The independent read-only snapshot described below now
provides a real sample; installed source-commit provenance is still unverified.

The first independently shippable leaf is [neutral export](../neutral-archive.md):
two streamed data files, a final versioned/hash manifest, all original bytes,
revision relations, clocks and receipts, with exclusive offline source ownership.
The original two public CLI tests failed because the command did not exist.
After implementation they and all existing CLI/storage tests passed. Boundary
checks then found a relative-destination error (preserved causal RED); a real
EFBIG blob write failed without publishing a manifest and preserved the source.
The relative-path repair passed four archive, five CLI and 17 storage cases plus
all-target Clippy in 23.296s. [Focused evidence](../benchmarks/results/mvp025-neutral-export/README.md)
retains both REDs, both GREEN runs and the source-only mempal discovery. Exact
canonical `just check` passed on `7ad2aab` in 511.619s (545 Rust passes including
installed repeat, 157 daemon cases each run); full-range R1 PASS had zero findings
and 26 fresh focused passes; CI42758677032 passed. PR #57 merged with the exact
reviewed tree. [Final export evidence](../benchmarks/results/mvp025-neutral-export-final/README.md)
retains the full review/readback, gate and CI. Post-merge main CI42760179799 also
passed; its complete log/hash and Cargo cache hit were collected. Import and
round-trip acceptance remain open and this leaf alone cannot close #25.

The next import leaf must preserve stored revisions/receipts/clocks while keeping
historical jobs, notifications, machine configuration and access bindings inert.
A bounded source map identified startup configuration, jobs, incidents,
notifications, grants, host bindings and derived-index consumers. PR #58 restored
the original offline authority/history and blocked daemon activation at that
commit; the current runtime follow-up implements fresh local authority.
Public CLI regressions cover all four kinds, every historical point, exact bytes,
clocks/receipts, repeated imports after local changes, corruption/unknown versions,
private-stage cleanup, locked/existing destinations and foreign-stage preservation.
Four actual SIGKILL checkpoints cover staging, heads and publication. Final
focused R6 passed 31 tests plus all-target Clippy in 49.658s, including private
resumed-stage permissions and preserved unrelated staging files. The original
missing-command, unsafe activation/cleanup, stage ownership and permissions REDs
and one compilation failure remain distinct in
[focused evidence](../benchmarks/results/mvp025-neutral-import/README.md).
The initial committed candidate `a61acd9` passed exact canonical in 448.063s
(550 Rust passes including installed repeat, 34 Python tests and installed
lifecycle/UID checks). Independent whole-range R1 nevertheless found F1: an
identical replay could skip a failed publication-parent sync. The unchanged
[FAIL report](https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/58#issuecomment-6760298646)
remains published. A deterministic public CLI regression failed on the second
attempt before the repair; parent sync now runs for new and repeated imports.
The repair passed 32 tests, four SIGKILL phases and Clippy in 108.782s.
[R1 repair evidence](../benchmarks/results/mvp025-neutral-import-r1-repair/README.md)
preserves the original verdict and causal test. Repaired source `49aba7f` passed
unchanged canonical in 441.410s (551 Rust passes including installed repeat),
whole-range R2 with zero findings and 32 fresh focused passes, and exact-head
CI 42767489191. PR #58 merged as `b37c613` with the reviewed tree.
[Final import evidence](../benchmarks/results/mvp025-neutral-import-final/README.md)
retains complete gate/review/CI and publication readback. #25 stays open.
Runtime product changes through `9979fe3` preserve a durable import boundary.
Fresh local config generations, current grants, queues and search namespaces do
not hide historical heads. Jobs are checked against their original identity;
old native tokens/invocations cannot authorize new capture, consult or execution.
Notification dispatch checks its source revision, so acknowledgement cannot
rearm imported delivery. New authorized updates reset foreign delivery state.
Focused R3 passes 59 tests plus Clippy in 126.635s, including eight actual SIGKILL
phases (four import and four initialization). The real CLI/daemon fixture checks
two starts, unchanged memory/state/history/receipt output, fresh capture,
zero old external notification calls, a successful new notification and repeated
import preserving local work. Test-only successor `c93428e` adds same-session Pi
registration and restart coverage: a new token/binding works while the old token
remains denied. Both daemon fixtures plus Clippy passed R4 in 7.047s; controlled
protocol evidence does not establish actual authentication.
Frozen `fa801c9` then passed unchanged canonical in 446.892s: 561 Rust passes
including installed repeat, 159 daemon cases per run, 34 Python tests and
installed lifecycle/UID isolation. Whole-range R1 passed with zero introduced
findings and 60 fresh focused passes; exact-head CI42777693037 passed with the
Cargo cache restored/hit. PR #59 merged as `31d4c61` with the reviewed tree.
[Focused runtime evidence](../benchmarks/results/mvp025-import-runtime/README.md)
retains causal failures, fixture/compile failures and their corrections separately.
[Final runtime evidence](../benchmarks/results/mvp025-import-runtime-final/README.md)
retains complete gate/review/CI and merge/publication readback.

Two guarded main-file reflink attempts were rejected and their candidates removed.
The second observed WAL/SHM appearing during the clone. Do not retry that route
blindly or weaken its guard. Independent controls verified read-only WAL reads
and online backup under a read-only root mount. An event-triggered reader then
acquired one consistent private SQLite snapshot on SSD: 11,741,294,592 bytes,
schema21/fork28 and 42 schema objects. One event-race CANTOPEN preceded success;
the source transaction/backup took 225.858s and the whole managed task 288.072s.
The reader had no writable source mount and no network. The source remained
live and may have changed independently; do not claim its bytes stayed static.
The separate read-only audit passed 32 units in 367.076s: SQLite quick_check,
typed row/table hashes and counts for 29 retained tables, seven selected
relationship checks and final snapshot hash agreement. It found 3,525,645 rows,
1,358,141,546 UTF-8 bytes and 3,031,040 blob bytes; drawers account for 580,723
rows. The checked references have no missing targets, but this does not validate
all logical relations or vec0 semantics. Actual migration and target equivalence
remain undone. Keep only this one private sample; no data contents, IDs, source
paths or private hashes are committed. The installed `mempal 0.5.0` version
string alone does not establish its exact source commit.
Post-merge import main CI42770214112 also passed with Cargo cache restored/hit.

The first [mempal conversion stage](../mempal-migration.md) now streams all
retained typed SQL rows into bounded inert evidence blocks in a neutral archive.
Its controlled fixture comes from the actual 21/28 table layout with no real
rows. The missing CLI and three typed refusals were observed failing before
implementation; one compile failure from unchecked SQLite limit results is
retained separately. Four focused cases then passed, followed by 54 related
archive/CLI/domain/storage tests and all-target Clippy in 25.995s. Mapping version
2 now projects drawer/card candidates and conversation sources with unverified
provenance, exact chunk citations, profile isolation and restrictive scope/time
handling. Missing projections were observed RED before implementation. Nine
controlled migration cases, the related integration suites and the domain unit
selector pass (60 passed, 1 pre-existing ignored), with format and all-target
Clippy in 96.732s. Conversion now reconciles completed or interrupted output in
place under one writer lock, preserving the original observation time. Twenty
archive tests and the five-phase real SIGKILL supervisor pass, with format and
all-target Clippy in 47.350s. The dangling-manifest RED and preceding recovery
failures are retained separately. Real conversion and all-row equivalence then
passed in 589.933s: 29 tables, 3,525,645 rows, 596,178 source chunks, 503,615
unapproved candidates and the same number of pending reviews. The archive is
5,984,986,114 bytes with 27,511 commits and 1,687,022 revisions. Two fresh imports,
one repeat and two exports passed complete byte/receipt/clock comparison in
916.921s. The input retained its original hash and identity under a kernel
read-only mount. Two isolated daemon starts passed 35 CLI commands, checking
three distinct candidates' historical records, original chunks and open reviews;
candidates stayed inactive and the job queue stayed empty. The first runtime
probe's incorrect enum casing is retained as a harness failure, followed by a
4.514s passing run without a product edit. Both daemons exited. Owned temporary
stores and duplicate exports were removed after all consumers ended; the single
source snapshot, converted archive and compact evidence remain. The first exact
gate passed in 475.475s (574 Rust passes including installed
repeat; 34 ignores), followed by independent R1 FAIL at `5e10a62`: a source
named `conversion.json.tmp` inside its output directory could be truncated and
renamed. The full report is published on PR #60. Eight public path variants
reproduced the destructive alias and an accepted source-as-lock sibling. A
second deterministic reader-to-writer move reproduced the pinned-inode bypass.
Path admission and the shared writable-file opener now protect the source.
The corrected fixture, 65 related Rust cases, five crash phases, Clippy and
old-archive byte-identical replay pass. The fixture setup failure is retained
separately in [the source-guard archive](../benchmarks/results/mvp025-mempal-source-guard/README.md).
The exact successor gate at `7f89024` passed in 471.379s (576 Rust passes,
34 ignores), but whole-range R2 found a final rename that could replace the
moved source. Its full FAIL is retained. After a complete mutation-boundary
inventory, metadata now uses anonymous descriptors and non-replacing final
links; the named-temp truncate/rename path is removed. Twenty-one archive and
three mempal unit tests pass, with one intentional supervisor-child ignore,
five actual SIGKILL phases, formatting and Clippy. A shared controlled CLI
interposer reproduced four failures on the frozen old release and verified
four source-preserving cases on the new debug binary; both normal controls
passed and scratch was removed. Canonical R3 passed in 439.891s (577 Rust
passes, 34 ignores), while full-range R3 found a HIGH directory/lock-identity
regression. Its complete FAIL is retained. The writer now holds one parent/root
and every used member descriptor, uses descriptor-relative operations, and keeps
directory/file locks through buffered cleanup. Seven replacement cases plus
second-writer admission first failed and now pass. The final focused run passes
25 Rust tests, five SIGKILL phases and Clippy. Four public directory-swap cases
reproduce baseline false success and show candidate refusal, untouched replacement
directories, parked-output recovery, repeat and byte-identical roundtrips.
[Directory ownership evidence](../benchmarks/results/mvp025-mempal-directory/README.md)
preserves the original failure and final source pins. Canonical R4 passed in
444.337s (578 Rust passes, 34 ignores); whole-range R4 passed with zero actionable
findings, 67 fresh Rust passes, five SIGKILL phases and 69 actual CLI exits.
Candidate CI42813077335 passed, and PR #60 merged as fe30c78 with the identical
reviewed tree. The [final reader archive](../benchmarks/results/mvp025-mempal-final/README.md)
retains gate, review, CI and merge evidence. Post-merge main CI remains separate. The [publication repair archive](../benchmarks/results/mvp025-mempal-publication/README.md)
retains the full R2 report, ownership inventory and baseline/candidate probes.
R3 candidate CI42807738318 passed and actually restored that cache, but does not
waive its failed review. Historical candidate CI42798698625 passed and saved its cache;
that earlier candidate still has both source-preservation findings.
Runtime post-merge main CI42779863508 also passed separately.

- [x] Pin the supported mempal source commit and both schema axes; inventory
  authoritative text, identity, provenance, timestamps, scope, deletion state,
  relationships and actually retained history. Document derived/operational data
  and unavailable fields; do not invent old content or human approval.
- [x] Define a versioned neutral archive with a manifest, content hashes, blobs
  and explicit relations. Export raw originals, effective state, known history
  and recall receipts without a selected-engine dependency. Bound streaming
  memory and file sizes; preserve exact content and request/result identities.
- [x] Implement public production export/import commands. Verify all identities,
  hashes, lengths, versions and references before publication; reject malformed,
  corrupt, unknown-version or incomplete archives without replacing valid data.
  Preserve scopes, authority and readable history; do not activate foreign jobs
  or import machine-specific configuration as a side effect.
- [x] Finish the independent offline-import leaf through exact canonical,
  whole-range review, CI and merge; preserve the historical offline-only receipt.
  The following runtime leaf supplies the new activation contract.
- [x] Initialize fresh destination configuration, grants, job/incident queues,
  notification projection and derived-index namespaces while retaining original
  history. Imported bindings/tokens cannot authorize execution or be laundered
  by incidental updates. Verify two restarts without external activity and
  successful new authorized operations before enabling the daemon on imports.
- [x] Implement and merge the frozen read-only mempal reader without modifying
  its source database, schema, live service, configuration or checkout. Exact
  snapshot replay and source/output ownership recovery pass; missing provenance
  and review facts remain unknown.
- [x] Extend neutral import to exact common-history prefixes with crash-safe
  publication and ordinary-open/restore exclusion. Replaying older archives
  must preserve newer history; divergence and local writes must remain intact.
- [x] Support changed mempal snapshots with explicit stable origin identities,
  primary-key ambiguity, updates and deletion semantics. Verify duplicate and
  incremental application without duplicate logical records or forged approval.
- [x] Verify a real supported mempal sample against independent counts, hashes,
  sampled content and relations. Use an isolated source/target and keep private
  content out of committed fixtures/reports. Prove source preservation and safe
  refusal of unknown versions and corrupt records with exact failure evidence.
- [x] Exercise neutral export → empty import through public commands; compare
  effective state, historical views, source bytes, receipt identities and outputs.
  Cover idempotency, incremental changes, interrupted import/resume, scope,
  deletion/retraction, malformed references, bounded oversize input and disk errors.
- [x] Publish supported-version/field mapping, usage, limitations and compact
  real acceptance evidence. Complete focused causal tests, exact canonical gate,
  independent review and CI for each safe leaf; merge and verify issue #25 closure
  only after the whole migration/round-trip contract is satisfied.

Continue all unchecked MVP-024 enforcement/corpus/load/fault work in #65, then
packaging (#26), fixed-oracle quality evaluation (#27) and final acceptance (#28).
At that checkpoint, Claude authentication and mp SSH access were outstanding. The current issue dependencies are listed at the top of this file.

Incremental PR #61 is merged as 235c409 (reviewed source e4f973d).
Canonical R4, conventional whole-range R3 and CI42866447962 all passed.
The [final archive](../benchmarks/results/mvp025-incremental-final/README.md)
binds the exact source, gate, independent verdict, cache logs and remote readbacks.
R1's lost original/reconstructed report distinction, R2's final-drop failure and
the transient IMPORT_BUSY holder's unknown identity remain in the prior archives.
Owned native shutdown and explicit admission unlock have separate causal REDs
and passing regressions. The unchanged historical incident trigger is likewise
not reclassified by later green runs. Changed mempal snapshots subsequently completed in PR #62. The
[final migration archive](../benchmarks/results/mvp025-snapshot-delta-final/README.md)
records exact canonical/review/CI, real unchanged-snapshot replay, cleanup, merge
and issue closure at 2026-11-10T19:19:33Z. All #25 acceptance checkboxes above are
complete. Daybreak/new red-team work remains temporarily deferred by the owner.

### Remaining release acceptance

- [x] #26: build the Linux release candidate and checksums, recording the platforms
  actually executed; test a clean install and one selected CLI through capture,
  consult, review and notification.
- [x] #26: execute upgrade with configuration, history and pending jobs preserved;
  verify backup/recovery and uninstall only owned integrations, preserving existing
  hooks, configuration and all user history.
- [x] Verify the four host guides for #26 with their [command checks](../benchmarks/results/mvp026-linux-package/four-host-guide-commands.json). The downloaded-package and Claude-only results are linked above.
- [ ] #27: run the unchanged 60-task frozen reference and registered thresholds;
  compare direct retrieval and external consult for source, taste, condition,
  scope, version, branch, no-result, error and correction cases.
- [ ] #27: measure added main-context tokens, additional reads, external tokens
  and quota, latency, relevance and incorrect revisions; retain failures.
- [x] Run the 16 Caller/Runner API contracts and exercise a representative cross-host cycle for #27. The [matrix](../benchmarks/results/mvp027/native-host-matrix-r1.md) identifies the executable and protocol used by each route.
- [ ] #27: require zero scope/retraction/authority violations, every critical
  decision, at least 90% relevant coverage and no more than 10% irrelevant output.
- [x] Map all 24 original requirements to issues, merged commits, tests, public
  evidence and outstanding acceptance in the [MVP-028 matrix](acceptance-matrix.md).
- [ ] #28: bind the matrix to immutable release artifacts. Execute capture → consult → candidate/Auto-Grill
  → policy/review → outcome → investigation/edit → notification → history →
  backup/restore.
- [ ] #28: audit defaults, dependencies, the sole formal backend, no required MCP,
  and deadlines; bind host, 1700-second, 50 GB/100-client, migration and recovery
  evidence to the actual release candidate without promoting fixture evidence.
- [ ] #28: publish an immutable tag, acceptance matrix and known limitations;
  download the published artifacts and repeat installation and key end-to-end
  acceptance. Close only satisfied issues; preserve external blockers explicitly.

## Complete Issue queue

- [x] [#1 [MVP-001] 建立 Rust/Linux 项目骨架与可执行开发门槛](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/1) — dependencies: none.
- [x] [#2 [MVP-002] 版本化配置、热重载与 deadline 配置契约](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/2) — dependencies: #1.
- [x] [#3 [MVP-003] 非 SQLite 存储 spike 与唯一 backend 决策](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/3) — dependencies: #1, #2.
- [x] [#4 [MVP-004] 实现唯一正式 Storage、原子提交与恢复基础](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/4) — dependencies: #3.
- [x] [#5 [MVP-005] 定义并执行来源、authority、scope 与 taste 数据语义](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/5) — dependencies: #4.
- [x] [#6 [MVP-006] 持久历史视图、as-of 查询与实际 recall receipt](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/6) — dependencies: #4, #5.
- [x] [#7 [MVP-007] 采集归一化、原文归档及分支/压缩恢复协议](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/7) — dependencies: #4, #6.
- [x] [#8 [MVP-008] CLI、私有 IPC daemon 与持久后台作业](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/8) — dependencies: #2, #4, #7.
- [x] [#9 [MVP-009] 可配置本地模型客户端与 1700 秒全链长测](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/9) — dependencies: #2, #8.
- [x] [#10 [MVP-010] 磁盘检索、混合召回、重排与有预算的原文读取](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/10) — dependencies: #5, #6, #9.
- [x] [#11 [MVP-011] CallerAdapter/ContextSource 与 AgentRunner 公共契约](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/11) — dependencies: #7, #8, #10.
- [x] [#12 [MVP-012] Claude Code CallerAdapter 与 AgentRunner 实接](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/12) — dependencies: #11.
- [x] [#13 [MVP-013] Codex CallerAdapter 与 AgentRunner 实接](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/13) — dependencies: #11.
- [x] [#14 [MVP-014] Hermes CallerAdapter 与 AgentRunner 实接](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/14) — dependencies: #11.
- [x] [#15 [MVP-015] pi CallerAdapter 与 AgentRunner 实接](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/15) — dependencies: #11.
- [x] [#16 [MVP-016] consult 可选短 hint、渐进调研与子孙共享预算](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/16) — dependencies: #12, #13, #14, #15.
- [x] [#17 [MVP-017] 异步提取候选、来源引用与可重建索引作业](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/17) — dependencies: #5, #7, #9, #10, #16.
- [x] [#18 [MVP-018] 单一或组合 Runner 的 Auto-Grill 工作流](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/18) — dependencies: #16, #17.
- [x] [#19 [MVP-019] 生效策略、review 队列、人工校准与 taste 使用规则](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/19) — dependencies: #5, #6, #18.
- [x] [#20 [MVP-020] 外部 Memory Editor、范围受限 patch 与并发修订](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/20) — dependencies: #16, #19.
- [x] [#21 [MVP-021] Run、Git/工作区、build/test 与 incident 证据关联](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/21) — dependencies: #6, #11, #16.
- [x] [#22 [MVP-022] 执行失败触发调查、自动修订或高优 review](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/22) — dependencies: #20, #21.
- [x] [#23 [MVP-023] Notifier 插件、可用本地/stdio 实现与持久投递](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/23) — dependencies: #8, #19, #22.
- [ ] [#65 [MVP-024] Remaining memory, 50 GB and 100-client acceptance](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65) — supersedes incomplete #24 closure; dependencies #4, #8, #10, #16, #17, #20, #23 completed.
- [x] [#25 [MVP-025] mempal 只读迁移、中立导出与往返验证](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/25) — dependencies: #4, #5, #6, #7, #19.
- [ ] [#26 [MVP-026] Linux 安装、升级、卸载与四宿主使用文档](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26) — dependencies: #12, #13, #14, #15, #23, #24, #25.
- [ ] [#27 [MVP-027] 质量评测、主上下文开销与组合回归](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27) — dependencies: #16, #18, #19, #20, #22, #24, #26.
- [ ] [#28 [MVP-028] 需求逐项终验、发布和完成证据归档](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28) — dependencies: #1, #2, #3, #4, #5, #6, #7, #8, #9, #10, #11, #12, #13, #14, #15, #16, #17, #18, #19, #20, #21, #22, #23, #24, #25, #26, #27.

- [x] [#50 Capture fixture supervision](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/50) — existing gate blocker; independent test-only fix.

Every leaf retains the complete linked acceptance criteria. No local fixture
substitutes for the real four-host, provider-duration or release acceptance.
