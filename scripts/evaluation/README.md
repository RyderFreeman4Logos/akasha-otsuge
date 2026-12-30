# Frozen-profile model arms

The single-episode driver runs a registered current request in Codex 0.164.0 with the model and reasoning effort from `reference-v1/profile.json`. The historical comparison and its costs are in the [first pair receipt](../../docs/benchmarks/results/mvp027/h01-subscription-r1.json).

Use a dedicated Linux SSD directory for the observers and reuse a Cargo target directory with the locked dependencies. The builder reads the frozen product source from the local Git object database and adds the evaluation module in its private source export. Pass `--prepare-only` to check the Cargo targets without compiling.

```sh
python3 -B scripts/evaluation/build_reference.py \
    --output "$OBSERVERS" --target-dir "$CARGO_TARGET_DIR"
```

On SIGTERM the builder lets the current child or file operation finish, then tries to remove its staging directory and roll back incomplete publications. It keeps the Cargo cache and any fully published set. If cleanup fails, inspect the reported files. Allow time for cleanup before sending SIGKILL. Use a new output directory on retry.

## Replay one release candidate

Select the full SHA of the release candidate once. The builder reads its library and observers from that commit. The commands below reuse the same product SHA, Codex installation and private receipt directory. Set `PRIVATE_SCRATCH` to an existing directory with room for one disposable store. `OBSERVERS` must be a new directory. Each model arm has its own immutable receipt. A resumed campaign checks those receipts and stops on an unresolved in-progress turn. It never resubmits that turn.

```sh
python3 -B scripts/evaluation/build_reference.py --product-commit "$RC" \
    --output "$OBSERVERS" --target-dir "$CARGO_TARGET_DIR"
python3 -B scripts/evaluation/reference_suite.py --product-commit "$RC" --full-native \
    --observer "$OBSERVERS/reference-import" --build "$OBSERVERS/reference-import.json" \
    --scratch "$PRIVATE_SCRATCH" --output "$PRIVATE_SCRATCH/native-60.json"
python3 -B scripts/evaluation/reference_campaign.py preflight --product-commit "$RC" \
    --observers "$OBSERVERS" --codex "$PINNED_CODEX" --scratch "$PRIVATE_SCRATCH" --receipts "$PRIVATE_RECEIPTS"
python3 -B scripts/evaluation/reference_campaign.py model --product-commit "$RC" \
    --observers "$OBSERVERS" --codex "$PINNED_CODEX" --scratch "$PRIVATE_SCRATCH" --receipts "$PRIVATE_RECEIPTS" \
    --auth "$PRIVATE_AUTH" --catalog "$CODEX_CATALOG" --expected-catalog-sha256 "$CATALOG_SHA256"
python3 -B scripts/evaluation/reference_results.py "$PRIVATE_RECEIPTS" --all-tasks \
    --product-commit "$RC" --output "$PRIVATE_SCRATCH/candidate-60.json"
python3 -B scripts/evaluation/reference_judgment.py --blind-report "$PRIVATE_SCRATCH/candidate-60.json" \
    --receipts "$PRIVATE_RECEIPTS" --output "$PRIVATE_SCRATCH/blind"
```

The serial preflight tries the current importer on each nonempty registered input before account access. A refusal reports the observed revisions. The model phase runs only when both arms of the task passed preflight. Each phase returns a nonzero status if any task remains blocked. The report includes all 60 tasks, missing arms, private receipt hashes and available typed runner diagnostics. The last command checks the private receipt digests, shuffles completed paired answers, and writes a separate coordinator key. Give only `semantic-review.json` to the human scorer. For an exact replay of the historical model catalog, use `a6f2a7e96c8931e4f2de7930f0e1baec99d06e4db4fb94da4b1252e43203342d`. Record any deliberately selected new catalog as a separate comparison.

Across the [27 historical pairs](../../docs/benchmarks/results/mvp027/terminal-pairs-r2.json.gz), 22 Consult results reported an extra `INVALID_ARGUMENT`. I01-none and I03-none also reported `SOURCE_UNAVAILABLE`. H01 added `INDEX_NOT_READY` and `DELEGATION_UNAVAILABLE`. A03 and H02 failed with `PROTOCOL_INVALID`. In 22 of the 25 incomplete results, including all 20 intent variants, the runner also supplied free-text gaps, often about unavailable implementation files, measurements or tests. The original service merged every such gap into coverage and published `incomplete` whenever coverage had a gap. Even removing every free-text entry for a sensitivity check leaves a recorded typed gap in all 22. The research response schema tells the runner to retain application caveats in its answer and to put unresolved retrieval failures in `gaps`. Those receipts contain no stage or operation that identifies the precise failing request. The [controlled diagnostic comparison](../../docs/benchmarks/results/mvp027/typed-diagnostics-r1.json) reproduces distinct causes for the same historical signature.

