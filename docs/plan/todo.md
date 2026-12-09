# Remaining release work

As of 9 December 2026, seven issues remain open. The last shared Linux download is `95e746a9`. Its executable opened the original 50 GB index and completed all 16 cold queries. [Package and hashes][pkg] · [24 release criteria](acceptance-matrix.md) · [Previous checklist][history]

| Issue | Verified | Work to finish |
| --- | --- | --- |
| [#65][i65] Scale and recovery | Build `ad3bb9ec` completed the post-history sync and published both watermarks. The shared download passed the 16 cold queries. In separate one-minute trials on `b178e51` and `bcd3f17`, 100 clients completed 50 and 72 durable 4 KiB writes. Write P95 was 97.27 and 103.72 seconds respectively. [Recovery][sync] · [Cold queries][cold] · [Paired trial][pair] | Reach 600 durable writes per minute and write P95 of 5 seconds. Verify operation rates, latency and memory for 30 minutes at each required target (512 MiB and 2 GiB). Also measure the supported 1 GiB target. Exercise the 100-client burst, overload, cold recovery and index repair on the same package. Independently read back acknowledged writes. Retain the 512 MiB historical-read timeout alongside its successful retry. [History timing][hist] [Scale criteria][scale] |
| [#180][i180] Unattended Grill and correction | On RC2 (`cf018d04`), Pi used the corrected decision after three compactions with 28,644 of 60,000 tokens. The separate Codex turn used 40,108 of 40,000 tokens and passed three of five checks. On local build `40c65d1`, Pi recorded explicit conditions and assumptions. Synthetic tests on `994ece8` covered group correction, old-store replay, revision conflicts and scope. [Model trials][model] · [Host test][correction] · [Group correction][group] | On the shared candidate, verify a real model makes the decision unattended and applies a later user correction. Verify that another host applies the corrected scope and revision on both inputs and passes all five checks within budget. |
| [#181][i181] Frozen evaluation inputs | The shared source reproduced 27 eligible pairs and 33 pairs with authority denials across 60 tasks. V02 also lacks its predecessor. Historical Consult runs matched 0 of 27 expected statuses. Of the 27, 25 recorded `INVALID_ARGUMENT` and two ended in `PROTOCOL_INVALID`. The old records cannot identify the failing operation in each case. [Input results][inputs] · [Error recount][diagnosis] · [Diagnostic change][p184] | Identify the missing authority and V02 predecessor in the original inputs. Preserve denials where provenance is unavailable. Run eligible Direct and Consult pairs with approved inputs. Keep the 60-task denominator. |
| [#27][i27] Product quality | On `95e746a9`, the installed hosts completed 16 runs with local responses (four standalone, four alternate-hint, four terminal, four cross-host). CI covered all 16 caller and runner combinations. Review materials contain 54 anonymous answers. [Host results][hosts] · [Frozen inputs][inputs] | Obtain human blind scores. Measure paired answers, scope, negations, coverage, irrelevant output, token usage and latency across the frozen tasks and ten intent pairs. [Scoring rules][quality] |
| [#26][i26] Installation and upgrade | The shared download passed the clean Pi rehearsal, four host guides, upgrade, rollback, low-space checks and elapsed-time tests. [Installation and clock results][install] | Repeat the package checks for the chosen release build and finish the original-scale dependency in #65. |
| [#28][i28] Release and final readback | The shared download converted the original 11.74 GB SQLite database. Two independent native stores preserved 27,511 commits and 1,687,022 revisions. [Migration and readback][migration] | Complete the 24 criteria, publish the tag and checksums, then reinstall from the release asset and read back persisted data. [Release conditions][release] |
| [#182][i182] Shared candidate | The previous package has a verified ZIP, archive and executable. The matrix links the published results for each tested build. [Package identity][pkg] | After the product fixes land, freeze one main commit and package that commit once. Record the workflow run, artifact, archive and executable hashes. Use those bytes for scale, installation, quality and release checks. |

Use each issue for interim measurements. Update the checklist and matrix together when a release decision changes.

[history]: https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/9bf79197e1a7709a96b85902d6b7970a060a7958/docs/plan/todo.md
[pkg]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/182#issuecomment-7395136459
[sync]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/197#issuecomment-7395125736
[cold]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/199#issuecomment-7395120948
[pair]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7404739606
[model]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7344579843
[correction]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/180#issuecomment-7402000545
[inputs]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7395053070
[diagnosis]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/181#issuecomment-7348122460
[p184]: https://github.com/RyderFreeman4Logos/akasha-otsuge/pull/184
[hosts]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7395324501
[install]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7395658020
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
