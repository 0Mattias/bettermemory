"""The slim text rendering of a `memory_search` result (`_search_wire`)."""

from __future__ import annotations

import json

from mcp.types import CallToolResult, TextContent

from bettermemory._search_wire import render_search_text

_REC = "This memory has never been spot-checked since it was written."


def _hit(i: int, **extra):
    hit = {
        "id": f"id{i}",
        "scopes": ["global"],
        "snippet": f"fact {i}",
        "score": 0.5,
        "relevance": "high",
        "match_terms": ["fact"],
        "matched_leg": "lexical",
        "created": "2026-12-10T00:00:00Z",
        "updated": "2026-12-10T00:00:00Z",
        "last_verified_at": None,
        "verification": {
            "status": "never",
            "last_verified_at": None,
            "age_days": None,
            "recommendation": _REC,
            "stale_after_days": 30,
        },
        "path_drift_checked": 0,
        "path_drift_missing": 0,
        "staleness_verdict": "spot_check_required",
        "provenance": "local",
        "use_token": f"use_{i}",
    }
    hit.update(extra)
    return hit


def test_recommendation_is_hoisted_once_and_hits_keep_their_status():
    text = render_search_text([_hit(1), _hit(2), _hit(3)], debug=False)
    body = json.loads(text)
    assert text.count(_REC) == 1
    assert body["verification_advice"] == {"never": _REC}
    assert body["stale_after_days"] == 30
    for hit in body["hits"]:
        assert hit["verification"] == {"status": "never"}
        assert hit["staleness_verdict"] == "spot_check_required"
        assert hit["use_token"].startswith("use_")


def test_redundant_and_debug_fields_are_dropped():
    hit = json.loads(render_search_text([_hit(1)], debug=False))["hits"][0]
    for gone in (
        "score",
        "match_terms",
        "matched_leg",
        "updated",
        "last_verified_at",
        "path_drift_checked",
        "path_drift_missing",
        "provenance",
    ):
        assert gone not in hit
    assert " " not in render_search_text([_hit(1)], debug=False).split('"snippet"')[0]


def test_debug_keeps_ranking_fields_and_signals_pass_through():
    hit = json.loads(
        render_search_text(
            [_hit(1, provenance="remote", path_drift_missing=2, updated="2026-12-11")],
            debug=True,
        )
    )["hits"][0]
    assert hit["score"] == 0.5 and hit["match_terms"] == ["fact"]
    assert hit["provenance"] == "remote"
    assert hit["path_drift_missing"] == 2
    assert hit["updated"] == "2026-12-11"


def test_differing_advice_for_one_status_stays_inline():
    other = _hit(2)
    other["verification"] = dict(other["verification"], recommendation="other advice")
    body = json.loads(render_search_text([_hit(1), other], debug=False))
    assert body["verification_advice"] == {"never": _REC}
    assert body["hits"][1]["verification"]["recommendation"] == "other advice"


def test_empty_result():
    assert json.loads(render_search_text([], debug=False)) == {"hits": []}


async def test_wire_text_is_slim_and_structured_is_unchanged(config, store, session):
    from bettermemory.server import build_server

    server = build_server(config=config, store=store, state=session)
    for i in range(3):
        res = await server.call_tool(
            "memory_write",
            {
                "content": f"The deploy step number {i} publishes to the staging bucket.",
                "scopes": ["global"],
                "category": "fact",
                "acknowledge_unverifiable": True,
            },
        )
        assert isinstance(res, CallToolResult)
        payload = res.structured_content or {}
        payload = payload.get("result", payload)
        if isinstance(payload, dict) and payload.get("pending_id"):
            await server.call_tool(
                "memory_write_confirm", {"pending_id": payload["pending_id"]}
            )
    res = await server.call_tool(
        "memory_search", {"query": "deploy", "auto_scope": False}
    )
    assert isinstance(res, CallToolResult)
    assert res.structured_content is not None
    hits = res.structured_content["result"]
    assert hits and all("score" in h for h in hits)
    assert len(res.content) == 1
    block = res.content[0]
    assert isinstance(block, TextContent)
    body = json.loads(block.text)
    assert [h["id"] for h in body["hits"]] == [h["id"] for h in hits]
    assert all("score" not in h for h in body["hits"])
