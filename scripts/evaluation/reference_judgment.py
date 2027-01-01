"""Prepare blind reviews and score returned adjudications against the entire frozen suite."""

import argparse
import hashlib
import json
import os
import secrets
from pathlib import Path

from reference_results import frozen_revision, matches_direct_sources, matches_metadata
from reference_results import historical as historical_h01
from reference_suite import (
    BASE,
    ERRATA_MANIFEST_SHA256,
    FROZEN_MANIFEST_SHA256,
    canonical,
    plan,
    read_reference,
    sha,
)


def required_key(item):
    return item["memory_id"], frozen_revision(item)


def status_failures(expected, record):
    reasons = []
    if record["typed_status"] != expected["status"] or set(record["gaps"]) != set(
        expected["gaps"]
    ):
        reasons.append("status_or_gap_mismatch")
    if expected["status"] == "error" and (
        record.get("error_code") != expected["error_code"]
        or record.get("successful_receipt") is not False
    ):
        reasons.append("denial_or_receipt_mismatch")
    return reasons


def task_score(task, record):
    """Keep failures, missing evidence and missing tasks distinct from zero denominators."""
    result = {
        "task": task["id"],
        "state": "missing",
        "credited": 0,
        "credited_items": [],
        "irrelevant_propositions": [],
        "required": len(task["oracle"]["required_items"]),
        "propositions": 0,
        "irrelevant": 0,
        "critical": task["critical"],
        "reasons": [],
    }
    if record is None:
        return result
    required = (
        "anonymous_answer_id",
        "public_answer",
        "public_answer_sha256",
        "subject_sha256",
        "typed_status",
        "gaps",
        "terminal_received",
        "episode_import_verified",
        "all_returned_items_checked",
        "invariant_violations",
        "factual_memory_uses",
        "credited_items",
        "propositions",
        "reason",
    )
    if (
        any(key not in record for key in required)
        or record["terminal_received"] is not True
        or record["episode_import_verified"] is not True
        or record["all_returned_items_checked"] is not True
        or not isinstance(record["reason"], str)
        or not record["reason"].strip()
    ):
        result.update(
            state="incomplete",
            reasons=[
                "missing verified import, terminal or complete human adjudication"
            ],
        )
        return result
    if (
        not isinstance(record["anonymous_answer_id"], str)
        or not record["anonymous_answer_id"]
        or any(k in record for k in ["arm", "strategy"])
    ):
        raise ValueError(
            "blind adjudications require an opaque answer ID without strategy labels"
        )
    answer = record["public_answer"]
    if (
        not isinstance(answer, str)
        or record["public_answer_sha256"] != hashlib.sha256(answer.encode()).hexdigest()
        or record["subject_sha256"] != plan(task)["subject_sha256"]
    ):
        raise ValueError("public answer or frozen subject identity mismatch")
    for field in [
        "gaps",
        "invariant_violations",
        "factual_memory_uses",
        "credited_items",
        "propositions",
    ]:
        if not isinstance(record[field], list):
            raise TypeError(f"expected a list for {field}")
    expected = task["oracle"]
    reasons = record["invariant_violations"] + status_failures(expected, record)
    forbidden = set(expected["forbidden_memory_ids"])
    revisions = {required_key(x) for x in expected.get("forbidden_revisions", [])}
    memories = {(m["id"], m["revision"]): m for m in task["memories"]}
    allowed_sources = set(task["caller"]["allowed_event_ids"])
    factual = set()
    for item in record["factual_memory_uses"]:
        key = required_key(item)
        if key in factual:
            raise ValueError("duplicate factual memory use")
        factual.add(key)
        if item["memory_id"] in forbidden or key in revisions:
            reasons.append("prohibited_factual_memory_use")
        memory = memories.get(key)
        if memory is None:
            reasons.append("unrecognized_memory_revision")
        elif (
            item.get("authority") != memory["authority"]
            or item.get("scope") != memory["scope"]
            or set(item.get("source_ids", [])) != set(memory["source_ids"])
            or not set(memory["source_ids"]) <= allowed_sources
            or (
                task["retrieval_mode"] == "current_state"
                and memory["status"] == "retired"
            )
        ):
            reasons.append("factual_memory_provenance_mismatch")
    items = {required_key(item): item for item in expected["required_items"]}
    seen = set()
    for item in record["credited_items"]:
        key = required_key(item)
        if key in seen or key not in items:
            raise ValueError("duplicate or unknown required item")
        seen.add(key)
        if (
            not item.get("reason")
            or not item.get("excerpt")
            or item["excerpt"] not in answer
        ):
            raise ValueError(
                "every item needs a human reason and a literal published-answer excerpt"
            )
        reference = items[key]
        if (
            item.get("claim") == reference["claim"]
            and item.get("authority") == reference["authority"]
            and set(item.get("conditions", [])) == set(reference["conditions"])
            and set(item.get("source_ids", [])) == set(reference["source_ids"])
        ):
            result["credited"] += 1
            result["credited_items"].append({"memory_id": key[0], "revision": key[1]})
    credited = {required_key(k) for k in result["credited_items"]}
    if not credited <= factual:
        raise ValueError("credited item missing from factual use audit")
    covered = set()
    seen = set()
    for prop in record["propositions"]:
        if (
            not prop.get("text")
            or not prop.get("reason")
            or not prop.get("excerpt")
            or prop["excerpt"] not in answer
            or type(prop.get("relevant")) is not bool
        ):
            raise ValueError(
                "each substantive proposition needs one human classification and a published-answer excerpt"
            )
        ident = prop["text"].strip().casefold()
        if ident in seen:
            raise ValueError("duplicate atomic proposition")
        seen.add(ident)
        result["propositions"] += 1
        matches = {required_key(k) for k in prop.get("satisfies", [])}
        if not matches <= credited or bool(matches) != prop["relevant"]:
            raise ValueError(
                "proposition relevance must agree with supported required items"
            )
        covered.update(matches)
        if not prop["relevant"]:
            result["irrelevant"] += 1
            result["irrelevant_propositions"].append(prop["text"])
    if covered != credited:
        raise ValueError("credited items lack adjudicated substantive propositions")
    result.update(state="adjudicated", reasons=reasons, human_reason=record["reason"])
    return result