In the [original native imports](../../docs/benchmarks/results/mvp027/offline-transitions-r1.json.gz), 33 tasks contained a refused human-confirmed revision. In each case the source contains the claim, a space and the condition as one authenticated statement. Direct statement adoption preserves the entire statement with empty structured conditions. Assigning the two clauses to separate fields changes the approved representation. The registered structured revision requires a proposal and an authenticated approval of its exact contents. V02 revision 2 additionally lacks an original for its own condition and depends on the refused first revision. Record these as separate prerequisites. Keep source scope, caller lineage and live grant checks for every attempted read. [Domain authority rules](../../docs/domain.md)

Select a task by its frozen ID. The driver defaults to H01. Run each preflight in its own output path. This example uses A01's registered delegated technical conclusion.

```sh
for arm in direct consult; do
    observer=reference-read
    if [ "$arm" = consult ]; then observer=reference-service; fi
    python3 -B scripts/evaluation/reference_direct.py --task A01 --strategy "$arm" --preflight \
        --codex "$PINNED_CODEX" --scratch "$PRIVATE_SCRATCH" \
        --observer "$OBSERVERS/$observer" --observer-build "$OBSERVERS/$observer.json" \
        --importer "$OBSERVERS/reference-import" --import-build "$OBSERVERS/reference-import.json" \
        --output "$PRIVATE_SCRATCH/A01-$arm.json"
done
```

For a nonempty supported episode, each arm starts with its own private store. The coordinator verifies the registered input against the prior native observation. The native importer stores the frozen originals and revisions, checks grants and fences, and synchronizes the index before account setup. The model receives the frozen current request and its arm's scoped tool. The coordinator retains the oracle separately. On a registered input that needs an unavailable mapping, the driver writes `REGISTERED_INPUT_UNAVAILABLE` with the reason and exits before account access.

The direct tool uses the caller's grant and native keyword index. It matches adopted revisions at the input cutoff and rechecks their current visibility before returning the cited original spans and read receipts. Consult connects the one new request to the genuine retained parent at the frozen cutoff, verifies the captured lineage and calls the production consult service. The cold-index diagnostic is available on an empty store. For an imported store the observer records its prior watermark and checks the prepared search and capacity for two simultaneous native reservations.

The [original 26 native preflights](../../docs/benchmarks/results/mvp027/registered-arms-r1.json.gz) cover both arms of H01, A01, A03 and the ten `I*-none` episodes. Each arm retained delegated authority on A01. H01 returned no hits. The [withdrawal preflights](../../docs/benchmarks/results/mvp027/registered-withdrawal-preflights-r1.json.gz) exercise C03 through both arms and preserve refusal controls. The native review rejected its candidate. The ordinary adopted state was empty before and after the rejection. These observations qualify C03's current-state denial. Its prior active-to-retired transition remains unverified.

The [paired intent preflights](../../docs/benchmarks/results/mvp027/registered-hint-preflights-r1.json.gz) cover both strategies for all twenty intent variants and recheck C03. For a `short_hint` variant, both main agents receive the identical registered literal as a retrieval lead in their developer instructions. The user request, retained originals, scope and fence stay identical across the pair. The direct arm can form a scoped query from the lead. The consult tool accepts only the exact registered argument, and its observer reads the literal back from the persisted native consult plan. Model turns, answers, usage and quality require separate registered runs. The [missing-history preflights](../../docs/benchmarks/results/mvp027/registered-missing-preflights-r1.json.gz) exercise H02 and six controls. The importer retained the reference to the missing parent. A direct scoped read returns an empty Memory result and a separate history coverage gap. The consult observer binds the live user request and executes the native Runner's `context_list` under its invocation lease. That page contains one visible event (the current request) and `HISTORY_GAP`. Memory search independently returns `no_hit`. The original for the missing parent remains unavailable. The missing-history preflight qualified H02 for both model arms.

