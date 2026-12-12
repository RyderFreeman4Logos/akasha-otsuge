"""Deterministic worker for the bounded Consult proposal regression."""
import json


def investigate(root, tool, send, supports_proposals):
    query = (root / "proposal-query").read_text()
    current = (root / "available-decision").exists()
    observations = {"supports_proposals": supports_proposals}

    def search(phase):
        if not supports_proposals:
            observations[phase] = {"handles": []}
            return []
        args = {"query": query, "proposals": True}
        response = tool("memory_search", args)
        proposals = response["value"]["proposals"]
        while cursor := response["value"].get("next"):
            if phase == "complete" and not proposals:
                observations["empty_before_next"] = True
                if (root / "stop-on-empty").exists():
                    break
            response = tool("memory_search", {**args, "cursor": cursor})
            proposals.extend(response["value"]["proposals"])
        if current:
            assert response["value"]["next"] is None
        observations[phase] = {
            "kind": response["kind"],
            "error": response["value"].get("code"),
            "handles": proposals,
        }
        return proposals

    regular = tool("memory_search", {"query": query})["value"]
    active = regular["items"] + regular["rules"]
    observations["adopted"] = [item["memory"]["revision"]["key"]["id"] for item in active]
    if current:
        assert supports_proposals and regular["coverage"]["complete"]
    search("unread")
    matches = tool("context_search", {"query": query, "limit": 16})["value"]["events"]
    (original,) = [event for event in matches if event["visibility"] == "tool"]
    handle = original["handle"]
    first = tool("context_read", {"handle": handle, "start": 0, "max_bytes": 1})["value"]
    search("partial")
    rest = tool("context_read", {"handle": handle, "start": 1, "max_bytes": 4096})["value"]
    observations["original"] = {"sha256": rest["sha256"], "end": rest["end"],
                                "total_bytes": rest["total_bytes"]}
    assert first["end"] == rest["start"] == 1 and rest["end"] == rest["total_bytes"]
    hits = search("complete")
    whole = tool("context_read", {"handle": handle, "start": 0, "max_bytes": 4096})["value"]
    memories, conditions = [], []
    sources = [] if current else whole["sources"]
    answer = "The original is available."
    if current:
        for item in active:
            revision = item["memory"]["revision"]
            reference = {"memory_id": revision["key"]["id"], "revision": revision["commit_seq"]}
            expanded = tool("memory_get", reference)["value"]
            assert not expanded["truncated"]
            draft = item["memory"]["record"]["draft"]
            memories.append(reference)
            sources.extend(original["reference"] for original in expanded["originals"])
            answer = draft["claim"]
            conditions.extend(draft["conditions"])
    for item in hits:
        reference = {k: item[k] for k in ("memory_id", "revision")}
        proposal = tool("memory_get", reference)["value"]["proposal"]
        assert proposal["authority"] == proposal["lifecycle"] == "candidate"
        observations["expanded_origin"] = proposal["origin"]
        assert proposal["sources"] == whole["sources"]
        if current:
            sources.extend(proposal["sources"])
        memories.append(reference)
        conditions.extend(proposal["conditions"])
        answer = proposal["claim"]
    (root / "proposal-observed.json").write_text(json.dumps(observations))
    conclusion = {
        "status": "found",
        "answer": answer,
        "sources": sources,
        "memories": memories,
        "conditions": conditions,
        "conflicts": [],
        "gaps": [],
    }
    if current and not memories:
        # A readable historical original alone cannot supply a current decision.
        conclusion.update(status="no_hit", answer="No current decision found in scope.")
    send({"method": "turn/completed", "params": {"threadId": "thread", "turn": {
        "id": "turn", "status": "completed", "error": None, "items": [{
            "type": "agentMessage", "id": "answer", "phase": "final_answer",
            "text": json.dumps(conclusion)}]}}})
