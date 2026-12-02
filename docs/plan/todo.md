# Remaining release work

This December 2 snapshot records eight open issues for the frozen Linux candidate `5415c933` (#26, #27, #28, #65, #180, #181, #182 and #193). The matrix records the results for this download. Later fixes need their own checks. [Candidate and hashes][frozen] · [Acceptance matrix](acceptance-matrix.md) · [Full checklist and run history at 41eabef](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/41eabef8e7fde1fe350508e2f782a9e8c10eb909/docs/plan/todo.md)

## Engineering milestones and remaining work

| Issue | Verified | Remaining |
| --- | --- | --- |
| [#178](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178) Bulk indexing | Closed after [#186][p186]. The 65,536-source candidate ran 3.75× faster. Process writes fell from 9.02 to 4.45 bytes per logical byte. Peak daemon RSS rose from 355 to 379 MB. Both builds passed six index checks and eight scoped searches after a cold reopen. The final build recovered an interrupted store in 5.15 seconds of index-job time. [Paired run and recovery][bulk] | Run the original 50 GB fixture and full workload under [#65][i65]. |
| [#179][i179] Original user turn | All four hosts returned the bound user text on both the earlier package and the common candidate. Five independent reads on the candidate matched the UTF-8 bytes, including both Hermes plugin modes. These controls created zero Consult jobs. Separate #189 tests on the same executable covered lost range responses and live permissions. [Earlier controls][capture] · [Five candidate reads][host-routes] · [#189 results][range-replay] · [Same-source CI][source-ci] | Reinstall from the published release asset under [#28][i28]. |
| [#180][i180] Unattended Grill and correction | On RC2 (`cf018d04`), Pi adopted revision 154 and applied correction 190. Its task after three native compactions passed both inputs using 28,644 of 60,000 tokens. In the separate cross-host case, Codex retrieved correction 122 and passed 3/5 checks using 40,108 of 40,000 tokens. An earlier Codex trial passed 5/5 using 52,918 of 40,000 tokens. [RC2 results][rc2-workflow] · [Earlier trials][trials] · [Earlier Codex failure][codex] · [Host tools][p185]. A separate local replay on RC2 scheduled two independent tools together. The model-facing request count fell from three to two with no external model calls. [Sequencing replay][codex-replay] | Confirm both workflows on the common candidate. The cross-host consumer must apply the correct revision and scope, pass all five behavior checks and stay within budget. |
| [#181][i181] Frozen quality inputs | The candidate-source observers checked all 60 tasks in 120 Direct and Consult arms. Direct and Consult each admitted 27 tasks and refused 33 on the original authority records. V02 also lacked a predecessor. CI repeated four controls. These runs produced zero model answers or human scores. [Common-candidate preflight][frozen-inputs] · [Reference driver][p184] · [Earlier analysis][preflight] | Preserve the 60-case denominator. Obtain the missing authorized inputs and V02 prerequisite. Measure paired answers and costs. The 54 earlier anonymous answers need human blind scoring. |
| [#182][i182] Shared Linux candidate | [Workflow 46926679031, artifact 15636321955][artifact] supplied commit `5415c93301d4374f5dc56e69e67b9aff56af9291`. The merge on `main` (`bf21d029`) has the same tree. The freeze receipt records the ZIP, tar.gz and installed executable hashes. [Freeze receipt][frozen] · [Main CI][main-ci] | Keep #65, #26, #27 and #28 on this download. Record the remaining scale, quality and release results against its executable hash. |
| [#193][i193] Configuration reads after a large-store restart | At the higher file limit, both binaries held 6,987 descriptors at first status on K5. Three subsequent read-only configuration requests on the common candidate reached the 10.00-second IPC deadline. The fourth returned the active configuration in 4.16 seconds. [Original observations][i193] | Verify config status and effective-config reads during maintenance on the fixed executable and the sealed k0005 store. |

## Checks on the common candidate

### [#65][i65] Production scale and recovery

- **Earlier checkpoint.** The common candidate read four original records at lexical watermark 22,528 and vector watermark 14,336. [Package and earlier checkpoint][frozen]
- **K5 checkpoint.** RC2 stopped at the volume guard. A separate RC2 process read 1,359,617 lexical rows and 999,963 vectors after restart. The common candidate independently reopened K5 and verified its four source ranges, interrupted job and empty queue. Both builds read the same K5 watermarks and stopped normally. Both historical file generations remain intact. [K5 readbacks][scale-now] · [Configuration reads][i193] · [Earlier A5][a5]
- **Remaining.** Publish the first generation after the remaining 10,205,098 lexical rows and 37 vectors are indexed. Verify physical data, 100,000 historical edits, three 100-client intervals, memory profiles, backlog, disk use and recovery. [Scale specification][scale]

### [#26][i26] Installation and upgrade

- The download passed the clean Pi rehearsal, upgrade, rollback, uninstall and recovery of historical data. All four host guides preserved existing user files. [Package checks][frozen] · [Four guide runs][guides] · [Earlier upgrade and restore][install]
- Seven Grill/Editor examples ran with local responses. Nine installation and archive blocks, eight operator blocks, five independent patch reads, two cgroup checks and three low-space cases passed. The guide inventory covers 154 links and 71 code blocks. [Command results][guides]
- Three public synthetic inputs exercised the optional GB10 services. Text succeeded, the embedding had 4,096 dimensions, and the reranker returned two results. [Service results][guides]
- **Remaining.** Complete original-scale acceptance under [#65][i65]. Verify large-store configuration reads under [#193][i193].

### [#27][i27] Product quality

- Each native host ran once without a hint and once with a short hint. Four terminal sessions and four cross-host routes also passed. These 16 observations used controlled local replies. Same-source CI separately passed all 16 CallerAdapter/AgentRunner contract combinations. [Host results][host-routes] · [CI job][source-ci]
- **Remaining.** Measure real paired answers against the 60 frozen tasks and 10 intent pairs. The earlier Consult runs matched 0/27 expected statuses. Keep the 33 unavailable inputs and the 54 anonymous answers awaiting human review. Report authority, negations, coverage, irrelevant material, caller and external usage, and latency. [Frozen input decisions][frozen-inputs] · [Scoring rules][quality]

### [#28][i28] Release and final readback

- The candidate passed the nine-step Pi rehearsal with controlled responses, both wall-clock tests and ten controlled product regressions. [Rehearsal and regression results][release-now] · [Clock measurements][frozen] · [Earlier rehearsal][rehearsal]
- A fresh SQLite conversion matched all 29 table digests. Replaying the historical conversion reproduced the exact #191 input. Recovery, empty-store import, duplicate import, two identical exports and two cold reads preserved 27,511 commits and 1,687,022 revisions. [Original migration][release-now] · [Archive recovery][migration]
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
[capture]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/179#issuecomment-7337950133
[codex]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7314042743
[trials]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7341041432
[preflight]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7337420671
[a5]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7338986169
[install]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7306975814
[rehearsal]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7303380239
[quality]: ../spec/09.md#4-质量评测的通过条件
[scale]: ../spec/08.md
[release]: ../spec/09.md#7-完成证据
[frozen]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7353916778
[artifact]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46926679031/artifacts/15636321955
[main-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46934051012
[rc2-workflow]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7344579843
[frozen-inputs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7353485267
[scale-now]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7354854101
[guides]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7354855745
[host-routes]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7354857560
[migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/191#issuecomment-7353873455
[release-now]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7354944000
[range-replay]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/189#issuecomment-7355624615
[codex-replay]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7345821824
[source-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46926679031/job/143623382027
[i193]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193
