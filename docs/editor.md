# Evidence-bound memory editing

The editor investigates a reported problem through a configured native Runner.
It can propose a new memory revision, open a review, or report a non-memory cause.
The daemon checks evidence, scope, current permissions and expected revisions
before publishing a patch. Original source records are immutable.

## Export and submit a patch

For feedback in a host session, start with
[the current conversation](#apply-a-correction-from-the-current-conversation).

```sh
akasha-otsuge memory export MEMORY_ID
akasha-otsuge memory patch patch.json --idempotency-key correction-1
akasha-otsuge patch show correction-1
```

`memory export` returns the latest proposal and its `revision.commit_seq`. This
can be a pending candidate. Copy its complete `record.draft` and edit only the
intended fields. Set `expected_revision` to the exported revision. Supply a
future Unix-millisecond expiry and verified source spans. Each span identifies
an event, immutable revision, SHA-256 and exact byte range. A patch needs 1–32
evidence spans, a nonempty reason of at most 4,096 bytes, and 1–8 distinct targets;
the complete patch is limited to 64 KiB. Every draft must cite patch evidence.

All changes, adoption/review records, audit and derived-work outbox entries commit
atomically. A stale target returns `REVISION_CONFLICT` without partial changes;
an expired new patch returns `PATCH_EXPIRED`. The same key and exact input reuse
the original receipt even after expiry or a policy change, subject to current
permission. A different input under that key returns `IDEMPOTENCY_CONFLICT`.
New generic patches and conversational corrections use separate provenance.
Retry through the original command. Older single corrections and generic
patches with identical input shared a binding and remain indistinguishable.
Restart the daemon during upgrade before using the new correction command.

Memory kind and scope cannot change through this operation. A broader scope
requires a separately authorized proposal. Imported authority/approval fields
are rejected; even a direct operator patch uses machine-edit provenance. Use
the [review commands](review.md) for explicit human confirmation. A rollback is
a new patch against the current head, preserving all earlier revisions.

## Apply a correction from the current conversation

Use the `memory_id` and current `revision` from the Grill choice or a fresh
[recall](#use-the-corrected-decision-in-later-work). Supply the complete revised
claim, preserving any parts the user left unchanged.

In the user's correction turn, call `akasha_decision` in Pi or Hermes, or
`mcp__akasha-otsuge__decision` in Claude Code. The action captures the
correction directly.

```json
{"action":"correct","memory_id":"report-format","revision":42,"claim":"Use TSV for the operations spreadsheet and JSON for application clients."}
```

In Codex, run `akasha-otsuge current-turn` via the installed hook in the
correction turn. Use the returned `invocation_id` as `TURN_ID` in the regular
shell. An earlier capture still identifies its original turn.

```sh
akasha-otsuge decision correct TURN_ID MEMORY_ID --revision 42 \
  --claim 'Use TSV for the operations spreadsheet and JSON for application clients.' \
  --idempotency-key correct-format-42
```

The daemon appends the original correction as evidence, checks the expected revision and current grant, and enqueues index sync. The command waits for sync and reports the resulting revision, authority, and sync state. The review policy applies to the edit. To change conditions or assumptions, pass the complete replacement list for each changed field, for example `--qualifiers '{"conditions":["Operations spreadsheet only"]}'`. The native decision tool accepts the same `qualifiers` object. Omitted lists retain their values. An empty list clears that field. Use a full patch to change the validity period. A stale revision returns `REVISION_CONFLICT`. If index sync could not start, the command reports the committed revision, `sync_state: not_queued` and the scheduling error. Repeat the same input and key when capacity returns. A follow-up read error includes the last known sync state only if the daemon can still authorize the original turn and patch. If that check fails, the CLI withholds the receipt. Retry with the same inputs and key once access is restored. Repeating the correction can replace one failed or stale sync job. If both attempts fail, the receipt reports `sync_recovery: new_index_sync`. Run `akasha-otsuge index sync --idempotency-key NEW_KEY` with a fresh key and follow that job to completion.

For a native correction with `sync_pending`, run the returned `resume_command`
to check the existing job. Repeat the check while it is queued or running.
If it later fails, retry `akasha-otsuge decision correct TURN_ID MEMORY_ID
--revision ORIGINAL_REVISION --claim ORIGINAL_CLAIM --idempotency-key PATCH_ID`
with the receipt’s `invocation_id` and `patch_id`. Preserve the original
`--qualifiers` if supplied. For a pending group correction, use the returned
`replay_command` if the sync fails or is cancelled. It passes `--grill-group ORIGINAL_GROUP`
alongside the original memory ID and revision. Omitting that pair selects the
first target, which can differ from the one you corrected. Replay keeps the
committed revision and can enqueue one replacement sync. If both attempts
failed, the suggested repair key stays the same across replays. Use a fresh
key if that repair also fails.

For a shared Grill correction, pass `action: "correct"`, the new `claim` and the complete `grill_group` from `grill answers` to the decision tool. The group supplies each target’s ID and expected revision. Each target keeps its own evidence and qualifiers unless the correction replaces those qualifiers. The CLI can take the group directly. [Correct a resolved question](grill.md#correct-a-resolved-question)

### Use the corrected decision in later work

After compaction or in a new session, recall the current revision before
applying a remembered decision. In Pi, Hermes or Claude Code, use the same
decision tool with `{"action":"recall","project":"cache-reports","query":"spreadsheet export format"}`.
For the CLI, use a fresh key.

```sh
akasha-otsuge decision recall 'spreadsheet export format' --project cache-reports --idempotency-key lookup-43
```

If the project already has a search scope file, pass it directly. The lookup uses the file's project, branch and session under the current grant.

```sh
akasha-otsuge decision recall 'topic from the task' --scope scope.json --idempotency-key lookup-44
```

For a pending recall, run `akasha-otsuge decision result SEARCH_JOB_ID` with
the returned `job_id`. It waits for the existing search and returns the same
compact fields. On `WAIT_TIMEOUT`, repeat the command with that ID.

The command waits for search and checks that each selected revision is still applicable under the current grant before returning its claim, scope, conditions and assumptions. Use a fresh key to include newly indexed decisions. If a selected revision has changed, the command returns `STALE_RECALL`. Use the current claim where its scope and conditions apply, then verify each affected consumer. A revision with `origin: memory_edit` may retain assumptions from the earlier discussion. Use its `source_spans` to read exact evidence when an assumption conflicts with the current claim. Run `akasha-otsuge show EVENT_ID --revision REVISION --range START END` using the four values in that span. Historical receipts remain available through `receipt replay`. See [search coverage](retrieval.md#query-and-authority).

## Ask a configured Runner to investigate

For an investigation that needs model or code analysis, supply the Editor with the verified invocation ID, the feedback, a named executor, target IDs with their expected revisions, and a future expiry in milliseconds. Save these fields as `feedback.json`.

```sh
job_id=$(
  akasha-otsuge editor run feedback.json --idempotency-key investigate-42 |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["data"]["id"])'
)
akasha-otsuge job show "$job_id"
```

Use `job cancel JOB_ID` to cancel an investigation. When the Editor applies a patch, `patch show JOB_ID` returns its audit record.

Use an existing verified invocation. Its identity, workspace and scope come from
the stored Caller binding; feedback cannot replace them. The job pins the
current execution configuration and adoption policy. Explicit target IDs let
the Runner expand those exact memories; original and code reads retain existing
read-root and workspace protections. Executor revocation and current permissions
are checked again before publication, including after restart.

The report distinguishes memory error, stale conditions, retrieval gap,
execution error (Agent misuse), unrelated code defects, environment, changed
requirements and insufficient evidence.
Only memory error/stale conditions may carry a patch. Its targets must have been
expanded, and every cited span must have been read by this investigation. An
incomplete/conflicting report forces review even in automatic mode. The daemon
also retains its own tool failures, truncated originals/context reads, workspace
changes and history-page gaps, plus child-investigation gaps and conflicts.
A Runner cannot omit these to gain automatic adoption. A later output-budget
failure does not erase a limitation already observed during the operation.
A report of
insufficient evidence opens review without inventing a revision; a non-memory
cause produces a report without changing memory.

Model work runs outside the writer transaction. A durable validated response
checkpoint permits restart to finish publication without rerunning the model;
patch receipt reuse prevents duplicate revisions after a crash during commit.
Investigation gaps survive the checkpoint. An older checkpoint without that
coverage record requires review for a pending patch; an already committed patch
still reuses its original immutable receipt.
The original execution deadline remains in force. An interrupted invocation
without that checkpoint fails as `RUNNER_INTERRUPTED` and requires an explicit
new investigation. Inspect both job status and patch audit: a committed effect
remains recorded even if a later job completion/deadline check fails.

Automatic activation follows [the existing policy](review.md); protected human
decisions/preferences/procedures require review. Current searches filter replaced
revisions immediately, before the derived index catches up. Pending candidates
preserve the previous active revision. Historical state and delivered receipt
bytes remain available under current access checks.

This patch protocol replaces drafts. [Outcomes](outcomes.md) preserve execution
links and [incidents](incidents.md) admit configured investigations through this
same Editor. Notification delivery remains the separate MVP-023 scope.

Controlled cases, crash recovery and a real native investigation are described
in [the acceptance record][source-editor-acceptance].

<!-- Source links for the Linux archive -->
[source-editor-acceptance]: <benchmarks/editor-acceptance.md>
