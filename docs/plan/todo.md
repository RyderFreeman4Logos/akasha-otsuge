# Remaining release work

At the December 2 engineering milestone, all 24 requirements still need release checks on one Linux package. [Acceptance matrix](acceptance-matrix.md) · [Full checklist and run history at 41eabef](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/41eabef8e7fde1fe350508e2f782a9e8c10eb909/docs/plan/todo.md)

## Engineering milestones and remaining work

| Issue | Verified | Remaining |
| --- | --- | --- |
| [#178](https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/178) Bulk indexing | Closed after [#186][p186]. The 65,536-source candidate ran 3.75× faster. Process writes fell from 9.02 to 4.45 bytes per logical byte. Peak daemon RSS rose from 355 to 379 MB. Both builds passed six index checks and eight scoped searches after a cold reopen. The final build recovered an interrupted store in 5.15 seconds of index-job time. [Paired run and recovery][bulk] | Run the original 50 GB fixture and full workload under [#65][i65]. |
| [#179][i179] Original user turn | Closed. Pi, Codex, Claude Code and Hermes returned the bound text and source range using the same Linux binary. An independent read verified each range. The controls created zero Consult jobs. [Four native controls][capture] | Repeat the four-host regression on the release package. |
| [#180][i180] Unattended Grill and correction | [#185][p185] merged at `a399753`. Its [final PR checks](https://github.com/RyderFreeman4Logos/akasha-otsuge/actions/runs/46849913990) passed. Pi adopted a model’s choice, then applied a conversational correction through its host tool. Its later task exceeded the 60,000-token limit after three native compactions. Codex applied revision 316 and passed all five behavior checks using 52,918 tokens against a 40,000-token limit. [Original decision][grill] · [Earlier Codex failure][codex] · [Current trials and limits][trials] | Use the host tools on the common package. Run Pi through adoption, correction, three compactions and a fresh task. Run the separate Pi-to-Codex case. Check the resulting code, original bytes, scope, revision and delegated authority within each frozen budget. |
| [#181][i181] Frozen quality inputs | The driver kept all 60 tasks. Each arm admitted 27 and recorded 33 unavailable authorized inputs. V02 also lacks a predecessor. The 120 admission receipts used zero model calls. [Driver][p184] · [Input and error analysis][preflight] | Document the missing authorizations and V02 prerequisite. Keep all cases. Compare Direct and Consult on the common package and report each result and cost. The 54 anonymous answers still need human blind scoring. |
| [#182][i182] Shared Linux candidate | [#184][p184], [#185][p185] and [#186][p186] have merged. Each component result retains its own revision. | Select one immutable commit on `main`. If this checklist merges before the freeze, use its merge commit. Select a successful public Linux CI run on that commit. Verify the package’s `SOURCE_COMMIT` and hashes. Record the full commit, workflow run and artifact IDs, download link, archive SHA-256 and executable SHA-256. Reuse that download for all four issues below. |

## Checks on the common candidate

| Issue | Acceptance still due |
| --- | --- |
| [#65][i65] Production scale and recovery | Finish indexes for the original 50 GB and verify physical data after cold reopen. Run 100,000 historical edits and the 100-client workloads, including latency, backlog, scope and revision checks. Measure the three memory profiles, budget changes, disk use, crash recovery and low-disk handling. The older A5 run stopped with `INDEX_INTERRUPTED`. A cold reopen verified 500,621 lexical rows and 313,259 vectors, an empty queue and four original source ranges. The original data and both historical file generations are retained. [Scale specification][scale] · [A5 cold readback][a5] |
| [#26][i26] Installation and upgrade | Verify original-scale acceptance through #65. Exercise clean install, four host guides, history-preserving upgrade, rollback, uninstall and restore on the candidate download. [Prior package and dependency][install] |
| [#27][i27] Product quality | Use all 60 frozen cases and 10 intent pairs. Record authority, scope, retraction, negations, coverage, irrelevant material, caller tokens, external usage and latency. All 27 earlier Consult runs missed the expected status. Preserve original failures, all 54 unscored anonymous answers and the frozen scoring rules. [Scoring requirements][quality] · [Admission and original answers][preflight] |
| [#28][i28] Release and final readback | Link all 24 rows to results for the same commit and binary. Verify the nine-step workflow, four-host combinations and wall-clock tests. After acceptance, publish the tag and checksums, download the release asset, repeat installation and verify persisted data. [Release conditions][release] · [Earlier package checks][rehearsal] |

Record interim measurements, failures and resumes on the issue that owns the run. Update this checklist and the matrix together when the candidate is frozen or release acceptance changes. [Release coordination][i182]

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
[grill]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/153#issuecomment-7305986771
[preflight]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/27#issuecomment-7337420671
[a5]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/65#issuecomment-7338986169
[install]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/26#issuecomment-7306975814
[rehearsal]: https://github.com/RyderFreeman4Logos/akasha-otsuge/issues/28#issuecomment-7303380239
[quality]: ../spec/09.md#4-质量评测的通过条件
[scale]: ../spec/08.md
[release]: ../spec/09.md#7-完成证据