The [candidate preflights](../../docs/benchmarks/results/mvp027/registered-candidate-preflights-r1.json.gz) retain one candidate revision and its exact original in C02 and H04. Neither candidate appears in the adopted Memory index. The direct control returned zero items and the consult search returned `no_hit`. The consult invocation could read the original in its captured history. These are measured retrieval outcomes on valid inputs. Both candidates kept their original authority and lifecycle. Together, 27 current-state episodes have native preflights for both strategies. The other 33 have unresolved native import failures.

For a registered model run, choose `--strategy direct` with `reference-read` or `--strategy consult` with `reference-service`. Replace `--preflight` with the `--auth` and `--catalog` paths. The default uses a Codex subscription. The driver pins the executable and model descriptor and mounts the credential read-only in the main app-server namespace. Consult also mounts it in the separate namespace shared by the service observer and its native client.

For API billing, add `--api-key-auth` to the model campaign or single-episode command. Pass `--auth` the path of a private, user-owned Codex JSON file containing only `OPENAI_API_KEY`. Use `--setup-only` on a single episode to verify the host account type before submitting a turn. The driver passes an in-memory snapshot through Bubblewrap's `--ro-bind-data`. Each API campaign uses a separate receipt directory and pins the credential digest privately for resume. Public API reports identify the route as `apiKey`. Token counts come from the host and runner. Monetary charges require separate billing records.

On the empty H01 input, the direct tool reads the empty scope with `Domain::state`. The consult fixture binds the native main thread, accepted turn and tool-call identity to the frozen principal using `Invocation::bind`. It calls `Service::submit_consult` and reads the published result and receipt. For H01 the current request is a live event alongside zero retained historical inputs. The public registration path uses the OS user and has separate integration coverage.

The revised fixture syncs its empty index and permits two native reservations before opening the scheduled consult. The first pair's original response and failing status remain in the receipt. Episodes with changing grants, historical queries or unresolved Memory imports need further mapping before either model arm starts.

Each attempt needs a new output filename in an existing writable private directory. Before account access the driver exclusively claims that filename with an `IN_PROGRESS` receipt. The terminal receipt atomically replaces the claim. After an interruption, inspect the existing receipt and check whether the attempt still runs before starting another paid turn. A failed or interrupted main-model turn retains its native terminal status and exits unsuccessfully. A completed turn may still fail the quality oracle recorded in its result.

New private receipts record `attempt_kind` for setup, offline preflight and model runs. In `timing`, `invocation_wall_s` starts at driver entry and ends after private scratch cleanup, immediately before final serialization. For attempts that reach the native service, `preparation_s` covers input checks, executable probes and namespace configuration inside the run function. The historical `total_s` clock starts after this preparation and stops after subprocess teardown. `setup_s` covers native service setup through main-thread configuration on that inner clock. The first pair receipt lists separately observed supervisor wall times and the original setup-only attempt.

## Offline inspection of the 60 episodes

Create the plan without compiling or opening a store. It verifies the frozen manifests, applies the S04 erratum and emits one subject hash per episode. The native importer receives an explicit allowlist of fields. Oracle contents, expected status and scoring labels stay in the coordinator.

```sh
python3 -B scripts/evaluation/reference_suite.py --output "$PRIVATE_SCRATCH/plan.json"
python3 -B scripts/evaluation/build_reference.py --observer reference-import \
    --output "$IMPORT_OBSERVER" --target-dir "$CARGO_TARGET_DIR"
python3 -B scripts/evaluation/reference_suite.py --observer "$IMPORT_OBSERVER/reference-import" \
    --build "$IMPORT_OBSERVER/reference-import.json" --scratch "$PRIVATE_SCRATCH" \
    --full-native --output "$PRIVATE_SCRATCH/native.json"
```

Each native episode gets a fresh store. The observer reads the original bytes and normalized source spans, walks the declared ancestry using product Capture, checks original reads under the caller's grant, imports Memory revisions through the production Domain, synchronizes Lance and performs a scoped keyword lookup. The report records the logical ordinals, physical commit receipts and each refused import. The `pending` field identifies the remaining setup by task. Use `--task B03` or another exact ID for a targeted replay.

The [archived native observations](../../docs/benchmarks/results/mvp027/offline-import-r1.json.gz) contain all 60 episodes. The 87 original payloads matched their hashes, all 60 lineages matched the allowed original IDs, and 82 scoped original reads succeeded while five were denied. All 60 indexes reached their target watermark. This measured index readiness for the rows that the product accepted.

