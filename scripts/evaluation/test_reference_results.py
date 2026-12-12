"""Structural reporting must preserve a model terminal and omit unrestricted text."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from build_reference import BASE, verify_observer
from reference_campaign import PREFLIGHT, status
from reference_judgment import blind_packet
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
                },
                registered_input_sha256=plan(self.task)["subject_sha256"],
                model_turn_accepted=False,
                model_turn_submitted=False,
            )
            target.write_text(json.dumps(row))
            self.assertEqual(
                status(target, self.task, "direct", BASE, "preflight", pins),
                PREFLIGHT["direct"],
            )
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
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "consult.json"
            self.assertEqual(
                unfinished(
                    self.task, "consult", path, BASE, self.profile, self.profile_hash
                ),
                {"driver_status": "MISSING_RECEIPT"},
            )
            raw = {
                "task_id": "A01",
                "strategy": "consult",
                "attempt_kind": "model_arm",
                "requested_product_commit": BASE,
                "status": "REGISTERED_INPUT_UNAVAILABLE",
                "model_turn_accepted": False,
                "native_import": {
                    "compiled_library_commit": BASE,
                    "exit_code": 0,
                    "refused_revisions": [{"error": "AUTHORITY_DENIED"}],
                },
            }
            path.write_text(json.dumps(raw))
            pending = unfinished(
                self.task, "consult", path, BASE, self.profile, self.profile_hash
            )
            self.assertEqual(
                pending["refused_revision_counts"], {"AUTHORITY_DENIED": 1}
            )
            with self.assertRaisesRegex(ValueError, "mixed-product"):
                unfinished(
                    self.task,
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
