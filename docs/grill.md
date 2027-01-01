# Auto-Grill

Auto-Grill explores a question against an explicit, bounded set of original
source spans. Configure three roles using one installed CLI or a mixture of
supported executors. Each call gets a fresh context and the existing native
authentication; no additional text/embedding/reranker endpoint is required.

```toml
[executors.existing]
kind = "codex"
binary = "/path/to/supported/codex"
native_home = "/path/to/existing/profile"

[access]
read_roots = ["/path/to/existing/profile", "/path/to/project"]

[grill]
interviewer = "existing"
expert = "existing"
reviewer = "existing"
max_questions = 4
max_rounds = 2
max_runner_starts = 8
max_tokens = 128000
```

For mixed execution, define another enabled executor and select it for a role.
Each role uses that executor's model, thinking arguments and timeout. See the
[configuration contract](configuration.md) for native profile and version rules.
Pi and Hermes require their installed Akasha adapter; installation in a disposable
profile is sufficient for isolated testing. No fallback is implicit.

For unattended adoption of eligible decisions, the owner can select automatic review on the intended daemon.
This setting also applies to other eligible proposals. The default `policy` mode leaves working decisions in review.

```toml
[review]
mode = "automatic"
```

See the [review policy](review.md#policy-and-applicability).

## Start from the current request

In the user's turn, call `akasha_decision` in Pi or Hermes, or
`mcp__akasha-otsuge__decision` in Claude Code. The action captures the original
message and verified source spans. It uses that message as the question unless
you supply `query`.

```json
{"action":"grillme","project":"cache-reports"}
```

Pass the returned `resume_action` to the same tool. It contains the
`answers` action and the original `invocation_id` as `grill_invocation`.
Keep that value for `choose`. Each follow-up checks the original call and
user message on the current branch. A new user message ends this flow,
even if it repeats the same text.

If the job is still pending after a short wait, retry `resume_action`.
For a longer wait or an answer over 16 KiB (`output_limited`), use the
returned shell command. If the host can no longer establish the original
turn, use the authorized CLI with the job ID.

In Codex, run `akasha-otsuge current-turn` through the installed hook. Use the
returned `invocation_id` as `TURN_ID` in the regular shell. Add `--question` to
focus the discussion.

```sh
akasha-otsuge grill start TURN_ID --project cache-reports --idempotency-key design-42
akasha-otsuge grill answers design-42
```

Both `grillme` and `grill start` return a job ID and the `grill answers` argument
list in `resume_command`. Run it to wait for the latest expert and reviewer answers,
question IDs, citations, conditions and objections. Use your job ID wherever the examples
show `design-42`. The daemon checks the bound scope, each original and the grant.
For explicit original ranges, `grill run PLAN_JSON --idempotency-key ID` accepts
1–8 spans totaling up to 12 KiB and a question up to 4,096 UTF-8 bytes.

Use `job cancel JOB_ID` to stop an active discussion. To continue a terminal discussion with a saved checkpoint, run `grill resume JOB_ID --idempotency-key NEW_KEY`. If cancellation came before the first checkpoint, start again with the original inputs and a new key.

The interviewer selects a finite dependency graph in prerequisite order. Expert
and reviewer answer independently in round zero; neither sees the other's answer.
Later rounds exchange the latest answers for cross-questioning, alternatives and
checks against the supplied originals. One round means one expert/reviewer pair;
the interview consumes a separate start. Reusing one model in separate roles
does not imply statistically independent judgments.

The service checks citation identity and byte ranges, question dependencies and
output schema. These checks do not prove that a model's interpretation is true.
Unsupported statements, unresolved dependencies and disagreements remain explicit
assumptions in hypothesis candidates. A matching claim with different conditions
or kinds is still disagreement. Each candidate retains its strongest opposition
and exact original/discussion sources. Every discussion source is `auto_grill`,
and no result becomes human-confirmed from model agreement. Eligible resolved
conclusions use the configured review policy; manual review is not hardcoded.

Jobs pin configuration at admission and share a finite start/token/output budget
and the original workflow deadline across all roles. Stop reasons distinguish
resolved questions, unchanged reports (`no_new_evidence`), round/start/token or
other resource limits, cancellation and native errors. Tokens include cached input.
The shared native transport-output cap is 1 MiB, including streamed events, so
verbose hosts can reach it before the configured round limit. Native usage can
arrive after consumption, so the observed overshoot is retained
and further calls stop. This is not a provider-specific currency estimate or a
hard pre-billing quota. Runtime pause blocks new admission/claims; use job cancel
to stop an active discussion.

Prompts and completed responses are immutable source events. `job show` returns
their spans in `result.discussion` and the latest attempted prompt in
`result.attempt_prompt`; read them with `show EVENT --revision REV --range START END`.
The private checkpoint also retains exact reports and usage. Failed native calls
leave completed phases and originals available. A committed response or partial
candidate publication resumes after daemon restart without another model call or
candidate revision. A running call without a saved response fails as
`RUNNER_INTERRUPTED`; it is not silently replayed.

Cancellation stops further publication. A decision committed before a crash or
later failure can still be active. For a failed or cancelled job, `grill answers`
lists any verified earlier writes in `committed_candidates`. The same list is in
`job show` under `result`. Authority and lifecycle describe publication time.
Check the current revision before acting on it. If the checkpoint or a
publication receipt cannot be verified, `candidate_inspection_error` reports
the reason. Authorized callers still see the terminal state and any earlier
verified candidates. Treat later writes as unknown until you can verify them.

Explicit `grill resume` creates a new job from a terminal discussion, retains its
question graph and latest role answers, and links the parent. It uses a newly
authorized budget/configuration and a new job clock. The parent's clock, usage,
errors and original sources remain unchanged. Retrying an idempotency key returns
the same job; changing its plan is a conflict. Resuming an unfinished job or
changing the inherited question/evidence is rejected. New candidates are separate
proposals; they never overwrite a previously reviewed or edited record.

[Acceptance evidence][source-mvp018] includes real Pi and
Pi/Codex samples, precise source identities and the retained failures.

## Record an agent's working decision

Read the question ID and compare both recommendations. Choose a cited
decision from the `expert` or `reviewer` and explain why it fits.
In the same native tool, replace `START_ID` with the `grill_invocation`
from the original `resume_action`.

```json
{"action":"choose","grill_invocation":"START_ID","question_id":"format","role":"expert","reason":"Operators can import this format directly."}
```

The equivalent CLI command uses the job ID.

```sh
akasha-otsuge grill choose design-42 format expert --reason 'Operators can import this format directly.' --idempotency-key choice-42
```

The response includes the new `memory_id`, revision and authority. Its draft
keeps the selected recommendation, conditions, assumptions, strongest
objection and discussion sources. The stored reason identifies the selecting
agent's choice and the original proposal revision. The current review policy
applies to this new action. Automatic mode permits delegated adoption under the
usual domain restrictions. Manual and policy modes put this decision in review.

An active, automatically approved choice requests an index sync. This can
index other pending records and use the configured embedding provider.
A candidate stays in review without requesting a sync. Before relying on
search, run the returned `resume_command` (`akasha-otsuge job show SYNC_JOB_ID`)
with the returned `sync_job_id` and wait for success. The ID identifies the job even if it later
fails. If the receipt contains `sync_error` or the job fails or is cancelled,
the choice is still saved. Run `akasha-otsuge index sync --idempotency-key NEW_KEY`
and follow that job.

Replaying the same key and input keeps the original selection. If it is still
active and has no sync job, replay requests one, including for choices made
before upgrading. Replaying a superseded choice never starts a fresh sync.
A competing selection
for the same scoped question and original inputs conflicts, including after
`grill resume`. In the user's correction turn, use `correct` or `decision correct`
with the returned ID and its current revision. See
[Apply a correction from the current conversation](editor.md#apply-a-correction-from-the-current-conversation).
The correction schedules index sync for later searches. Its receipt includes the new revision and sync state. [Search and index progress](retrieval.md)

### Correct a resolved question

Automatic policy can adopt the expert and reviewer decisions for a resolved
question. In `grill answers JOB_ID`, `correction_groups` lists the two roles'
current claims, IDs and revisions. A group includes an active working choice
for the same question and original inputs, including one made before
`grill resume`. Review the listed decisions. To correct all of them together,
pass the complete group as `grill_group` to the native `correct` action.
For the CLI, capture a fresh `TURN_ID` in the correction turn.
`--correction-group` outputs just the named group as JSON.

```sh
group=$(akasha-otsuge grill answers design-42 --correction-group format) &&
akasha-otsuge decision correct TURN_ID --grill-group "$group" \
  --claim 'Use TSV for operations spreadsheets and JSON for application clients.' \
  --idempotency-key correct-format-group-42
```

Keep the selected group for retries. Its target revisions record what you reviewed.
The daemon checks the named job's immutable publications and the current
revision of every listed decision before committing one patch and scheduling
index sync. The receipt lists each target's authority and lifecycle. Manual
review produces candidates. A newer pending edit, a retired role or a changed
scope can make a group unavailable. A stale group returns `REVISION_CONFLICT`;
read the current decisions again before applying a new correction.

This lookup also works for authorized, existing local discussions using their saved
question graph and role publications. It covers the role decisions of the named
job and its shared working choice. On a resumed discussion, `parent_job_id`
identifies the previous discussion. Check its answers for earlier role decisions
that may still be active. Review their current revisions separately before
correcting them. Use the single-ID command for an individual decision.

<!-- Source links for the Linux archive -->
[source-mvp018]: <benchmarks/results/mvp018/README.md>