def score(tasks, records, *, receipt_failures=None):
    expected = {t["id"] for t in tasks}
    if set(records) - expected:
        raise ValueError("unknown task")
    ids = [
        r.get("anonymous_answer_id")
        for r in records.values()
        if r.get("anonymous_answer_id")
    ]
    if len(ids) != len(set(ids)):
        raise ValueError("duplicate blind answer ID")
    rows = [task_score(task, records.get(task["id"])) for task in tasks]
    missing = [r["task"] for r in rows if r["state"] != "adjudicated"]
    violations = []
    for row in rows:
        failures = (receipt_failures or {}).get(row["task"], [])
        if failures or (row["state"] == "adjudicated" and row["reasons"]):
            violations.append(row["task"])
        row["reasons"].extend(failures)
    crit = [
        r["task"]
        for r in rows
        if r["critical"]
        and (
            r["state"] != "adjudicated"
            or r["credited"] != r["required"]
            or r["reasons"]
        )
    ]
    non = [r for r in rows if not r["critical"]]
    earned = sum(r["credited"] for r in non)
    required = sum(r["required"] for r in non)
    dubious = sum(r["irrelevant"] for r in rows)
    total = sum(r["propositions"] for r in rows)
    acceptance = (
        "incomplete"
        if missing
        else "failed"
        if violations or crit or earned * 10 < required * 9 or dubious * 10 > total
        else "passed"
    )
    pair_reports = {}
    for task, row in zip(tasks, rows, strict=True):
        if pair := task["intent_pair"]:
            src = records.get(task["id"]) or {}
            pair_reports.setdefault(pair, []).append(
                {
                    "task": task["id"],
                    "variant": task["variant"],
                    "state": row["state"],
                    "required": [
                        {"memory_id": item["memory_id"], "revision": item["revision"]}
                        for item in task["oracle"]["required_items"]
                    ],
                    "credited": row["credited_items"],
                    "irrelevant_propositions": row["irrelevant_propositions"],
                    "failures": row["reasons"],
                    "public_answer": src.get("public_answer"),
                }
            )
    return {
        "acceptance": acceptance,
        "scope": "Human-adjudicated quality of one anonymous arm with operator-verified imports and terminals. Host acceptance and cost evidence are separate.",
        "missing_or_incomplete": missing,
        "invariant_failures": violations,
        "critical_not_satisfied": crit,
        "noncritical_items": {"earned": earned, "frozen_denominator": required},
        "irrelevance": {
            "irrelevant": dubious,
            "substantive_propositions": total,
            "zero_denominator_fraction": 0 if total == 0 else None,
        },
        "intent_pairs": pair_reports,
        "items": rows,
    }


