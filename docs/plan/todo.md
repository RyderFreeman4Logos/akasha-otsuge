# Remaining release work

The December 3 Linux candidate is `92bf98d5`. Seven issues remain open (#26, #27, #28, #65, #180, #181 and #182). Original-scale index publication, real-model quality and release installation still need evidence. [Candidate and hashes][current] · [Acceptance matrix](acceptance-matrix.md) · [Earlier checklist](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/b198e9a8a6029b608effacb14a7d8a9ab2d35fb0/docs/plan/todo.md)

## Engineering milestones and remaining work

| Issue | Verified | Remaining |
| --- | --- | --- |
| [#178](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178) Bulk indexing | Closed after [#186][p186]. The 65,536-source candidate ran 3.75× faster. Process writes fell from 9.02 to 4.45 bytes per logical byte. Peak daemon RSS rose from 355 to 379 MB. Both builds passed six index checks and eight scoped searches after a cold reopen. The final build recovered an interrupted store in 5.15 seconds of index-job time. [Paired run and recovery][bulk] | Run the original 50 GB fixture and full workload under [#65][i65]. |
| [#179][i179] Original user turn | On `92bf98d5`, Pi returned 57 bytes, Codex 77, Claude 47 and both Hermes plugin modes 47 each. All five reads matched the frozen inputs byte for byte. The hosts created zero Consult jobs. [Five candidate reads][current-hosts] · [Earlier 5415c933 lost-response and permission controls][range-replay] | Reinstall from the published release asset under [#28][i28]. |
| [#180][i180] Unattended Grill and correction | On RC2 (`cf018d04`), Pi adopted revision 154 and applied correction 190. Its task after three native compactions passed both inputs using 28,644 of 60,000 tokens. In the separate cross-host case, Codex retrieved correction 122 and passed 3/5 checks using 40,108 of 40,000 tokens. An earlier Codex trial passed 5/5 using 52,918 of 40,000 tokens. [RC2 results][rc2-workflow] · [Earlier trials][trials] · [Earlier Codex failure][codex] · [Host tools][p185]. On the 92bf98d5 package, Codex used the frozen RC2 producer record and reduced local requests from three to two. Pi verified the bound original turn and rejected duplicate Grill reservations. [Package controls][current-grill] | Confirm both workflows on the common candidate. The cross-host consumer must apply the correct revision and scope, pass all five behavior checks and stay within budget. |
| [#181][i181] Frozen quality inputs | The candidate-source observers checked all 60 tasks in 120 Direct and Consult arms. Direct and Consult each admitted 27 tasks and refused 33 on the original authority records. V02 also lacked a predecessor. CI repeated four controls. These runs produced zero model answers or human scores. [Common-candidate preflight][frozen-inputs] · [Reference driver][p184] · [Earlier analysis][preflight] | Preserve the 60-case denominator. Obtain the missing authorized inputs and V02 prerequisite. Measure paired answers and costs. The 54 earlier anonymous answers need human blind scoring. |
| [#182][i182] Shared Linux candidate | [Artifact 15643738991][current-artifact] contains `92bf98d5dbd8d89b2d78ef3c9ffb9f6668b9d6ab`, with the same source tree as product merge `73f0169e`. [Package identity and four tracks][current] | Bind the outstanding scale, quality and release results to the executable that actually ran them. |
| [#193][i193] Cold configuration reads | Closed. The official executable returned both configuration views and daemon status on the first requests in 3.57 seconds or less. Both views agreed at generation 5. All four original records and 9,473 source metadata entries survived the test. [Cold readback][current-cold] | Complete. |

## Checks on the common candidate

### [#65][i65] Production scale and recovery

- On `5415c933`, the earlier checkpoint retained four original records at lexical watermark 22,528 and vector watermark 14,336. [Earlier checkpoint][frozen]
- On `92bf98d5`, the original build reached 11,564,715 lexical rows and 999,963 vectors. Its candidate lexical manifest had 47,090 fragments and no committed scalar index. The candidate watermarks stayed at 23,142,400 and 23,107,584 across a 6 h 20 min gap between successful status reads. The process incurred 49.71 TB of physical reads during that interval. After its forced exit, the 92bf98d5 and 3af11755 downloads independently cold-opened the K6 snapshot and verified the original records, interrupted job and exact watermarks. [Original-store measurements][current-scale] · [Cold recovery][k6-cold]
- **Remaining.** Publish and independently reopen the generation. Check physical retrieval and withdrawals, 100,000 historical edits, all three 100-client intervals, memory limits, backlog and recovery. [Scale specification][scale]

### [#26][i26] Installation and upgrade

- The download passed the clean Pi rehearsal, upgrade, rollback and the four host installation guides. [Package checks][current] · [Installation and restore tests][current-guides]
- Seven Grill/Editor examples ran with local responses. Nine installation and archive steps, five independent patch reads, two cgroup checks and the three low-space checks passed. [Host examples][current] · [Operator checks][current-guides]
- Three public inputs exercised the optional GB10 services. Text succeeded, the embedding had 4,096 dimensions and the reranker returned two results. [Service results][current-guides]
- **Remaining.** Complete the original-scale dependency under [#65][i65].

### [#27][i27] Product quality

- Each native host ran with and without a hint. Four terminal sessions and four cross-host routes also passed using local responses. Same-source CI checked all 16 CallerAdapter/AgentRunner combinations. [Host results][current-hosts] · [CI job][current-ci]
- **Remaining.** Measure real paired answers against the 60 frozen tasks and 10 intent pairs. The earlier Consult runs matched 0/27 expected statuses. Keep the 33 unavailable inputs and the 54 anonymous answers awaiting human review. Report authority, negations, coverage, irrelevant material, caller and external usage, and latency. [Frozen input decisions][frozen-inputs] · [Scoring rules][quality]

### [#28][i28] Release and final readback

- The candidate passed the nine-step Pi rehearsal, upgrade and rollback, and two real wall-clock tests with local endpoints. The earlier `5415c933` run also included ten controlled product regressions. [Candidate gates][current] · [Earlier regressions][release-now]
- On `92bf98d5`, all 29 source tables matched (3,525,645 rows). Two imports, a duplicate import and two exports preserved 27,511 commits and 1,687,022 revisions. Two cold starts recovered the original records, pending review state and empty queues. Replaying the RC2 clock reproduced its output byte for byte. [Original-data run][current-migration]
- On `5415c933`, fresh conversion matched all 29 table digests, and recovery, duplicate import, exports and cold readback preserved 27,511 commits and 1,687,022 revisions. [Original migration][release-now] · [Archive recovery][migration]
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
[frozen]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7353916778
[rc2-workflow]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7344579843
[frozen-inputs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7384915528
[migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/191#issuecomment-7353873455
[release-now]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7354944000
[range-replay]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/189#issuecomment-7355624615
[i193]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193
[current]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7385144558
[current-hosts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7385540142
[current-guides]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7385455849
[current-scale]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7384989374
[current-cold]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193#issuecomment-7384741188
[current-artifact]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46951911445/artifacts/15643738991
[current-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46951911445/job/143715321772
[current-grill]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7385967857
[current-migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7386129939
[k6-cold]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7386647733
