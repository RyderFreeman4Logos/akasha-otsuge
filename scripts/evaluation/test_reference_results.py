"""Structural reporting must preserve a model terminal and omit unrestricted text."""

import json
import unittest
import tempfile
from pathlib import Path

from reference_results import (
    direct_reads,
    structural,
    terminal_fields,
    public_diagnostics,
    unfinished,
)
from build_reference import verify_observer, BASE
from reference_campaign import PREFLIGHT, status
from reference_judgment import blind_packet
from reference_suite import (
    ERRATA_MANIFEST_SHA256,
    FROZEN_MANIFEST_SHA256,
    file_hash,
    plan,
)
from reference_suite import read_reference


class PublicResults(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        _, tasks = read_reference()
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
            pending = unfinished(self.task, "direct", path, BASE)
            self.assertEqual(pending["model_terminal"], "interrupted")
            self.assertNotIn("main_tokens", pending)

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
                unfinished(self.task, "consult", path, BASE),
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
            pending = unfinished(self.task, "consult", path, BASE)
            self.assertEqual(
                pending["refused_revision_counts"], {"AUTHORITY_DENIED": 1}
            )
            with self.assertRaisesRegex(ValueError, "mixed-product"):
                unfinished(self.task, "consult", path, "f" * 40)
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
