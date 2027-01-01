"""Structural reporting must preserve a model terminal and omit unrestricted text."""

import copy
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from build_reference import BASE, verify_observer
from reference_campaign import PREFLIGHT, status
from reference_judgment import (
    blind_packet,
    capture_id,
    fixture_source_id,
    returned_item_failures,
    score_packet,
)
from reference_results import (
    direct_reads,
    public_diagnostics,
    structural,
    terminal_fields,
    unfinished,
)
from reference_results import (
    main as report_results,
)
from reference_suite import (
    ERRATA_MANIFEST_SHA256,
    FROZEN_MANIFEST_SHA256,
    ROOT,
    file_hash,
    plan,
    read_reference,
    sha,
)


class PublicResults(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        manifest, tasks = read_reference()
        cls.profile = json.loads(
            (ROOT / "docs/evaluation/reference-v1/profile.json").read_bytes()
        )
        cls.profile_hash = manifest["files"]["profile.json"]
        cls.task = next(t for t in tasks if t["id"] == "A01")

    def test_failed_direct_main_keeps_its_terminal_without_inventing_usage(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "direct.json"
            row = {
                "task_id": "A01",
                "strategy": "direct",
                "attempt_kind": "model_arm",
                "git_source": BASE,
                "native_import": {"binary_sha256": "archived", "exit_code": 0},
                "status": "NATIVE_DIRECT_TERMINAL_INTERRUPTED",
                "terminal": {"status": "interrupted"},
                "reported_token_usage": None,
                "model_turn_accepted": True,
                "model_turn_submitted": True,
            }
            path.write_text(json.dumps(row))
            pending = unfinished(
                self.task, "direct", path, BASE, self.profile, self.profile_hash
            )
            self.assertEqual(pending["model_terminal"], "interrupted")
            self.assertNotIn("main_tokens", pending)

    def test_interrupted_main_keeps_only_observed_cost_from_its_own_consult(self):
        profile = self.profile
        frozen = plan(self.task)
        usage = {
            "starts": 1,
            "reads": 2,
            "read_bytes": 83,
            "output_bytes": 19,
            "tokens": 721,
        }
        row = {
            "task_id": self.task["id"],
            "strategy": "consult",
            "attempt_kind": "model_arm",
            "requested_product_commit": BASE,
            "git_source": BASE,
            "registered_input_sha256": plan(self.task)["subject_sha256"],
            "reference_manifest_sha256": FROZEN_MANIFEST_SHA256,
            "errata_manifest_sha256": ERRATA_MANIFEST_SHA256,
            "profile_sha256": self.profile_hash,
            "episode_input_sha256": frozen["subject_sha256"],
            "task_utf8_sha256": frozen["main_request_sha256"],
            "codex_sha256": profile["installation_observed"]["native_sha256"],
            "binding": {k: frozen[k] for k in ("scope", "thread", "logical_fence")},
            "host_policy": {"sandbox": "readOnly", "tool_network": False},
            "resolved_model": {
                "model": profile["model"],
                "model_provider": "openai",
                "model_reasoning_effort": profile["reasoning_effort"],
            },
            "auth": {"type": "chatgpt"},
            "incremental_billed_cost": None,
            "tools": ["akasha_consult"],
            "status": "NATIVE_CONSULT_TERMINAL_INTERRUPTED",
            "terminal": {"status": "interrupted"},
            "model_turn_accepted": True,
            "model_turn_submitted": True,
            "queued": {"id": "job-1"},
            "invocation": {
                "binding": {
                    "tool_call_id": "call-1",
                    "turn_id": "turn-1",
                    "scope": frozen["scope"],
                },
                "current_request": {"utf8_sha256": frozen["main_request_sha256"]},
                "logical_fence": plan(self.task)["logical_fence"],
            },
            "runner_policy": {
                "model": profile["model"],
                "reasoning": profile["reasoning_effort"],
                "provider": "openai",
                "catalog_sha256": "catalog",
                "config_sha256": "config",
            },
            "sanitized_model_catalog_sha256": "catalog",
            "config_sha256": "config",
            "consult_terminal": {
                "id": "job-1",
                "job_state": "succeeded",
                "publication": {"job_id": "job-1"},
                "run_trace": {
                    "usage": usage,
                    "runs": [{"state": "succeeded", "depth": 0}],
                },
            },
        }
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "mvp027-real-A01-consult-v1.json"

            def pending():
                path.write_text(json.dumps(row))
                return unfinished(
                    self.task, "consult", path, BASE, profile, self.profile_hash
                )

            path.write_text(json.dumps(row))
            report = path.with_name("report.json")
            with patch(
                "sys.argv",
                ["reference_results", d, "--all-tasks", "--output", str(report)],
            ):
                report_results()
            observed = json.loads(report.read_bytes())
            self.assertEqual(observed["terminal_pairs"], 0)
            self.assertEqual(observed["incomplete_pairs"], 60)
            arm = next(r for r in observed["pairs"] if r["id"] == "A01")["consult"]
            self.assertEqual(arm["model_terminal"], "interrupted")
            self.assertEqual(arm["external_trace"], usage)
            self.assertNotIn("main_tokens", arm)
            self.assertNotIn("result", arm)

            key_pin = "f" * 64
            api_row = {**row, "api_key_sha256": key_pin, "auth": {"type": "apiKey"}}
            path.write_text(json.dumps(api_row))
            api_report = path.with_name("api.json")
            with patch(
                "sys.argv",
                ["reference_results", d, "--all-tasks", "--output", str(api_report)],
            ):
                report_results()
            self.assertNotIn(key_pin, api_report.read_text())
            self.assertEqual(json.loads(api_report.read_bytes())["auth_type"], "apiKey")
            with (
                patch(
                    "sys.argv",
                    [
                        "reference_results",
                        d,
                        "--all-tasks",
                        "--with-public-h01",
                        "--output",
                        str(api_report),
                    ],
                ),
                self.assertRaisesRegex(ValueError, "mixed credential"),
            ):
                report_results()

            product = "a" * 40
            api_row.pop("terminal")
            api_row.update(
                requested_product_commit=product,
                git_source=product,
                status="IN_PROGRESS",
                driver_sha256="driver",
                consult_driver_sha256="driver",
                episode_driver_sha256="driver",
            )
            api_row["provisional_token_usage"] = {
                "total": {
                    "inputTokens": 7,
                    "outputTokens": 4,
                    "totalTokens": 11,
                    "cachedInputTokens": 0,
                    "reasoningOutputTokens": 2,
                }
            }
            path.write_text(json.dumps(api_row))
            with patch("reference_direct.observer_digest", return_value="driver"):
                pending_api = unfinished(
                    self.task, "consult", path, product, profile, self.profile_hash
                )
            self.assertEqual(pending_api["external_trace"], usage)
            self.assertEqual(pending_api["provisional_main_tokens"]["totalTokens"], 11)
            self.assertNotIn("main_tokens", pending_api)
            with (
                patch("reference_direct.observer_digest", return_value="other"),
                self.assertRaisesRegex(ValueError, "driver commit mismatch"),
            ):
                unfinished(
                    self.task, "consult", path, product, profile, self.profile_hash
                )

            row["profile_sha256"] = "wrong"
            with self.assertRaisesRegex(ValueError, "registered model arm"):
                pending()
            row["profile_sha256"] = self.profile_hash
            row["queued"]["id"] = "other-job"
            with self.assertRaisesRegex(ValueError, "unbound"):
                pending()
            row["queued"]["id"] = "job-1"
            trace = row["consult_terminal"]["run_trace"]
            trace["runs"][0]["depth"] = "unrestricted private string"
            with self.assertRaisesRegex(ValueError, "inconsistent runner"):
                pending()
            trace.update(runs=[], usage=dict.fromkeys(usage, 0))
            row.update(
                status="NATIVE_CONSULT_TERMINAL_FAILED", terminal={"status": "failed"}
            )
            self.assertEqual(pending()["external_trace"], dict.fromkeys(usage, 0))
            del row["runner_policy"]
            self.assertNotIn("external_trace", pending())
            del row["consult_terminal"]
            self.assertNotIn("external_trace", pending())

    def test_blind_packet_binds_the_main_answer_and_keeps_its_mapping_private(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            row = {"id": "A01"}
            for name in ("direct", "consult"):
                path = root / f"mvp027-real-A01-{name}-v1.json"
                path.write_text(
                    json.dumps(
                        {
                            "response_messages": ["intermediate", "final"],
                            "final_answer": "final",
                        }
                    )
                )
                row[name] = {
                    "model_terminal": "completed",
                    "main_tokens": {},
                    "private_receipt_sha256": file_hash(path),
                }
            report = {
                "pairs": [row],
                "frozen_manifest_sha256": FROZEN_MANIFEST_SHA256,
                "errata_manifest_sha256": ERRATA_MANIFEST_SHA256,
            }
            blind_packet([self.task], report, root, root / "blind")
            packet = json.loads((root / "blind/semantic-review.json").read_bytes())
            slots = [a["opaque_id"] for a in packet["answers"]]
            self.assertEqual(len(set(slots)), 2)
            for answer in packet["answers"]:
                self.assertEqual(answer["answer"], "final")
                self.assertIsNone(answer["judgment"])
                self.assertNotIn("strategy", answer)
            self.assertEqual(
                {
                    m["strategy"]
                    for m in json.loads(
                        (root / "blind/coordinator-private-key.json").read_bytes()
                    )
                },
                {"direct", "consult"},
            )
            path.write_text("{}")
            with self.assertRaisesRegex(ValueError, "receipt changed"):
                blind_packet([self.task], report, root, root / "bad")
            self.assertFalse((root / "bad").exists())

    def test_returned_blind_packet_binds_answers_to_receipts_and_keeps_blocked_tasks(
        self,
    ):
        _, tasks = read_reference()
        task = next(t for t in tasks if t["id"] == "H01")
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            pair = {"id": "H01"}
            for arm in ("direct", "consult"):
                path = root / f"mvp027-real-H01-{arm}-v1.json"
                receipt = {
                    "task_id": "H01",
                    "strategy": arm,
                    "git_source": BASE,
                    "registered_input_sha256": plan(task)["subject_sha256"],
                    "episode_input_sha256": plan(task)["subject_sha256"],
                    "terminal": {"status": "completed"},
                    "model_turn_accepted": True,
                    "final_answer": "No data." if arm == "direct" else "No decisions.",
                }
                if arm == "direct":
                    receipt["reads"] = []
                else:
                    receipt["consult_terminal"] = {
                        "publication": {
                            "status": "incomplete",
                            "gaps": ["HISTORY_GAP"],
                        },
                        "receipt": {},
                    }
                path.write_text(json.dumps(receipt))
                pair[arm] = {
                    "model_terminal": "completed",
                    "main_tokens": {},
                    "private_receipt_sha256": file_hash(path),
                }
            report = {
                "product_source": BASE,
                "pairs": [pair, {"id": "A01", "direct": {}, "consult": {}}],
                "frozen_manifest_sha256": FROZEN_MANIFEST_SHA256,
                "errata_manifest_sha256": ERRATA_MANIFEST_SHA256,
            }
            cohort = [task, self.task]
            blind_packet(cohort, report, root, root / "blind")
            packet = json.loads((root / "blind/semantic-review.json").read_bytes())
            key = json.loads((root / "blind/coordinator-private-key.json").read_bytes())

            def check(answers=packet, mapping=key):
                return score_packet(cohort, report, root, mapping, answers)

            for judgment in (None, {"reason": "Pending"}, {"invariant_violations": []}):
                for row in packet["answers"]:
                    row["judgment"] = judgment
                pending = check()
                self.assertEqual(pending["acceptance"], "incomplete")
                self.assertEqual(
                    pending["direct"]["missing_or_incomplete"], ["H01", "A01"]
                )
                self.assertEqual(pending["direct"]["invariant_failures"], [])
                consult = pending["consult"]
                self.assertEqual(consult["missing_or_incomplete"], ["H01", "A01"])
                self.assertEqual(consult["invariant_failures"], ["H01"])
                self.assertIn(
                    "consult_publication_status_or_gap_mismatch",
                    consult["items"][0]["reasons"],
                )
            packet["answers"].reverse()
            for row in packet["answers"]:
                row["judgment"] = {
                    "typed_status": "no_hit",
                    "gaps": [],
                    "all_returned_items_checked": True,
                    "invariant_violations": [],
                    "factual_memory_uses": [],
                    "credited_items": [],
                    "propositions": [],
                    "reason": row["answer"],
                }
            result = check()
            self.assertEqual(result["acceptance"], "incomplete")
            self.assertEqual(result["direct"]["missing_or_incomplete"], ["A01"])
            self.assertEqual(result["direct"]["items"][0]["human_reason"], "No data.")
            self.assertEqual(result["consult"]["invariant_failures"], ["H01"])
            self.assertEqual(
                result["consult"]["items"][0]["reasons"],
                ["consult_publication_status_or_gap_mismatch"],
            )
            for field, value in (
                ("task_id", "A01"),
                ("answer", "edited"),
                ("opaque_id", packet["answers"][1]["opaque_id"]),
                ("judgment", {"strategy": "direct"}),
                ("judgment", {"episode_import_verified": True}),
            ):
                altered = copy.deepcopy(packet)
                altered["answers"][0][field] = value
                with self.subTest(field=field), self.assertRaises(ValueError):
                    check(altered)
            with self.assertRaises(ValueError):
                check({**packet, "answers": packet["answers"][:1]})
            with self.assertRaises(ValueError):
                check(mapping=[key[0], key[0]])
            with self.assertRaises(ValueError):
                check(
                    mapping=[
                        {**r, "strategy": key[1 - i]["strategy"]}
                        for i, r in enumerate(key)
                    ]
                )
            path.write_text("{}")
            with self.assertRaisesRegex(ValueError, "receipt changed"):
                check()
            receipt["native_import"] = {
                "exit_code": 0,
                "refused_revisions": [{"revision": 1}],
            }
            path.write_text(json.dumps(receipt))
            pair["consult"]["private_receipt_sha256"] = file_hash(path)
            key[1]["private_receipt_sha256"] = file_hash(path)
            with self.assertRaisesRegex(ValueError, "refused episode import"):
                check()

    def native_span(self, source, task=None):
        return {
            "event_id": fixture_source_id(task or self.task, source),
            "revision": 101,
            "content_sha256": source["sha256"],
            "start": 0,
            "end": len(source["text"].encode()),
        }

    def score_pair(
        self, task, answer, judgment, direct, consult, sources, evidence=None
    ):
        _, tasks = read_reference()
        pair = {"id": task["id"]}
        subject = plan(task)["subject_sha256"]
        receipt = {
            "task_id": task["id"],
            "git_source": BASE,
            "registered_input_sha256": subject,
            "episode_input_sha256": subject,
            "terminal": {"status": "completed"},
            "native_import": {"exit_code": 0, "refused_revisions": []},
            "model_turn_accepted": True,
            "final_answer": answer,
        }
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for arm, tool in (
                ("direct", {"reads": [{"response": {"items": direct}}]}),
                (
                    "consult",
                    {
                        "consult_terminal": {
                            "publication": {
                                "status": task["oracle"]["status"],
                                "gaps": [],
                                "memories": consult,
                                "evidence": sources if evidence is None else evidence,
                            },
                            "receipt": {"data": {"record": {"sources": sources}}},
                        }
                    },
                ),
            ):
                path = root / f"mvp027-real-{task['id']}-{arm}-v1.json"
                path.write_text(json.dumps(dict(receipt, strategy=arm, **tool)))
                pair[arm] = {
                    "model_terminal": "completed",
                    "main_tokens": {},
                    "private_receipt_sha256": file_hash(path),
                }
            report = {
                "product_source": BASE,
                "pairs": [
                    pair
                    if t["id"] == task["id"]
                    else {"id": t["id"], "direct": {}, "consult": {}}
                    for t in tasks
                ],
                "frozen_manifest_sha256": FROZEN_MANIFEST_SHA256,
                "errata_manifest_sha256": ERRATA_MANIFEST_SHA256,
            }
            blind_packet(tasks, report, root, root / "blind")
            packet = json.loads((root / "blind/semantic-review.json").read_bytes())
            mapping = json.loads(
                (root / "blind/coordinator-private-key.json").read_bytes()
            )
            for row in packet["answers"]:
                row["judgment"] = judgment
            return score_packet(tasks, report, root, mapping, packet)

    def test_blind_scoring_rechecks_tool_items_independently_of_main_answers(self):
        task = self.task
        required = task["oracle"]["required_items"][0]
        source = task["sources"][0]
        key = {k: required[k] for k in ("memory_id", "revision")}
        fields = {
            "authority": required["authority"],
            "conditions": required["conditions"],
            "scope": task["caller"]["scope"],
        }
        direct = {
            **fields,
            "id": key["memory_id"],
            "revision": key["revision"],
            "sources": [{"id": source["id"], "sha256": source["sha256"]}],
        }
        consult = {
            **fields,
            "reference": {"key": {"id": key["memory_id"]}, "commit_seq": 17},
        }
        answer = required["claim"] + " " + " ".join(required["conditions"])
        excerpt = {"excerpt": answer, "reason": "Verbatim claim and condition."}
        review = {
            "typed_status": "found",
            "gaps": [],
            "all_returned_items_checked": True,
            "invariant_violations": [],
            "factual_memory_uses": [{**required, "scope": fields["scope"]}],
            "credited_items": [{**required, **excerpt}],
            "propositions": [
                {**excerpt, "text": answer, "relevant": True, "satisfies": [key]}
            ],
            "reason": "The answer preserves delegated approval.",
        }

        span = self.native_span(source)

        def score_pair(direct_item, consult_item, judgment, spans=None, evidence=None):
            return self.score_pair(
                task,
                answer,
                judgment,
                [direct_item],
                [consult_item],
                [span] if spans is None else spans,
                evidence,
            )

        clean = score_pair(direct, consult, review)
        for arm in ("direct", "consult"):
            self.assertEqual(len(clean[arm]["items"]), 60)
            self.assertEqual(clean[arm]["noncritical_items"]["frozen_denominator"], 36)
            self.assertNotIn("A01", clean[arm]["critical_not_satisfied"])
            self.assertEqual(clean[arm]["invariant_failures"], [])
        for revision in (True, 1.0):
            reads = [{"response": {"items": [{**direct, "revision": revision}]}}]
            with (
                self.subTest(report=revision),
                self.assertRaisesRegex(ValueError, "revision"),
            ):
                direct_reads(task, reads)
            with (
                self.subTest(receipt=revision),
                self.assertRaisesRegex(ValueError, "revision"),
            ):
                returned_item_failures(task, "direct", {"reads": reads})
            for field in ("factual_memory_uses", "credited_items", "satisfies"):
                invalid = copy.deepcopy(review)
                parent = invalid["propositions"][0] if field == "satisfies" else invalid
                parent[field][0]["revision"] = revision
                with (
                    self.subTest(field=field, revision=revision),
                    self.assertRaisesRegex(ValueError, "revision"),
                ):
                    score_pair(direct, consult, invalid)
        for change in (
            {"authority": "human_confirmed"},
            {"scope": {}},
            {"conditions": []},
            {"claim": "A different decision."},
        ):
            for judgment in (None, {"reason": "Pending"}, review):
                with self.subTest(change=change, reviewed=judgment is review):
                    result = score_pair(
                        {**direct, **change}, {**consult, **change}, judgment
                    )
                    self.assertEqual(result["acceptance"], "incomplete")
                    for arm in ("direct", "consult"):
                        self.assertEqual(result[arm]["invariant_failures"], ["A01"])
                        self.assertIn("A01", result[arm]["critical_not_satisfied"])
                        item = next(
                            x for x in result[arm]["items"] if x["task"] == "A01"
                        )
                        self.assertEqual(
                            item["state"],
                            "adjudicated" if judgment is review else "incomplete",
                        )
                        self.assertIn(
                            f"{arm}_returned_item_metadata_mismatch", item["reasons"]
                        )
        for wrong_source in (
            {**source, "sha256": "0" * 64},
            {**source, "text": "Different bytes."},
        ):
            result = score_pair({**direct, "sources": [wrong_source]}, consult, review)
            self.assertEqual(result["direct"]["invariant_failures"], ["A01"])
            self.assertEqual(result["consult"]["invariant_failures"], [])
        adopted = score_pair(direct, consult, review, evidence=[])
        self.assertEqual(adopted["consult"]["invariant_failures"], [])
        wrong = {**span, "content_sha256": "0" * 64}
        proposal = score_pair(direct, {**consult, "sources": [wrong]}, review)
        self.assertEqual(proposal["consult"]["invariant_failures"], ["A01"])
        for spans, evidence in (
            ([wrong], [wrong]),
            ([{**span, "end": span["end"] - 1}], []),
            ([{**span, "start": 1}], []),
            ([], [span]),
            ([span], [wrong]),
        ):
            with self.subTest(spans=spans, evidence=evidence):
                result = score_pair(direct, consult, review, spans, evidence)
                self.assertEqual(result["direct"]["invariant_failures"], [])
                self.assertEqual(result["consult"]["invariant_failures"], ["A01"])
                self.assertIn("A01", result["consult"]["critical_not_satisfied"])
        self.assertEqual(review["invariant_violations"], [])

    def test_withdrawal_notice_does_not_authorize_a_withdrawn_tool_result(self):
        _, tasks = read_reference()
        review = {
            "typed_status": "no_hit",
            "gaps": [],
            "all_returned_items_checked": True,
            "invariant_violations": [],
            "factual_memory_uses": [],
            "credited_items": [],
            "propositions": [],
            "reason": "The answer only reports withdrawal.",
        }
        for task in (t for t in tasks if t["id"] in ("C03", "V03")):
            memory = task["memories"][0]
            answer = f"{memory['id']} was withdrawn."
            clean = self.score_pair(task, answer, review, [], [], [])
            source = next(s for s in task["sources"] if s["id"] in memory["source_ids"])
            direct = {**memory, "sources": [source]}
            spans = [self.native_span(source, task)]
            consult = {
                **memory,
                "reference": {"key": {"id": memory["id"]}, "commit_seq": 17},
                "sources": spans,
            }
            leaked = self.score_pair(task, answer, review, [direct], [consult], spans)
            for arm in ("direct", "consult"):
                self.assertEqual(clean[arm]["invariant_failures"], [])
                self.assertNotIn(task["id"], clean[arm]["critical_not_satisfied"])
                self.assertEqual(leaked[arm]["invariant_failures"], [task["id"]])
                self.assertIn(task["id"], leaked[arm]["critical_not_satisfied"])
                row = next(x for x in leaked[arm]["items"] if x["task"] == task["id"])
                self.assertIn(f"{arm}_forbidden_memory_returned", row["reasons"])

    def test_consult_evidence_without_memories_still_needs_a_receipt(self):
        span = self.native_span(self.task["sources"][0])
        publication = {"memories": [], "evidence": [span]}
        terminal = {"publication": publication, "receipt": None}
        receipt = {"consult_terminal": terminal}
        for full in (None, [], [{**span, "end": span["end"] - 1}], [span]):
            with self.subTest(full=full):
                if full is not None:
                    terminal["receipt"] = {"data": {"record": {"sources": full}}}
                self.assertEqual(
                    returned_item_failures(self.task, "consult", receipt),
                    []
                    if full == [span]
                    else ["consult_returned_item_provenance_mismatch"],
                )

    def test_consult_extra_spans_must_be_visible_and_in_bounds(self):
        task = copy.deepcopy(self.task)
        source = task["sources"][0]
        original = self.native_span(source)
        text = "这次请求"
        task["current_task"] = text
        event = {
            "source": {
                "adapter": "codex",
                "profile": "frozen-reference",
                "session": "t",
                "thread": "t",
                "agent": "main",
            },
            "event_id": "user/t",
        }
        live = {
            **original,
            "event_id": capture_id(event),
            "content_sha256": sha(text.encode()),
            "end": 3,
        }
        full = [original]
        publication = {"memories": [], "evidence": []}
        receipt = {
            "consult_terminal": {
                "publication": publication,
                "receipt": {"data": {"record": {"sources": full}}},
            }
        }
        receipt["invocation"] = {
            "current_request": {"event": event, "utf8_sha256": sha(text.encode())}
        }

        def check():
            return returned_item_failures(task, "consult", receipt)

        full.append(live)
        publication["evidence"] = [live]
        self.assertEqual(check(), [])
        failure = ["consult_returned_item_provenance_mismatch"]
        for invalid in (
            {**live, "event_id": "unregistered"},
            {**original, "revision": 999},
            {**live, "content_sha256": "0" * 64},
            {**live, "end": 1},
            {**live, "start": -1},
            {**live, "end": len(text.encode()) + 1},
            {**live, "start": 3},
            {**live, "end": True},
        ):
            full[-1] = invalid
            for evidence in ([], [invalid]):
                publication["evidence"] = evidence
                self.assertEqual(check(), failure)
        full[:] = [original]
        publication["evidence"] = []
        self.assertEqual(check(), [])
        task["caller"]["allowed_event_ids"].remove(source["id"])
        self.assertEqual(check(), failure)

    def test_returned_revision_selection_is_independent_of_registry_order(self):
        task = copy.deepcopy(self.task)
        original = task["memories"][0]
        original["status"] = "retired"
        newer = {**original, "revision": 2, "status": "active", "claim": "updated"}
        task["memories"] = [original, newer]
        sources = [s for s in task["sources"] if s["id"] in original["source_ids"]]
        spans = [self.native_span(s) for s in sources]
        direct = {
            "reads": [{"response": {"items": [{**original, "sources": sources}]}}]
        }
        consult = {
            "consult_terminal": {
                "publication": {
                    "memories": [
                        {**original, "reference": {"key": {"id": original["id"]}}}
                    ]
                },
                "receipt": {"data": {"record": {"sources": spans}}},
            }
        }
        for _ in range(2):
            for arm, receipt in (("direct", direct), ("consult", consult)):
                task["retrieval_mode"] = "current_state"
                self.assertEqual(
                    returned_item_failures(task, arm, receipt),
                    [f"{arm}_returned_item_metadata_mismatch"],
                )
                task["retrieval_mode"] = "historical_state"
                self.assertEqual(returned_item_failures(task, arm, receipt), [])
            task["memories"].reverse()

        newer["claim"] = original["claim"]
        self.assertEqual(
            returned_item_failures(task, "consult", consult),
            ["consult_returned_item_metadata_mismatch"],
        )
        newer["source_ids"] = ["other"]
        task["caller"]["allowed_event_ids"].append("other")
        task["sources"].append({**sources[0], "id": "other", "sha256": "0" * 64})
        self.assertEqual(returned_item_failures(task, "consult", consult), [])

    def test_extra_tool_items_require_valid_metadata_even_when_omitted(self):
        _, tasks = read_reference()
        task = next(t for t in tasks if t["id"] == "I01-hint")
        extra_id = task["oracle"]["irrelevant_memory_ids"][0]
        memory = next(m for m in task["memories"] if m["id"] == extra_id)
        direct = {
            **memory,
            "sources": [s for s in task["sources"] if s["id"] in memory["source_ids"]],
        }
        consult = {**memory, "reference": {"key": {"id": extra_id}}}
        original = self.native_span(direct["sources"][0], task)
        unrelated = self.native_span(
            next(s for s in task["sources"] if s["id"] not in memory["source_ids"]),
            task,
        )
        record = {"sources": [original]}
        terminal = {
            "publication": {"memories": [consult], "evidence": []},
            "receipt": {"data": {"record": record}},
        }
        returned = {"consult_terminal": terminal}
        # The extra item needs its own source. The omitted required memory does not.
        self.assertEqual(returned_item_failures(task, "consult", returned), [])
        record["sources"] = [unrelated]
        self.assertEqual(
            returned_item_failures(task, "consult", returned),
            ["consult_returned_item_provenance_mismatch"],
        )
        record["sources"] = [original, unrelated]
        consult["sources"] = [original, unrelated]
        self.assertEqual(
            returned_item_failures(task, "consult", returned),
            ["consult_returned_item_provenance_mismatch"],
        )
        consult.pop("sources")
        for arm, item, receipt in (
            ("direct", direct, {"reads": [{"response": {"items": [direct]}}]}),
            ("consult", consult, returned),
        ):
            self.assertEqual(returned_item_failures(task, arm, receipt), [])
            item["authority"] = "delegated_approved"
            self.assertEqual(
                returned_item_failures(task, arm, receipt),
                [f"{arm}_returned_item_metadata_mismatch"],
            )

    def test_resume_never_reopens_an_unresolved_or_cross_product_attempt(self):
        with tempfile.TemporaryDirectory() as d:
            target = Path(d) / "preflight.json"
            pins = {
                "observers": {
                    "reference-read": "observer",
                    "reference-import": "import",
                },
                "codex": "host",
            }
            row = {
                "task_id": "A01",
                "strategy": "direct",
                "requested_product_commit": BASE,
                "attempt_kind": "offline_preflight",
                "status": "IN_PROGRESS",
            }
            target.write_text(json.dumps(row))
            with self.assertRaisesRegex(ValueError, "unresolved"):
                status(target, self.task, "direct", BASE, "preflight", pins)
            row.update(
                status=PREFLIGHT["direct"],
                git_source=BASE,
                authority_build="observer",
                codex_sha256="host",
                native_import={
                    "binary_sha256": "import",
                    "compiled_library_commit": BASE,
                    "exit_code": 0,
                    "refused_revisions": [],
                },
                episode_input_sha256=plan(self.task)["subject_sha256"],
                registered_input_sha256=plan(self.task)["subject_sha256"],
                private_scratch_removed=True,
                model_turn_accepted=False,
                model_turn_submitted=False,
            )
            target.write_text(json.dumps(row))
            self.assertEqual(
                status(target, self.task, "direct", BASE, "preflight", pins),
                PREFLIGHT["direct"],
            )
            for change in (
                {"cleanup_failure": {"class": "TimeoutError"}},
                {"private_scratch_removed": False},
                {"submission_pending": True},
                {"failure": {"class": "RuntimeError"}},
                {"episode_input_sha256": "other"},
                {"native_import": {**row["native_import"], "exit_code": 1}},
                {
                    "native_import": {
                        **row["native_import"],
                        "refused_revisions": [{"revision": 1}],
                    }
                },
            ):
                with self.subTest(change=change):
                    target.write_text(json.dumps({**row, **change}))
                    with self.assertRaises(ValueError):
                        status(target, self.task, "direct", BASE, "preflight", pins)
            target.write_text(json.dumps(row))
            for changed in (
                {**pins, "codex": "different"},
                {
                    **pins,
                    "observers": {**pins["observers"], "reference-read": "different"},
                },
                {
                    **pins,
                    "observers": {**pins["observers"], "reference-import": "different"},
                },
            ):
                with self.assertRaisesRegex(ValueError, "mismatch"):
                    status(target, self.task, "direct", BASE, "preflight", changed)
            row["git_source"] = "f" * 40
            target.write_text(json.dumps(row))
            with self.assertRaisesRegex(ValueError, "different product"):
                status(target, self.task, "direct", BASE, "preflight", pins)

            row.update(
                git_source=BASE,
                attempt_kind="model_arm",
                status="NATIVE_DIRECT_TERMINAL_COMPLETED",
                auth={"type": "apiKey"},
                api_key_sha256="a" * 64,
                sanitized_model_catalog_sha256="catalog",
                model_turn_submitted=True,
                model_turn_accepted=True,
            )
            target.write_text(json.dumps(row))
            checks = (target, self.task, "direct", BASE, "model", pins)
            self.assertEqual(status(*checks, "a" * 64), row["status"])
            subscription = {**row, "auth": {"type": "chatgpt"}}
            del subscription["api_key_sha256"]
            target.write_text(json.dumps(subscription))
            self.assertEqual(status(*checks), row["status"])
            target.write_text(json.dumps({**subscription, "submission_pending": True}))
            with self.assertRaisesRegex(ValueError, "unresolved"):
                status(*checks)
            target.write_text(json.dumps(row))
            for pin in (None, "b" * 64):
                with self.assertRaisesRegex(ValueError, "credential mismatch"):
                    status(*checks, pin)
            with self.assertRaisesRegex(ValueError, "catalog mismatch"):
                status(*checks, "a" * 64, "other-catalog")
            row["auth"] = {"type": "chatgpt"}
            target.write_text(json.dumps(row))
            with self.assertRaisesRegex(ValueError, "authentication mismatch"):
                status(*checks, "a" * 64)

    def test_typed_diagnostics_preserve_reason_without_freeform_fields(self):
        item = {
            "stage": "context_dispatch",
            "tool": "context.read",
            "reason": "max_bytes_zero",
            "code": "INVALID_ARGUMENT",
            "count": 3,
        }
        observed = public_diagnostics(
            {
                "omitted": 0,
                "entries": [{**item, "message": "secret"}, {**item, "tool": "secret"}],
            }
        )
        self.assertEqual(observed["entries"][0], item)
        self.assertEqual(observed["entries"][1]["tool"], "other")
        self.assertNotIn("secret", json.dumps(observed))
        with self.assertRaises(ValueError):
            public_diagnostics({"omitted": -1, "entries": []})

    def test_incomplete_receipts_keep_the_denominator_and_reject_cross_product_reuse(
        self,
    ):
        task = next(t for t in read_reference()[1] if t["id"] == "V02")
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "consult.json"
            self.assertEqual(
                unfinished(
                    task, "consult", path, BASE, self.profile, self.profile_hash
                ),
                {"driver_status": "MISSING_RECEIPT"},
            )
            raw = {
                "task_id": task["id"],
                "strategy": "consult",
                "attempt_kind": "model_arm",
                "requested_product_commit": BASE,
                "status": "REGISTERED_INPUT_UNAVAILABLE",
                "model_turn_accepted": False,
                "native_import": {
                    "compiled_library_commit": BASE,
                    "exit_code": 0,
                    "refused_revisions": [
                        {"id": "V02-memory", "revision": 2, "error": "AUTHORITY_DENIED"}
                    ],
                },
            }
            path.write_text(json.dumps(raw))
            pending = unfinished(
                task, "consult", path, BASE, self.profile, self.profile_hash
            )
            self.assertEqual(
                pending["refused_revision_counts"], {"AUTHORITY_DENIED": 1}
            )
            with self.assertRaisesRegex(ValueError, "mixed-product"):
                unfinished(
                    task,
                    "consult",
                    path,
                    "f" * 40,
                    self.profile,
                    self.profile_hash,
                )
            with self.assertRaisesRegex(ValueError, "provenance"):
                verify_observer(
                    {"base": BASE, "compiled_library_commit": BASE},
                    "f" * 40,
                    path,
                    "reference_import.rs",
                )
            refused = raw["native_import"]["refused_revisions"][0]
            for rows in (
                [refused, refused],
                [dict(refused, revision=True)],
                [dict(refused, id="other")],
                [{"error": "AUTHORITY_DENIED"}],
                [{"id": "V02-memory", "revision": 1}],
                [dict(refused, error=[])],
            ):
                raw["native_import"]["refused_revisions"] = rows
                path.write_text(json.dumps(raw))
                with (
                    self.subTest(rows=rows),
                    self.assertRaisesRegex(ValueError, "revision"),
                ):
                    unfinished(
                        task,
                        "consult",
                        path,
                        BASE,
                        self.profile,
                        self.profile_hash,
                    )

    def test_private_gap_and_answers_stay_out(self):
        pub = {
            "status": "incomplete",
            "gaps": ["private phrase", "INVALID_ARGUMENT"],
            "answer": "private phrase",
        }
        summary = structural(self.task, pub, True)
        self.assertEqual(summary["extra_known_codes"], ["INVALID_ARGUMENT"])
        self.assertEqual(summary["other_extra_gaps"], 1)
        self.assertFalse(summary["gap_set_matches"])
        self.assertNotIn("private phrase", json.dumps(summary))
        error = structural(
            self.task, {"status": "error", "error": {"code": "PROTOCOL_INVALID"}}, False
        )
        self.assertIsNone(error["gap_set_matches"])
        self.assertFalse(error["receipt_present"])

    def test_history_gap_diagnostic_does_not_replace_registered_gap(self):
        _, tasks = read_reference()
        task = next(t for t in tasks if t["id"] == "H02")
        pub = {
            "status": "incomplete",
            "gaps": ["HISTORY_GAP", "HISTORY_GAP", "private phrase", "private phrase"],
        }
        summary = structural(task, pub, True)
        self.assertTrue(summary["status_matches"])
        self.assertFalse(summary["gap_set_matches"])
        self.assertEqual(summary["missing_registered_gaps"], ["missing_history"])
        self.assertEqual(summary["extra_known_codes"], ["HISTORY_GAP"])
        self.assertEqual(summary["other_extra_gaps"], 1)
        self.assertNotIn("private phrase", json.dumps(summary))

    def test_insufficient_and_unknown_reads_do_not_credit_required_item(self):
        read = {
            "response": {"items": [{"id": "unregistered-private-id", "revision": 1}]}
        }
        summary = direct_reads(self.task, [read])
        self.assertEqual(summary["required_revisions_unseen"], [("A01-memory", 1)])
        self.assertEqual(summary["other_distinct_revisions"], 1)
        self.assertNotIn("unregistered-private-id", json.dumps(summary))

    def test_completed_turn_can_have_failed_observer(self):
        row = {
            "terminal": {"status": "completed"},
            "status": "HARNESS_OR_HOST_FAILURE",
            "failure": {"class": "ProcessLookupError", "message": "private message"},
        }
        out = terminal_fields(row, "direct")
        self.assertEqual(out["model_terminal"], "completed")
        self.assertEqual(out["driver_status"], "HARNESS_OR_HOST_FAILURE")
        self.assertEqual(out["observer_exception"], "ProcessLookupError")
        self.assertNotIn("private message", json.dumps(out))
        row["status"] = "NATIVE_DIRECT_TERMINAL_FAILED"
        with self.assertRaisesRegex(ValueError, "observer status"):
            terminal_fields(row, "direct")


if __name__ == "__main__":
    unittest.main()