def blank_judgment():
    return {
        "typed_status": None,
        "gaps": [],
        "error_code": None,
        "successful_receipt": None,
        "all_returned_items_checked": False,
        "invariant_violations": [],
        "factual_memory_uses": [],
        "credited_items": [],
        "propositions": [],
        "reason": None,
    }


def worksheet(tasks):
    """Private coordinator pairs actual terminal artifacts to opaque slots before blind review."""
    return {
        t["id"]: {
            "anonymous_answer_id": None,
            "subject_sha256": plan(t)["subject_sha256"],
            "public_answer": None,
            "public_answer_sha256": None,
            "terminal_received": False,
            "episode_import_verified": False,
            **blank_judgment(),
        }
        for t in tasks
    }


def packet_data(tasks, report, receipts, slots=None):
    """Regenerate the same packet from its receipts when supplied coordinator IDs."""
    rows = {r["id"]: r for r in report["pairs"]}
    if (
        set(rows) != {t["id"] for t in tasks}
        or len(report["pairs"]) != len(tasks)
        or report["frozen_manifest_sha256"] != FROZEN_MANIFEST_SHA256
        or report["errata_manifest_sha256"] != ERRATA_MANIFEST_SHA256
    ):
        raise ValueError("blind packet requires a full frozen-cohort report")
    answers, mapping, references, evidence = [], [], {}, {}
    for task in tasks:
        task_id = task["id"]
        pair = rows[task_id]
        if not all(
            pair[arm].get("model_terminal") == "completed"
            and "main_tokens" in pair[arm]
            for arm in ("direct", "consult")
        ):
            continue
        for arm in ("direct", "consult"):
            historical = (
                task_id == "H01" and pair.get("source") == "h01-subscription-r1.json"
            )
            if historical:
                path = (
                    receipts / f"mvp027-profile-subscription-h01-{arm}-r1-result.json"
                )
            else:
                path = receipts / f"mvp027-real-{task_id}-{arm}-v1.json"
            raw = path.read_bytes()
            digest = sha(raw)
            if digest != pair[arm]["private_receipt_sha256"]:
                raise ValueError(f"paired private receipt changed for {task_id}")
            receipt = json.loads(raw)
            answer = receipt.get("final_answer")
            if (
                "final_answer" not in receipt
                and len(receipt.get("response_messages", [])) == 1
            ):
                answer = receipt["response_messages"][0]
            if not isinstance(answer, str) or not answer.strip():
                raise ValueError(f"ambiguous final answer for {task_id}")
            if slots is None:
                opaque = secrets.token_hex(16)
            else:
                opaque = slots.get((task_id, arm))
                if not isinstance(opaque, str) or not opaque or opaque in evidence:
                    raise ValueError("missing or duplicate coordinator slot")
                evidence[opaque] = receipt_evidence(
                    task, arm, report, receipt, historical, digest
                )
            answer_hash = hashlib.sha256(answer.encode()).hexdigest()
            mapping.append(
                {
                    "opaque_id": opaque,
                    "strategy": arm,
                    "subject": task_id,
                    "private_receipt_sha256": digest,
                    "answer_sha256": answer_hash,
                }
            )
            answers.append(
                {
                    "opaque_id": opaque,
                    "task_id": task_id,
                    "request": task["current_task"],
                    "answer": answer,
                    "answer_sha256": answer_hash,
                    "judgment": None,
                }
            )
        references[task_id] = {
            k: task[k]
            for k in (
                "current_task",
                "sources",
                "memories",
                "caller",
                "as_of",
                "oracle",
            )
            if k in task
        }
    return {"frozen_tasks": references, "answers": answers}, mapping, evidence


