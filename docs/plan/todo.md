# Remaining release work

This December 2 snapshot records eight open issues for the frozen Linux candidate `5415c933` (#26, #27, #28, #65, #180, #181, #182 and #193). The matrix records the results for this download. Later fixes need their own checks. [Candidate and hashes][frozen] · [Acceptance matrix](acceptance-matrix.md) · [Full checklist and run history at 41eabef](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/41eabef8e7fde1fe350508e2f782a9e8c10eb909/docs/plan/todo.md)

## Engineering milestones and remaining work

| Issue | Verified | Remaining |
| --- | --- | --- |
| [#178](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178) Bulk indexing | Closed after [#186][p186]. The 65,536-source candidate ran 3.75× faster. Process writes fell from 9.02 to 4.45 bytes per logical byte. Peak daemon RSS rose from 355 to 379 MB. Both builds passed six index checks and eight scoped searches after a cold reopen. The final build recovered an interrupted store in 5.15 seconds of index-job time. [Paired run and recovery][bulk] | Run the original 50 GB fixture and full workload under [#65][i65]. |
| [#179][i179] Original user turn | Closed. Pi, Codex, Claude Code and Hermes returned the bound text and source range using the same Linux binary. An independent read verified each range. The controls created zero Consult jobs. The common download repeated all four checks with zero Consult jobs and zero external model calls. It also passed the two #189 range and replay checks. [Historical controls][capture] · [Candidate readback][host-routes] · [#189][range-replay] · [Same-source CI][source-ci] | Release asset checks continue under [#28][i28]. |
| [#180][i180] Unattended Grill and correction | On RC2 (`cf018d04`), Pi adopted revision 154 and applied correction 190. Its task after three native compactions passed both inputs using 28,644 of 60,000 tokens. In the separate cross-host case, Codex retrieved correction 122 and passed 3/5 checks using 40,108 of 40,000 tokens. An earlier Codex trial passed 5/5 using 52,918 of 40,000 tokens. Local replay later reduced three tool requests to two, with zero model calls. [RC2 results][rc2-workflow] · [Earlier trials][trials] · [Earlier Codex failure][codex] · [Local replay][codex-replay] · [Host tools][p185] | Confirm both workflows on the common candidate. The cross-host consumer must apply the correct revision and scope, pass all five behavior checks and stay within budget. |
| [#181][i181] Frozen quality inputs | The candidate-source observers checked all 60 tasks in 120 Direct and Consult arms. Direct and Consult each admitted 27 tasks and refused 33 on the original authority records. V02 also lacked a predecessor. CI repeated four controls. These runs produced zero model answers or human scores. [Common-candidate preflight][frozen-inputs] · [Reference driver][p184] · [Earlier analysis][preflight] | Preserve the 60-case denominator. Obtain the missing authorized inputs and V02 prerequisite. Measure paired answers and costs. The 54 earlier anonymous answers need human blind scoring. |
| [#182][i182] Shared Linux candidate | [Workflow 46926679031, artifact 15636321955][artifact] supplied commit `5415c93301d4374f5dc56e69e67b9aff56af9291`. The merge on `main` (`bf21d029`) has the same tree. The freeze receipt records the ZIP, tar.gz and installed executable hashes. [Freeze receipt][frozen] · [Main CI][main-ci] | Keep #65, #26, #27 and #28 on this download. Record the remaining scale, quality and release results against its executable hash. |
| [#193][i193] Configuration reads after a large-store restart | On k0005, both binaries held 6,987 file descriptors at first status under the raised limit. On the common candidate three config status requests reached EOF at 10.00 seconds each. The fourth returned the active configuration in 4.16 seconds. [Original observations][i193] | Verify config status and effective-config reads during maintenance on the fixed executable and the sealed k0005 store. |

## Checks on the common candidate

| Issue | Candidate results and remaining work |
| --- | --- |
| [#65][i65] Production scale and recovery | RC2 k0005 stopped at its volume guard. A separate RC2 process read 1,359,617 lexical rows and 999,963 vectors after restart, with 10,205,098 lexical rows and 37 vectors outstanding. The common candidate first read an earlier checkpoint with watermarks 22,528 and 14,336. It then reopened k0005, matched both RC2 watermarks and four original records, found an empty queue and stopped normally. Both historical generations remain intact. Finish and publish the first generation. Verify physical data, 100,000 historical edits, three 100-client intervals, memory profiles, backlog, disk use and recovery. [K5 and earlier-point readback][scale-now] · [Configuration reads][i193] · [Earlier A5][a5] · [Scale specification][scale] |
| [#26][i26] Installation and upgrade | The download passed the clean Pi rehearsal, upgrade, rollback, uninstall and recovery of historical data. Four host guides preserved the existing user files. Seven Grill/Editor examples ran with local responses. Nine installation and archive blocks, eight operator blocks, five independent patch reads, two cgroup checks and three low-space cases passed. Three public synthetic inputs exercised GB10 text, 4,096-dimensional embeddings and reranking. The guide inventory covers 154 links and 71 code blocks. Complete original-scale acceptance through #65. Large-store configuration reads remain open under [#193][i193]. [Candidate guide checks][guides] · [Package checks][frozen] · [Earlier upgrade and restore][install] |
| [#27][i27] Product quality | The common package passed four single-host routes, four alternate hint settings, four terminal sessions and four cross-host routes with local responses. Same-source CI passed all 16 CallerAdapter/AgentRunner combinations. The earlier Consult runs matched 0/27 expected statuses. Measure real paired quality, authority, negations, coverage, irrelevant material, caller and external usage, and latency. Retain all 60 cases, 10 intent pairs and 54 answers for blind review. [Host results][host-routes] · [Frozen input decisions][frozen-inputs] · [Scoring rules][quality] |
| [#28][i28] Release and final readback | The candidate passed the nine-step Pi rehearsal, both wall-clock tests and ten controlled product regressions. A fresh SQLite conversion matched all 29 table digests. Replaying the historical conversion reproduced the exact #191 input. Recovery, empty-store import, duplicate import, two identical exports and two cold reads preserved 27,511 commits and 1,687,022 revisions. Complete the 24-row matrix after scale and quality acceptance. Publish the tag and checksums, then reinstall from the release asset and verify persisted data. [Rehearsal and clocks][frozen] · [Controlled regressions and original migration][release-now] · [Archive recovery][migration] · [Earlier rehearsal][rehearsal] · [Release conditions][release] |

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
[range-replay]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/189
[codex-replay]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7345821824
[source-ci]: https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46926679031/job/143623382027
[i193]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/193
