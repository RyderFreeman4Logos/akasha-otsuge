# Remaining release work

As of 1 January 2027, eight issues remain open. Linux candidate `31e4e0bd` failed all three 50 GB steady workloads. Release is blocked. [Package and hashes][dec31-pkg] · [Scale results][dec31-scale] · [24 release criteria](acceptance-matrix.md) · [Previous checklist][history]

| Issue | Verified | Work to finish |
| --- | --- | --- |
| [#65][i65] Scale and recovery | On `31e4e0bd`, all 16 cold queries passed. Independent readback found all 34,936 acknowledged originals across three 30-minute runs with 100 clients. At 512 MiB, 17,947 writes completed within the interval and write P95 was 7.637 s. All profiles had gaps in simultaneous resource sampling. [Three profiles and burst][dec31-scale] | Meet every minute's throughput floors, including 600 durable writes, with write P95 at most 5 s. Verify the delegated limit and whole service during steady load, burst and overload. Test 512 MiB, 1 GiB and 2 GiB on the same package. Repeat independent readback, cold recovery and index repair. Keep the [history timeout and retry][hist]. [Criteria][scale] |
| [#180][i180] Unattended Grill and correction | The [scripted check][dec31-pkg] on `31e4e0bd` exercised correction and resume through compaction. On RC2 (`cf018d04`), Pi applied the correction after three compactions with 28,644 of 60,000 tokens. A separate Codex turn used 40,108 of 40,000 tokens and passed three of five checks. [Model trials][model] · [Group correction][group] | Verify unattended decisions, verbal correction and cross-host recall on the release candidate with real models. Verify scope and revision on both inputs and pass all five checks within the preset budgets. Report main and external usage separately. |
| [#181][i181] Frozen evaluation inputs | On `31e4e0bd`, [60 tasks and 120 arm registrations][dec31-pkg] yielded 27 eligible pairs and 33 with missing inputs. V02 also lacks its predecessor. Historical Consult runs matched 0 of 27 expected statuses. Of these, 25 recorded `INVALID_ARGUMENT` and two ended in `PROTOCOL_INVALID`. The old records cannot identify each failing operation. [Input results][inputs] · [Recount][diagnosis] · [Diagnostics][p184] | Recover missing authority and V02's predecessor from the original sources. Retain denials wherever provenance is unavailable. Run eligible Direct and Consult pairs and report all 60 tasks. |
| [#27][i27] Product quality | The [shared candidate][dec31-pkg] passed 16 host routes and 16 hosted contract pairs. These controls used local responses. The historical blind packet contains 54 anonymous answers. [Earlier host results][hosts] | Obtain human blind scores. Measure paired answers, scope, negations, coverage, irrelevant output, token usage and latency across the frozen tasks and ten intent pairs. [Scoring rules][quality] |
| [#26][i26] Installation and upgrade | On `31e4e0bd` the first Claude terminal setup failed. The [full rerun][dec31-pkg] used two read-only Python helpers from that commit and passed 16 lifecycle checks and nine guide examples. | Repeat the package checks for the chosen release build and finish the original-scale dependency in #65. |
| [#28][i28] Release and final readback | Upgrade, Linux rehearsal and two real-time tests passed on [`31e4e0bd`][dec31-pkg]. The [original migration][migration] on `95e746a9` preserved 27,511 commits and 1,687,022 revisions in two independent stores. | Repeat migration and both exports on the chosen package. Complete the 24 criteria, publish the tag and checksums, reinstall from the release asset and read back persisted data. [Release conditions][release] |
| [#182][i182] Shared candidate | [Workflow 53020534380][dec31-pkg] produced artifact `18353612022` for `31e4e0bd`. Its scale results block release. | After the fixes qualify, freeze one main commit and build it once. Record the workflow, artifact and hashes. Use those bytes for scale, installation, quality and release checks. |
| [#221][i221] Scratch space | Temporary writers were retired after the [three profiles and burst][dec31-scale]. Two later local diagnostics verified their archives before removing loose journals. [Space receipts][space-receipts] | Verify cleanup on success and interruption. Recheck mounts, ownership, locks and retention before reclaiming remaining snapshots or release files. Keep the original corpus, both historical generations and unresolved recovery copies. |

Use each issue for interim measurements. Update the checklist and matrix together when a release decision changes.

[history]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/9bf79197e1a7709a96b85902d6b7970a060a7958/docs/plan/todo.md
[dec31-pkg]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-8264240580
[dec31-scale]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-8266255871
[space-receipts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/221#issuecomment-8268705893
[model]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7344579843
[inputs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7395053070
[diagnosis]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7348122460
[p184]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/184
[hosts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7395324501
[migration]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7398111206
[group]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/215
[hist]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7405078192
[quality]: ../spec/09.md#4-质量评测的通过条件
[scale]: ../spec/08.md
[release]: ../spec/09.md#7-完成证据
[i26]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26
[i27]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27
[i28]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28
[i65]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65
[i180]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180
[i181]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181
[i182]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182
[i221]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/221