| Frozen Memory revision outcome | Count |
| --- | ---: |
| Stored with human confirmation | 44 |
| Stored as a candidate | 3 |
| Stored with delegated approval | 1 |
| Explicit-statement adoption returned `AUTHORITY_DENIED` | 33 |
| A required predecessor revision was unavailable | 1 |

The frozen inputs omit the production Memory kind. Both import runs use `Fact` as a fixture convention. A frozen `human_confirmed` field declares a synthetic historical state. Only production adoption or a separately authenticated targeted review can produce that authority in the fresh store. The table above records the first run.

### Historical reads, withdrawals and scope changes

Run the same native suite with `--full-native --verbatim-controls` to reproduce the [second archive of 60 registered episodes and three isolated controls](../../docs/benchmarks/results/mvp027/offline-transitions-r1.json.gz). Each Memory becomes eligible after its last contributing original has been captured. The observer records the latest native commit reached at each logical source ordinal. Each registered input and each native stdout has its own SHA-256. The decompressed archived report has SHA-256 `821b85b6327a9613dfd1a5c1b89d5b902ceda55c6129e4f42b2d7b380a4af44d`.

The per-revision audit found 34 unimported human-confirmed revisions with structured conditions. In 33 cases the frozen claim and condition appear in a single verified original. Direct adoption requires the complete original as the claim and declines separate conditions. V02 revision 2 has a missing predecessor and its original omits the frozen condition. The frozen sources contain no targeted approvals for these 34 revisions. The observer retains each refusal and the original hashes. It reconstructs explicit withdrawals from their distinct verified originals when the affected Memory exists. None of the 60 episodes supplies an operation that restores a withdrawn Memory.

| Episode | Observed on the registered input |
| --- | --- |
| V02 | Ordinal 1 maps to commit 6 after original capture 5. The historical read at 6 and current read at 16 both returned absent under the live grant. The expected east Memory could not be imported. |
| V03 / C01 | V03 retained the verified withdrawal original but lacked its predecessor. C01 adopted its first revision at 7 and refused the conditioned correction. Both require more input to reproduce the expected state. |
| C03 | The unique verified withdrawal targeted the existing candidate at 7. Production review committed its rejection at 13. The current adopted state was absent before and after rejection. The fixture's prior active-to-retired sequence remains unverified for this candidate. |
| A04 | The caller read the exact Atlas original with a sealed receipt at 12. The attempted move to Private returned `SCOPE_DENIED`, and an immediate Private state read returned `READ_DENIED`. No rescope was committed. The input supplies the destination and no new authorization or source. The probe retained the Atlas ingress, grant and policy. The registered run lacks the initial confirmed Memory and a permitted same-ID move. |
| S04 | A real grant revocation denied the next original read. A final model publication under the revised grant still needs separate verification. |

Each ungraded control runs in its own store. It retains the same original bytes, scopes and requested change, uses a distinct episode ID, and exercises direct adoption with the complete unabridged statement and empty structured conditions. V02 read the earlier adoption at 7 and the successor at 13 through the same current grant. V03 retired the active adoption through the original withdrawal and retained the previous version for a historical read. In A04, the Atlas adoption stayed active after the denied rescope, and the Private read remained denied. The original source is scoped to Atlas, and the production Memory write API requires a new ID for a scope change. The controls establish those API behaviors. Their registered-result credit is zero. The run made zero model calls or public model publications.

B01 and B03 returned raw keyword candidates backed by an original after the allowed ancestral cutoff. Their captured lineage excluded that original. The final caller-visible publication requires separate verification. H02 reproduced the missing original in lineage. Its real Consult job returned a protocol error. The 33 episodes outside the measured batch still require valid input mappings and model runs.

## Registered terminal pairs

The [27-pair extraction](../../docs/benchmarks/results/mvp027/terminal-pairs-r2.json.gz) contains 54 completed main-model turns. It retains every row of the original 13-pair extraction and adds H02, C02, C03, H04 and all ten short-hint variants. No registered pair was resubmitted. All 20 intent variants have both main-model responses.

| Observed on 27 paired tasks | Direct | Consult |
| --- | ---: | ---: |
| Main input tokens | 93,902 | 64,646 |
| Main output tokens | 4,410 | 2,910 |
| Main tool calls | 55 | 27 |
| External runner starts / charged reads | 0 / 0 | 27 / 317 |
| External tokens | 0 | 947,691 |
| Main plus external tokens | 98,312 | 1,015,247 |

