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

The principal agent needs a shell with access to the daemon for `grill` and `memory patch`.
An installed Pi session can use its ordinary Bash tool. The Codex read-only hook handles Consult and follow-ups on its jobs, including cancellation.
On either host, allow the caller profile, session file and workspace in the daemon's read roots.

Create `grill.json` with `question`, `scope` and `sources`. Scope and exact source
span objects have the same format as [extraction](extraction.md). The question is
limited to 4096 UTF-8 bytes. Supply 1–8 original spans totaling at most 12 KiB;
source revisions/hashes, UTF-8 boundaries, scope and current permissions are
validated. Internal Extraction/Auto-Grill sources cannot seed a new discussion.

For a short design request in Pi, the agent calls the native `akasha_consult({})` tool in that turn.
It saves the returned JSON as `call.json` in a private working directory. In Codex, the native hook command is `akasha-otsuge consult`.
Use a daemon-authorized shell for the following commands.
This example uses the user's message as both the design question and its evidence. Set the project to the intended decision scope.

```bash
set -euo pipefail
request=$(jq -er '.data.job_id' call.json)
akasha-otsuge consult user-message "$request" |
  jq -e --arg owner "uid:$(id -u)" --arg project 'cache-reports' '
    .data | {question: .text, sources: .sources, scope: {user: $owner, project: $project}}' > grill.json
akasha-otsuge grill run grill.json --idempotency-key "grill-${request#consult/}" > run.json
job=$(jq -er '.data.id' run.json)
akasha-otsuge job show "$job" | jq -c '.data | {id,state,error}'
```

If the Consult was only for the original, the agent can cancel it with `akasha-otsuge job cancel "$(jq -er '.data.job_id' call.json)"` after saving the plan.
For more evidence or a host without this exact-turn read, use verified original spans from the [bound research result](adapters.md#consult-results-and-continuation).
When the Grill job succeeds, [record the working decision](#record-an-agents-working-decision).
To stop an active Grill, use `job cancel JOB_ID`. To continue a terminal discussion, use `grill resume JOB_ID --idempotency-key NEW_KEY`.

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

A principal agent can choose a recommendation after a successful discussion,
even when the roles disagree or retain assumptions. Read the latest expert and
reviewer outputs listed in `job show JOB_ID` with the `show` command above.
Each report's `answers[].question` identifies its question. Choose a role that
returned a `decision` for that question with at least one original citation.

`run.json` below is the saved response to `grill run` or `grill resume`. After
the job succeeds, read the latest report for the role the principal selected.
This example chooses its only source-backed decision. If the report contains
several decisions, select the question that matches the task.

```bash
set -euo pipefail
job=$(jq -er '.data.id' run.json)
role=expert
akasha-otsuge job show "$job" > discussion.json
read -r event rev start end < <(jq -er --arg role "$role" '
  [.data.result.discussion[] | select(.stage.role == $role)] | last | .output |
  [.event_id,.revision,.start,.end] | @tsv' discussion.json)
akasha-otsuge show "$event" --revision "$rev" --range "$start" "$end" |
  jq -e '.data | select(.truncated == false) | .output | fromjson' > report.json
question=$(jq -er '[.answers[] | select(.kind == "decision" and (.sources | length > 0))] |
  select(length == 1) | .[0].question' report.json)
akasha-otsuge grill choose "$job" "$question" "$role" \
  --reason 'Try this reversible option first.' --idempotency-key "choice-$job" > choice.json
```

If the original read is truncated, continue from its returned end and join
the pieces before parsing the report. Use a distinct key for each choice and
keep the same input and key for a retry.

The response includes the new `memory_id`, revision and authority. Its draft
keeps the selected recommendation, conditions, assumptions, strongest
objection and discussion sources. The stored reason identifies the selecting
agent's choice and the original proposal revision. The current review policy
applies to this new action. Automatic mode permits delegated adoption under the
usual domain restrictions. Manual and policy modes put this decision in review.

The same key and input replay the original selection. A competing selection
for the same scoped question and original inputs conflicts, including after
`grill resume`. Subsequent corrections use `memory export` and `memory patch`
on the returned ID with its current revision and the correction's original
source. See [Apply a correction from the current conversation](editor.md#apply-a-correction-from-the-current-conversation).
To make the revision available to a subsequent topic search, run
`index sync --idempotency-key ID` and wait for `job show ID` to report success.
[Search and index progress](retrieval.md)

For a resolved discussion, automatic policy can already have adopted both role
proposals for one question. `job show JOB_ID` lists their IDs and published
revisions in `result.candidates`. Export them and match the question ID in
`draft.rationale` and the role output in `draft.source_spans`. For a correction
to that shared decision, use one atomic patch with all applicable active IDs
and their current revisions. Check current adoption with `memory show` when a
newer candidate is awaiting review. [Memory editing](editor.md)

<!-- Source links for the Linux archive -->
[source-mvp018]: <benchmarks/results/mvp018/README.md>
