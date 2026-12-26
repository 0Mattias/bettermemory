"""The five-tool surface and its per-session budget.

bettermemory 9 serves five tools, always. There is no gated surface and no
configuration that changes the list. The budget test measures what a
client pastes into context every turn: the descriptions, the input
schemas as served (titles and `default: null` scrubbed) and the server
instructions.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory.builder import INSTRUCTIONS, build_server
from bettermemory.config import Config, StorageConfig
from bettermemory.session import SessionState
from bettermemory.store import Store

TOOLS = {
    "memory_search",
    "memory_show",
    "memory_write",
    "memory_update",
    "memory_remove",
}

#: Served by 9.0.0's release candidates. No client is served one, and
#: nothing a client reads may tell it to call one.
CUT = ("memory_verify", "memory_record_use", "memory_admin", "episode")

# The ceiling a regression trips. The bettermemory 9 declaration predicted
# 7,400 characters and set 8,000 as its miss line; the surface measured
# 8,241 at U4a with the descriptions at the floor of meaning and the
# schema envelope at 4,591. D1 removed the groundedness parameters from
# memory_write (design item 8, owner ruling 2026-09-30), which took the
# surface to 7,991, so the ceiling is the declared 8,000. The write
# review's `review` parameter added 55 (8,046), and D1 trimmed the episode
# description's copy of the handoff-first sentence, which the instructions
# carry, back to 7,998 (owner decision O6: trim, keep the ceiling). The
# capture's closing call (memory_admin action "relations" and its
# `relations` object) added 134 (8,132); under O6 the admin description
# lost its per-call lead and the closing call's sentence (the hint and the
# capture instruction teach it) and verify its audit-trail clause, back to
# 8,000. 9.0.0rc6 added the three membership actions (answer_question,
# join_project, unjoin_project with `answer`, `target` and `said`), 8,590;
# under O6 the served schema folds every `X | None` parameter's two-branch
# `anyOf` into one type array (`builder._fold_nullable`, the same meaning
# in 760 fewer characters), back under the ceiling with the actions'
# description at the floor of meaning (the question line names the call).
# 9.0.0rc15 gave memory_update the `review` object an update's standing
# roster is answered in (ENG-112), 55 characters; under O6
# memory_record_use's description lost its copy of the instructions'
# "settle as applied on their own" sentence and memory_admin's
# answer_standing clause its "answers the standing question", which the
# call's response states, back to 7,986. 9.0.0rc18 named the fields the
# control-token refusal reads in memory_write's description ("control
# tokens (content, claims)", ENG-189), 18 characters, and under O6 its
# `supersedes` clause "ids this replaces" became "replaced ids": 7,999.
# A write decided in one call (ENG-408) names its three scores and the
# key:<name> slot in memory_write's description, since no first reply
# teaches them any more; memory_update lost its `review` object and
# memory_admin its closing call, which left the surface at 7,986.
# 9.0.0 serves five tools: 1,636 characters of descriptions, 2,340 of
# schemas and 767 of instructions, 4,743 in all, so the ceiling came down
# with them. A tool no longer served cannot come back under it.
# `everywhere` (ENG-408's crowd test: a rule for all the user's work stayed in
# the project it was said in) added 89 characters of schema, 181 on
# memory_write that say when to pass it and 56 on memory_update. The ceiling
# paid for it with what two texts both said: the search and show descriptions
# lost the staleness verdict and the instructions the key's replacement, which
# the other of the two carries; memory_remove says its lead in half the words.
SESSION_BUDGET_CHARS = 4_800

# The parameters D1 removed with the groundedness gate. None may return.
REMOVED_WRITE_PARAMETERS = {
    "groundedness_check",
    "source_transcript",
    "acknowledge_ungrounded",
}


async def _server(tmp_path: Path) -> Any:
    cfg = Config(storage=StorageConfig(directory=str(tmp_path)))
    return build_server(config=cfg, store=Store(tmp_path), state=SessionState())


async def test_five_tools(tmp_path: Path) -> None:
    """Five tools, always, with no gated surface."""
    mcp = await _server(tmp_path)
    names = {tool.name for tool in await mcp.list_tools()}
    assert names == TOOLS


async def test_every_tool_has_a_description_and_a_schema(tmp_path: Path) -> None:
    mcp = await _server(tmp_path)
    for tool in await mcp.list_tools():
        assert tool.description and tool.description.strip(), tool.name
        assert tool.input_schema.get("type") == "object", tool.name


async def test_served_schemas_carry_no_titles_and_no_null_defaults(
    tmp_path: Path,
) -> None:
    mcp = await _server(tmp_path)
    for tool in await mcp.list_tools():
        blob = json.dumps(tool.input_schema)
        assert '"title"' not in blob, tool.name
        assert '"default": null' not in blob, tool.name


async def test_session_surface_under_budget(tmp_path: Path) -> None:
    mcp = await _server(tmp_path)
    tools = await mcp.list_tools()
    descriptions = sum(len(t.description or "") for t in tools)
    schemas = sum(len(json.dumps(t.input_schema, separators=(",", ":"))) for t in tools)
    total = descriptions + schemas + len(INSTRUCTIONS)
    assert total <= SESSION_BUDGET_CHARS, (
        f"served surface is {total} chars (descriptions {descriptions}, "
        f"schemas {schemas}, instructions {len(INSTRUCTIONS)}); "
        f"the ceiling is {SESSION_BUDGET_CHARS}"
    )


async def test_memory_write_schema_has_review_and_no_groundedness_parameters(
    tmp_path: Path,
) -> None:
    mcp = await _server(tmp_path)
    by_name = {t.name: t for t in await mcp.list_tools()}
    write = by_name["memory_write"]
    properties = set(write.input_schema["properties"])
    assert "review" in properties
    assert "review" not in write.input_schema.get("required", [])
    assert properties.isdisjoint(REMOVED_WRITE_PARAMETERS), properties
    blob = json.dumps(write.input_schema).lower() + (write.description or "").lower()
    assert "grounded" not in blob
    assert "transcript" not in blob
    # A write is decided in one call, so the description names the object
    # and its three scores: a caller that learned them from a first reply
    # would pay a second call for every write.
    assert "review={unsafe, secret, standing}" in (write.description or "")


async def test_memory_update_serves_review_and_does_not_describe_it(
    tmp_path: Path,
) -> None:
    """An update's `review` says how a rule a refusal quoted stands to the
    change. The refusal teaches it, so the description spends nothing on
    it."""
    mcp = await _server(tmp_path)
    update = {t.name: t for t in await mcp.list_tools()}["memory_update"]
    assert update.input_schema["properties"]["review"] == {
        "additionalProperties": True,
        "type": "object",
    }
    assert "review" not in (update.description or "")


async def test_review_parameter_is_a_plain_object(tmp_path: Path) -> None:
    """Served as an object with no null branch: an empty-dict default,
    not `dict | None`, which would serve an `anyOf` with a null branch."""
    mcp = await _server(tmp_path)
    by_name = {t.name: t for t in await mcp.list_tools()}
    served = by_name["memory_write"].input_schema["properties"]["review"]
    assert served == {"additionalProperties": True, "type": "object"}


def test_instructions_fit_claude_code() -> None:
    """Claude Code truncates the instructions block past about 1.8 KB."""
    assert 300 <= len(INSTRUCTIONS) <= 1_500
    assert len(INSTRUCTIONS.encode("utf-8")) <= 1_750


async def test_update_describes_verified_and_serves_it_as_a_flag(
    tmp_path: Path,
) -> None:
    mcp = await _server(tmp_path)
    update = {t.name: t for t in await mcp.list_tools()}["memory_update"]
    assert update.input_schema["properties"]["verified"] == {
        "default": False,
        "type": "boolean",
    }
    assert "verified=True" in (update.description or "")


async def test_nothing_served_on_every_turn_names_a_cut_tool(tmp_path: Path) -> None:
    mcp = await _server(tmp_path)
    served = [INSTRUCTIONS]
    for tool in await mcp.list_tools():
        served += [tool.description or "", json.dumps(tool.input_schema)]
    for text in served:
        for name in CUT:
            assert name not in text, (name, text)


async def test_a_cut_tool_is_unknown_to_the_server(tmp_path: Path) -> None:
    mcp = await _server(tmp_path)
    for name in CUT:
        with pytest.raises(ToolError, match=f"Unknown tool: {name}"):
            await mcp.call_tool(name, {})