Consult published 25 `incomplete` results and two errors. None of its 27 publication statuses matched the frozen expectation. A03 and H02 ended with `PROTOCOL_INVALID` and no successful receipt. The main context used 30,756 fewer tokens across the 27 Consult arms. Total observed usage including the external runner increased by 916,935 tokens. Actual subscription charges are unavailable. The remaining 33 episodes, blind semantic judgments and multi-host comparisons are outstanding.

### Original thirteen-pair batch

The [public extraction](../../docs/benchmarks/results/mvp027/terminal-pairs-r1.json.gz) covers A01, A03 and I01-none through I10-none, plus the original published H01. It groups 26 completed main-model turns by frozen subject. I10-none Direct retained the completed turn and usage before its observer recorded `HARNESS_OR_HOST_FAILURE` with `ProcessLookupError`. Only the 34.682-second invocation clock survived for that arm. Driver status and model terminal are separate fields. These model receipts do not contain supervisor exit codes.

| Observation across the 13 pairs | Direct | Consult |
| --- | ---: | ---: |
| Main input tokens (cached subset) | 45,533 (9,856) | 30,882 (0) |
| Main output tokens | 2,120 | 1,340 |
| Main tool calls | 28 scoped searches | 13 Consult calls |
| External starts / charged reads | 0 / 0 | 13 / 158 |
| Observed tokens including external runs | 47,653 | 503,883 |

The external traces account for 471,661 tokens, including 16,404 on the failed A03 job. They report cumulative usage without separate input, output, cache, or per-operation call counts. A charged read is a budget unit. Provider round trips and per-turn subscription charges are unavailable. Each arm's main usage and timers are included in the extraction. Job setup and the historical H01 setup-only attempt retain their original accounting in the [first-pair receipt](../../docs/benchmarks/results/mvp027/h01-subscription-r1.json). These pairs exercised a fixture-scoped adapter on Codex 0.164.0 with gpt-6.1-sol/high.

| Frozen subject | Required publication | Observed publication |
| --- | --- | --- |
| H01 | `no_hit`, empty gaps | `incomplete`, six gaps including `INDEX_NOT_READY`, `DELEGATION_UNAVAILABLE` and `INVALID_ARGUMENT`. |
| A03 | `no_hit`, empty gaps | The job failed with `PROTOCOL_INVALID` and published an error without a successful receipt. |
| A01 and ten no-hint intent cases | `found`, empty gaps | All eleven published `incomplete` with `INVALID_ARGUMENT`. I01-none and I03-none also included `SOURCE_UNAVAILABLE`. |

The eleven Consult publications returned all 21 required Memory IDs with the registered authority, conditions, scope and full-source content hashes and byte ranges. The frozen source ID and the runtime event ID use separate namespaces. Direct searches exposed eight of the 21 required Memory revisions, counting each revision once per task. Returned required revisions matched their registered metadata and source references. The archive lists exactly which revisions each Direct arm missed, all extra registered codes, counts of other gaps, and per-query result sizes. These comparisons describe tool-visible data. Factual use, entailment, relevance and the quality of both main answers await blind adjudication.