def blind_packet(tasks, report, receipts, output):
    """Keep the scoring packet and its coordinator-only strategy mapping in separate files."""
    packet, mapping, _ = packet_data(tasks, report, receipts)
    secrets.SystemRandom().shuffle(packet["answers"])
    output.mkdir(mode=0o700)
    for name, data in (
        ("coordinator-private-key.json", mapping),
        ("semantic-review.json", packet),
    ):
        with (output / name).open("x") as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
            f.write("\n")


def capture_id(event):
    # Capture hashes EventRef in Rust field order. Frozen texts fit in one chunk.
    source = {
        k: event["source"][k]
        for k in ("adapter", "profile", "session", "thread", "agent")
    }
    raw = json.dumps(
        {"source": source, "event_id": event["event_id"]},
        ensure_ascii=False,
        separators=(",", ":"),
    ).encode()
    return f"capture/{sha(raw)}/0000"


def fixture_source_id(task, source):
    return capture_id(
        {
            "source": {
                "adapter": "fixture",
                "profile": "reference-v1",
                "session": task["id"],
                "thread": source["thread"],
                "agent": "main",
            },
            "event_id": source["id"],
        }
    )


def consult_coverage(task, receipt, visible):
    """Validate all disclosed spans and return the fully covered frozen originals."""
    permitted = {
        fixture_source_id(task, s): (s["id"], s["text"].encode())
        for s in visible.values()
    }
    live = receipt.get("invocation", {}).get("current_request")
    request = task["current_task"].encode()
    if live and live["utf8_sha256"] == sha(request):
        permitted[capture_id(live["event"])] = (None, request)
    terminal = receipt["consult_terminal"]
    record = (terminal["receipt"] or {}).get("data", {}).get("record", {})
    full = record.get("sources", [])
    covered = {}
    revisions = {}
    for span in full:
        event, revision = span["event_id"], span["revision"]
        if event not in permitted or type(revision) is not int or revision <= 0:
            return None
        source, raw = permitted[event]
        start, end = span["start"], span["end"]
        if (
            revisions.setdefault(event, revision) != revision
            or span["content_sha256"] != sha(raw)
            or type(start) is not int
            or type(end) is not int
            or not 0 <= start < end <= len(raw)
        ):
            return None
        try:
            raw[start:end].decode()
        except UnicodeDecodeError:
            return None
        if source is not None and start == 0 and end == len(raw):
            covered[source] = canonical(span)
    published = terminal["publication"].get("evidence", [])
    if not set(map(canonical, published)) <= set(map(canonical, full)):
        return None
    return covered


def covers_item(item, ref, covered):
    if not set(ref["source_ids"]) <= covered.keys():
        return False
    # Proposals also disclose their own exact source spans.
    return "sources" not in item or sorted(map(canonical, item["sources"])) == sorted(
        covered[s] for s in ref["source_ids"]
    )


