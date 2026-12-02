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

Memory kind and scope cannot change through this operation. A broader scope
requires a separately authorized proposal. Imported authority/approval fields
are rejected; even a direct operator patch uses machine-edit provenance. Use
the [review commands](review.md) for explicit human confirmation. A rollback is
a new patch against the current head, preserving all earlier revisions.

## Apply a correction from the current conversation

After a user corrects a working choice, call `akasha_current_turn({})`
in Pi or Hermes, `mcp__akasha-otsuge__current_turn({})` in Claude Code, or
`akasha-otsuge current-turn` through the installed Codex hook. Save the result
as `turn.json` in a private working directory. Its `invocation_id` identifies
this captured call, including when an earlier message had identical text.

Use the earlier `grill choose` result or `memory export` as `choice.json`.
If needed, [search by topic in the project scope](retrieval.md#commands) and
export the applicable decision. Check the original text and source spans from
the current turn before applying the correction.

```bash
set -euo pipefail
memory=$(jq -er '.data.memory_id // .data.revision.key.id' choice.json)
akasha-otsuge memory export "$memory" > before.json
jq -e '.data | select((.text | length) > 0 and (.sources | length) > 0) | .sources' turn.json > sources.json
```

This template changes the claim when its existing conditions still apply.
Update stale conditions according to the user's correction and keep unverified
engineering qualifications in `assumptions`. Check the rationale against the
corrected decision.

```bash
set -euo pipefail
turn=$(jq -er '.data.invocation_id | split("/") | last' turn.json)
claim='Use TSV with a key/value header for the operations spreadsheet and JSON for application clients.'
jq --arg claim "$claim" --slurpfile source sources.json '
  .data | {scope: .record.draft.scope,
    changes: [{memory_id: .revision.key.id, expected_revision: .revision.commit_seq,
      draft: (.record.draft | .claim = $claim | .source_spans += $source[0])}],
    reason: $claim, evidence: $source[0], expires_at_ms: ((now + 3600) * 1000 | floor)}' \
  before.json > patch.json
key="correct-${turn}"
akasha-otsuge memory patch patch.json --idempotency-key "$key" | jq -e '.data.commit_seq'
akasha-otsuge patch show "$key" > patch-audit.json
```

Keep the saved patch and key for retries. If the target revision changed,
export it again and review the new head before preparing a new patch.

### Use the corrected decision in later work

Save the decision scope in the project’s private working directory. Submit an index sync for this correction.

```bash
set -euo pipefail
job=$(jq -er '.data.job_id' call.json)
sync="sync-${job#consult/}"
jq -e '.data.record.draft.scope' before.json > scope.json
akasha-otsuge index sync --idempotency-key "$sync" | jq -er '.data.id'
akasha-otsuge job show "$sync" | jq -c '.data | {state,error}'
```

After sync succeeds, a later agent can search by topic with the project’s `scope.json`.
A native Consult uses the scope of its own host binding.
Use a fresh key for a new lookup. If the job is queued or running, repeat the `job show` command.

In Codex with separate approvals for `search` and `job show`, a compound Bash block can return `DAEMON_UNAVAILABLE`.
Use two standalone shell calls with your scope file and a fresh key.
For example, first run `akasha-otsuge search 'spreadsheet' --scope /absolute/scope.json --idempotency-key lookup-42`.
Then run `akasha-otsuge job show lookup-42 --check-selected` as its own call. Read the records in `result.output` when the job succeeds.

```bash
set -euo pipefail
akasha-otsuge search 'spreadsheet' --scope "$PWD/scope.json" \
  --idempotency-key "lookup-$(date +%s%N)" > lookup.json
akasha-otsuge job show "$(jq -er '.data.id' lookup.json)" --check-selected | jq -c '
  .data | if .state == "succeeded" then (.result.output | fromjson |
    {status,coverage,memories:[(.rules[],.items[]) | .memory | {id:.revision.key.id,
      authority:.record.authority, draft:(.record.draft | {claim,conditions,assumptions})}]})
  else {state,error} end'
```

On `STALE_RECALL`, sync the index and search again with fresh keys. The check covers the original selections. To discover additions since that search, including after a `no_hit`, run a fresh lookup against the updated index.
Apply the matching decision to its intended consumer. For the example above, check both the spreadsheet and the application client.
See [search scope and coverage](retrieval.md#query-and-authority).

## Ask a configured Runner to investigate

An admitted Consult that fails still has a bound invocation. The Editor can
read the original user message within that capture boundary. If the host
returned an error before admission, resolve the error and retry the host tool.

With the current call and target files above, use a configured named
[executor](configuration.md). This example assumes an executor named `editor`.

```bash
set -euo pipefail
job=$(jq -er '.data.job_id' call.json)
akasha-otsuge job show "$job" > bound.json
jq --slurpfile bound bound.json --rawfile turn correction.txt '
  .data | {invocation_id: $bound[0].data.consult_plan.invocation_id,
    executor: "editor", targets: [{memory_id: .revision.key.id,
      expected_revision: .revision.commit_seq}], feedback: $turn,
    expires_at_ms: ((now + 3600) * 1000 | floor)}' before.json > feedback.json
akasha-otsuge editor run feedback.json --idempotency-key "investigate-${job#consult/}" > editor.json
editor_job=$(jq -er '.data.id' editor.json)
akasha-otsuge job show "$editor_job"
```

Use `job cancel "$editor_job"` to cancel an investigation. When the Editor
applies a patch, `patch show "$editor_job"` returns its audit record.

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