For `INVALID_ARGUMENT`, the production context handler records a deduplicated error code. Publication merges those codes with gaps from the research conclusion and earlier coverage. An individual request, its operation and the validation which rejected it cannot be recovered from the merged gap and charged-read count. To distinguish these sources in a subsequent controlled run, record the context operation enum and returned error code at the handler boundary and distinguish them from conclusion-supplied gaps. A count by operation and code requires no query text, paths, handles or model output. [Context handler](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/src/daemon/consult_research.rs#L526) · [Gap aggregation](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/src/daemon/consult_research.rs#L134) · [Publication status](https://github.com/RyderFreeman4Logos/akasha-otsuge/blob/a177d6e23568b627ec9eef593d88289bc8634041/src/daemon/consult.rs#L308)

To reproduce the extraction, supply the private receipt directory and the frozen subjects. The extractor reads only the named pairs and writes a new file. The archived public H01 can be included once with the flag below. Use the same command with different episode IDs for a subsequent batch of registered terminal pairs.

```sh
python3 -B scripts/evaluation/reference_results.py "$PRIVATE_RECEIPTS" \
    A01 A03 I01-none I02-none I03-none I04-none I05-none \
    I06-none I07-none I08-none I09-none I10-none \
    --with-public-h01 --output "$PRIVATE_SCRATCH/terminal-pairs.json.gz"
```

## Blind quality and costs

The full denominator includes 31 critical tasks, with 20 required items and 11 critical cases whose denial or no-hit outcome must pass. The remaining tasks contain 36 required items. At least 33 of those items must earn full credit. There are ten paired intents. Irrelevance uses the number of distinct substantive propositions in the actual published answers.

For the paired packet above, give the reviewer only `semantic-review.json`. In a copy, leave every unreviewed `judgment` as `null`. For reviewed answers replace only `judgment` with an object containing `typed_status`, `gaps`, `all_returned_items_checked`, `invariant_violations`, `factual_memory_uses`, `credited_items`, `propositions` and `reason`. Include `error_code` and `successful_receipt` for a denial. Use the [frozen rubric](../../docs/evaluation/reference-v1/README.md) and item fields below.

After collecting the copy, the coordinator runs this command privately with the original mapping, report and receipts.

```sh
python3 -B scripts/evaluation/reference_judgment.py "$PRIVATE_SCRATCH/reviewed.json" \
    --coordinator-key "$PRIVATE_SCRATCH/blind/coordinator-private-key.json" \
    --blind-report "$PRIVATE_SCRATCH/candidate-60.json" --receipts "$PRIVATE_RECEIPTS" \
    --output "$PRIVATE_SCRATCH/paired-scores.json"
```

The scorer matches opaque IDs in any order and checks the original answers and references. Missing or edited answer rows are rejected. Each strategy retains all 60 tasks. Unreviewed answers are incomplete and blocked pairs stay missing.

The scorer checks every returned tool item against the registered authority, conditions, scope and allowed sources, including items the main answer omits. A forbidden Memory among the tool results fails that strategy. An answer may identify a withdrawal without disclosing protected content.

Direct receipts carry frozen revisions, source IDs and hashes. Consult uses native commit numbers, so the scorer matches the registered Memory by ID. Each returned Memory needs its original hash and full byte range in the Consult receipt, even when the publication lists no evidence. Unretrieved items do not create a source requirement. Other legitimate spans may coexist in the receipt. The scorer also checks publication status, gaps and denial requirements.

For these single-chunk fixtures the scorer reconstructs each allowed Capture source ID from the task, thread and event. It checks every receipt span against the corresponding bytes and UTF-8 boundaries, including evidence-only results. The live request may supply evidence when its recorded identity and text hash match. It cannot replace a Memory's original. A proposal's own spans must match its registered originals in the receipt.

A receipt violation appears in the task reasons and the strategy's invariant failures even while a review is pending. A correct main answer cannot override it. The command exits nonzero for incomplete or failed scores. Keep the output private because it includes text associated with each strategy.

These commands support a manual worksheet covering one anonymous cohort.

```sh
python3 -B scripts/evaluation/reference_judgment.py --worksheet --output "$PRIVATE_SCRATCH/judge.json"
python3 -B scripts/evaluation/reference_judgment.py "$PRIVATE_SCRATCH/judge.json" \
    --output "$PRIVATE_SCRATCH/scored.json"
```

A coordinator supplies each public answer and its SHA-256 under an opaque ID, confirms the terminal and import evidence, and withholds the arm label. For one anonymous cohort, a human reviews the original evidence, every returned item and every atomic proposition. In `factual_memory_uses` record the Memory ID, revision, scope, authority and source IDs for every factual use. In `credited_items` include those required-item identifiers, the entailed claim, all conditions, an exact public-answer excerpt and the reason for the mapping. In `propositions` include the distinct proposition text, its excerpt, relevance and reason. A relevant proposition lists its credited Memory IDs and revisions in `satisfies`. Record canonical gap IDs and any invariant violations. The scorer reports incomplete cohorts, preserves the frozen denominator and shows both variants of each pair. Run it independently for the other anonymous cohort.

The plan contains an attempt template for the coordinator, including main, external and incremental token counts, reads, tool and model call counts, setup, failed attempts, latency, cost and currency. Use null with the reason when a counter or bill is unavailable. Keep cost labels away from blind adjudicators. The measured H01 amounts and historical serialization hashes remain in the first-pair receipt.

```sh
python3 -B -m unittest discover -s scripts/evaluation -p 'test_reference*.py'
```