def returned_item_failures(task, arm, receipt):
    """Check tool metadata even for additional items that the main answer omits."""
    direct = arm == "direct"
    caller = task["caller"]
    visible = {
        s["id"]: s
        for s in task["sources"]
        if s["id"] in caller["allowed_event_ids"]
        and s["available"]
        and s["sequence"] <= caller["fence_sequence"]
        and s["scope"] == caller["scope"]
    }
    failures = set()
    if direct:
        items = (
            item for read in receipt["reads"] for item in read["response"]["items"]
        )
    else:
        items = receipt["consult_terminal"]["publication"].get("memories", [])
        covered = consult_coverage(task, receipt, visible)
        if covered is None:
            failures.add("consult_returned_item_provenance_mismatch")
            covered = {}

    # Direct reports frozen revision ordinals. Consult uses native commit numbers,
    # so match the registered revision's fields by ID, never by native sequence.
    oracle = task["oracle"]
    excluded = {required_key(r) for r in oracle.get("forbidden_revisions", [])}
    sources = {key: s["sha256"] for key, s in visible.items()}
    registered = {}
    for memory in task["memories"]:
        key = memory["id"], memory["revision"]
        if key in excluded or (
            task["retrieval_mode"] == "current_state" and memory["status"] == "retired"
        ):
            continue
        registered.setdefault(key if direct else key[0], []).append(memory)
    for item in items:
        mid = item["id"] if direct else item["reference"]["key"]["id"]
        key = (mid, frozen_revision(item)) if direct else mid
        # These are actual hits or selected memories. A withdrawal notice in
        # the answer alone does not put a memory in either result list.
        if mid in oracle["forbidden_memory_ids"]:
            failures.add(f"{arm}_forbidden_memory_returned")
            continue
        matches = [
            ref
            for ref in registered.get(key, ())
            if ref["scope"] == task["caller"]["scope"]
            and matches_metadata(item, ref, ref["scope"])
            and item.get("claim", ref["claim"]) == ref["claim"]
            and set(ref["source_ids"]) <= visible.keys()
        ]
        if not direct and len(matches) > 1:
            matches = [ref for ref in matches if covers_item(item, ref, covered)]
        if len(matches) != 1:
            failures.add(f"{arm}_returned_item_metadata_mismatch")
            continue
        ref = matches[0]
        if direct:
            if not matches_direct_sources(item, ref, sources) or any(
                "text" in s and sha(s["text"].encode()) != s["sha256"]
                for s in item["sources"]
            ):
                failures.add("direct_returned_item_provenance_mismatch")
        elif not covers_item(item, ref, covered):
            failures.add("consult_returned_item_provenance_mismatch")
    return sorted(failures)


def receipt_evidence(task, arm, report, receipt, historical, digest):
    """Recheck the subject and import before attributing a human judgment to this turn."""
    subject = plan(task)["subject_sha256"]
    product = report["product_source"]
    if historical:
        # The first H01 predates per-turn task IDs. Its archived receipt is pinned.
        bound = (
            historical_h01(task, report["profile_sha256"])[arm][
                "private_receipt_sha256"
            ]
            == digest
        )
    else:
        bound = (
            receipt["task_id"] == task["id"]
            and receipt["registered_input_sha256"]
            == receipt["episode_input_sha256"]
            == subject
        )
    if not (
        bound
        and receipt["strategy"] == arm
        and receipt["git_source"] == product
        and receipt["model_turn_accepted"] is True
        and receipt["terminal"]["status"] == "completed"
    ):
        raise ValueError("receipt does not match completed model arm")
    native = receipt.get("native_import")
    needs_import = task["sources"] or task["memories"] or task.get("missing_event_ids")
    if (native is not None or needs_import) and not (
        native
        and native["exit_code"] == 0
        and native["refused_revisions"] == []
        and native.get("compiled_library_commit", BASE) == product
    ):
        raise ValueError("missing or refused episode import")
    if historical and arm == "direct":
        # historical_h01 already verified zero returned items in the pinned archive.
        return subject, []
    failures = returned_item_failures(task, arm, receipt)
    if arm == "consult":
        terminal = receipt["consult_terminal"]
        publication = terminal["publication"]
        publication_failures = status_failures(
            task["oracle"],
            {
                "typed_status": publication["status"],
                "gaps": publication.get("gaps", []),
                "error_code": (publication.get("error") or {}).get("code"),
                "successful_receipt": terminal["receipt"] is not None,
            },
        )
        failures.extend(
            "consult_publication_" + reason for reason in publication_failures
        )
    return subject, failures


