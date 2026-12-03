# Remaining release work

The December 3 Linux download `100e950a` published and cold-opened the original 50 GB index. Issue [#182][i182] records which download supplies each result when a candidate changes. Nine issues remain open (#26, #27, #28, #65, #180, #181, #182, #197 and #199). The 100-client workloads, real-model quality checks and release installation are pending. [Candidate and hashes][current] · [Acceptance matrix](acceptance-matrix.md) · [Earlier checklist](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/b198e9a8a6029b608effacb14a7d8a9ab2d35fb0/docs/plan/todo.md)

## Engineering milestones and remaining work

| Issue | Verified | Remaining |
| --- | --- | --- |
| [#178](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178) Bulk indexing | Closed after [#186][p186]. The 65,536-source candidate ran 3.75× faster. Process writes fell from 9.02 to 4.45 bytes per logical byte. Peak daemon RSS rose from 355 to 379 MB. Both builds passed six index checks and eight scoped searches after a cold reopen. The final build recovered an interrupted store in 5.15 seconds of index-job time. [Paired run and recovery][bulk] | Run the original 50 GB fixture and full workload under [#65][i65]. |
| [#179][i179] Original user turn | On `100e950a`, Pi returned 57 bytes, Codex 77, Claude 47 and both Hermes plugin modes 47 each. All five reads matched the frozen inputs byte for byte. The hosts created zero Consult jobs. [Five candidate reads][current-hosts] · [Earlier 5415c933 lost-response and permission controls][range-replay] | Reinstall from the published release asset under [#28][i28]. |
| [#180][i180] Unattended Grill and correction | On RC2 (`cf018d04`), Pi adopted revision 154 and applied correction 190. Its task after three native compactions passed both inputs using 28,644 of 60,000 tokens. In the separate cross-host case, Codex retrieved correction 122 and passed 3/5 checks using 40,108 of 40,000 tokens. An earlier Codex trial passed 5/5 using 52,918 of 40,000 tokens. [RC2 results][rc2-workflow] · [Earlier trials][trials] · [Earlier Codex failure][codex] · [Host tools][p185]. On `100e950a`, Codex read the same RC2 correction using two requests (91,902 bytes) in the batched case and three (135,948 bytes) in the sequential case. Pi read the bound original turn and created one Grill task across two dispatches. [Package controls][current-grill] | Confirm both workflows on the common candidate. The cross-host consumer must apply the correct revision and scope, pass all five behavior checks and stay within budget. |
| [#181][i181] Frozen quality inputs | The candidate-source observers checked all 60 tasks in 120 Direct and Consult arms. Direct and Consult each admitted 27 tasks and refused 33 on the original authority records. V02 also lacked a predecessor. The offline runs produced no model answers or human scores. Of the 27 historical Consult misses, 25 recorded `INVALID_ARGUMENT` and two ended in `PROTOCOL_INVALID`. [Original error traces][diagnosis] [Common-candidate preflight][frozen-inputs] · [Reference driver][p184] · [Earlier analysis][preflight] | Preserve the 60-case denominator. Obtain the missing authorized inputs and V02 prerequisite. Measure paired answers and costs. The 54 earlier anonymous answers need human blind scoring. |
| [#182][i182] Shared Linux candidate | [Artifact 15758131011][current-artifact] contains `100e950ad92fe7fbdf3ee65a2d0fbca3b17ce560`, with the same source tree as product merge `33aa5d14`. [Package identity and four tracks][current]. The incremental-maintenance archive `ad3bb9ec` has the same tree as merge `874e56cf`. [PR and original-corpus results][tail-proof] | Bind the outstanding scale, quality and release results to the executable that actually ran them. |
| [#193][i193] Cold configuration reads | Closed on `92bf98d5`. Its executable returned both configuration views and daemon status on the first requests in 3.57 seconds or less. Both views agreed at generation 5. All four original records and 9,473 source metadata entries survived the test. [Cold readback][current-cold] | Complete. |

## Checks on the common candidate

### [#65][i65] Production scale and recovery

- Before the fix, `92bf98d5` read 49.71 TB in 6 h 20 min without committing a scalar index on the original corpus. Two official downloads independently reopened the interrupted K6 checkpoint. [Original measurements][current-scale] · [Cold recovery][k6-cold]
- On `100e950a`, the writer and an independent cold reader both reported 11,564,715 lexical rows and 1,000,000 vectors at sequence 23,209,885. Four original samples matched. At historical sequence 1,899, the native client read all 100 expected members across 3,885 pages and verified their order, scope, revisions and claims. [Publication and historical census][published-index]
- Two native processes read back 100,000 committed edits across eight partitions, including 25,000 corrections and 25,000 each of three scoped change/restoration cases. The first post-edit sync timed out. Cold recovery found its job interrupted and both watermarks at the accepted target. [Edits and cold readback][verified-history]
- Under the 512/640 MiB profile, `100e950a` recorded 360 greeting timeouts during post-edit recovery. With the [#197][i197] fix, `ad3bb9ec` completed the sync in 24.193 seconds and answered all three status probes. A fresh process read back the successful job and both watermarks at 23,246,426. [Original sync measurements][tail-sync]
- An independent Lance reader verified all 16 changed rows, excluded 16 old revisions and found zero matches in 16 wrong-scope checks. The key, scope and body indexes each covered all 47,088 live fragments. The first ordinary cold scoped search exhausted memory. Of 16 planned searches, one started and none returned a verified result. [Physical rows and coverage][tail-proof] · [Cold search OOM][i199]
- **Remaining.** Verify cold full-text and vector results through the service, including scope and withdrawals. Run three 100-client intervals and check memory, latency, throughput, backlog, recovery and operator revocation. [Scale specification][scale]

### [#26][i26] Installation and upgrade

- The download passed the clean Pi rehearsal, upgrade, rollback and the four host installation guides. [Package checks][current] · [Installation and restore tests][current-guides]
- Seven Grill/Editor examples ran with local responses. Nine installation and archive steps, five independent patch reads, two cgroup checks and the three low-space checks passed. [Host examples][current] · [Operator checks][current-guides]
- Three public inputs exercised the optional GB10 services. Text succeeded, the embedding had 4,096 dimensions and the reranker returned two results. [Service results][current-guides]
- **Remaining.** Complete the original-scale dependency under [#65][i65].

### [#27][i27] Product quality

- Each native host ran with and without a hint. Four terminal sessions and four cross-host routes also passed using local responses. Same-source CI checked all 16 CallerAdapter/AgentRunner combinations. [Host results][current-hosts] · [CI job][current-ci]
- **Remaining.** Measure real paired answers against the 60 frozen tasks and 10 intent pairs. The earlier Consult runs matched 0/27 expected statuses. Keep the 33 unavailable inputs and the 54 anonymous answers awaiting human review. Report authority, negations, coverage, irrelevant material, caller and external usage, and latency. [Frozen input decisions][frozen-inputs] · [Scoring rules][quality]

### [#28][i28] Release and final readback

- The nine-step Pi rehearsal, upgrade/rollback and both real wall-clock tests passed. The official Linux job also ran ten product controls in the workspace and again against the installed release executable. [Candidate gates][current-guides] · [CI and original archive][current-migration]
- The downloaded `100e950a` converted the original 11.74 GB SQLite database. An independent scan matched all 29 table digests (3,525,645 rows). A same-directory rerun preserved five files and the reply. Two native stores preserved 27,511 commits and 1,687,022 revisions through import, duplicate import, export and cold readback. A separate replay reproduced the RC2 conversion at its historical clock. [Original-data verification][current-migration]
- **Remaining.** Complete the 24-row matrix after scale and quality acceptance. Publish the tag and checksums. Reinstall from the release asset and verify persisted data. [Release conditions][release]

Record interim measurements, failures and resumes on the issue that owns the run. Update this checklist and the matrix together when release acceptance changes. [Release coordination][i182]

[i26]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26
[i27]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27
[i28]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28
[i65]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65
[i179]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/179
[i180]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180
[i181]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181
[i182]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182
[p184]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/184
[p185]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/185
[p186]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/186
[bulk]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178#issuecomment-7341098246
[codex]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7314042743
[trials]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7341041432
[preflight]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7337420671
[quality]: ../spec/09.md#4-质量评测的通过条件
[scale]: ../spec/08.md
[release]: ../spec/09.md#7-完成证据
[rc2-workflow]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7344579843
[frozen-inputs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7387909962
[range-replay]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/189#issuecomment-7355624615
[i193]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193
[current]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7387792004
[current-hosts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7389742303
[current-guides]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7388577530
[current-scale]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7384989374
[current-cold]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193#issuecomment-7384741188
[current-artifact]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/47166520585/artifacts/15758131011
[current-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/47166520585/job/144468014258
[current-grill]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7389935917
[current-migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7390082719
[k6-cold]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7386647733
[published-index]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7389847028
[diagnosis]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7348122460
[verified-history]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7390415660
[i197]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/197
[tail-sync]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/197#issuecomment-7392850168
[tail-proof]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/198#issuecomment-7393043443
[i199]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/199