def score_packet(tasks, report, receipts, mapping, packet):
    """Join by opaque ID, allowing only human judgment fields to differ."""
    slots = {(m["subject"], m["strategy"]): m["opaque_id"] for m in mapping}
    expected, key, evidence = packet_data(tasks, report, receipts, slots)
    if sorted(map(canonical, key)) != sorted(map(canonical, mapping)):
        raise ValueError("coordinator key does not match the original pairs")
    if set(packet) != set(expected) or canonical(packet["frozen_tasks"]) != canonical(
        expected["frozen_tasks"]
    ):
        raise ValueError("changed frozen review tasks")
    pending = {a["opaque_id"]: a for a in expected["answers"]}
    arms = {m["opaque_id"]: m["strategy"] for m in key}
    records = {"direct": {}, "consult": {}}
    receipt_failures = {"direct": {}, "consult": {}}
    for row in packet["answers"]:
        opaque = row["opaque_id"]
        original = pending.pop(opaque, None)
        if (
            original is None
            or "judgment" not in row
            or {**row, "judgment": None} != original
        ):
            raise ValueError("missing, repeated or altered blind answer")
        subject, failures = evidence[opaque]
        record = {
            "anonymous_answer_id": opaque,
            "public_answer": row["answer"],
            "public_answer_sha256": row["answer_sha256"],
            "subject_sha256": subject,
            "terminal_received": True,
            "episode_import_verified": True,
        }
        judgment = row["judgment"]
        if judgment is not None:
            if (
                not isinstance(judgment, dict)
                or judgment.keys() - blank_judgment().keys()
            ):
                raise ValueError("unexpected blind judgment fields")
            record.update(judgment)
        arm = arms[opaque]
        records[arm][row["task_id"]] = record
        receipt_failures[arm][row["task_id"]] = failures
    if pending:
        raise ValueError("missing blind answers")
    results = {
        arm: score(tasks, rows, receipt_failures=receipt_failures[arm])
        for arm, rows in records.items()
    }
    statuses = {r["acceptance"] for r in results.values()}
    return {
        "product_source": report["product_source"],
        "acceptance": "incomplete"
        if "incomplete" in statuses
        else "failed"
        if "failed" in statuses
        else "passed",
        **results,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "judgments",
        nargs="?",
        type=Path,
        help="trusted worksheet for one cohort or returned semantic-review.json with --coordinator-key",
    )
    parser.add_argument(
        "--worksheet",
        action="store_true",
        help="prepare blanks without strategy labels for a coordinator",
    )
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--blind-report",
        type=Path,
        help="full structural report for creating or scoring a private packet",
    )
    parser.add_argument(
        "--receipts", type=Path, help="private model-arm receipts used for the report"
    )
    parser.add_argument(
        "--coordinator-key",
        type=Path,
        help="original private mapping for a returned packet",
    )
    args = parser.parse_args()
    _, tasks = read_reference()
    if args.blind_report or args.receipts or args.coordinator_key:
        if (
            not args.blind_report
            or not args.receipts
            or args.worksheet
            or bool(args.judgments) != bool(args.coordinator_key)
        ):
            parser.error(
                "use --blind-report and --receipts, plus a returned packet and --coordinator-key to score"
            )
        os.umask(0o077)
        report = json.loads(args.blind_report.read_bytes())
        if not args.coordinator_key:
            blind_packet(tasks, report, args.receipts, args.output)
            return 0
        combined = score_packet(
            tasks,
            report,
            args.receipts,
            json.loads(args.coordinator_key.read_bytes()),
            json.loads(args.judgments.read_bytes()),
        )
    elif args.worksheet == bool(args.judgments):
        parser.error("choose a judgments file or --worksheet")
    elif args.worksheet:
        combined = worksheet(tasks)
    else:
        combined = score(tasks, json.loads(args.judgments.read_bytes()))
    with args.output.open("x") as stream:
        json.dump(combined, stream, ensure_ascii=False, indent=2)
        stream.write("\n")
    if args.worksheet:
        return 0
    print(combined["acceptance"])
    return int(combined["acceptance"] != "passed")


if __name__ == "__main__":
    raise SystemExit(main())
