"""The shipped server serves short tool descriptions; the long ones stay
one setting away. Guards the token budget of the default tool surface."""

from __future__ import annotations

import json


from bettermemory.builder import build_server
from bettermemory.config import BehaviorConfig, Config, ProposalsConfig, StorageConfig
from bettermemory.handlers.short_descriptions import SHORT_DESCRIPTIONS
from bettermemory.session import SessionState
from bettermemory.store import Store

# Shipping-default (lean surface, short descriptions) budget for the whole
# serialized tool list: names, descriptions and input schemas. Measured at
# 13,744 bytes when introduced; the long descriptions put it near 34 KB.
_SHORT_SURFACE_BUDGET_BYTES = 15_000
# Per-description cap, so the short forms cannot regrow one at a time.
_SHORT_DESC_CAP_BYTES = 800


async def _tools(tmp_path, *, full_descriptions: bool):
    cfg = Config(
        storage=StorageConfig(directory=str(tmp_path)),
        behavior=BehaviorConfig(
            full_tool_surface=False, full_tool_descriptions=full_descriptions
        ),
        proposals=ProposalsConfig(),
    )
    mcp = build_server(config=cfg, store=Store(tmp_path), state=SessionState())
    return await mcp.list_tools()


def _wire_bytes(tools) -> int:
    payload = [
        {
            "name": t.name,
            "description": t.description,
            "inputSchema": t.input_schema,
        }
        for t in tools
    ]
    return len(json.dumps(payload, sort_keys=True, separators=(",", ":")).encode())


async def test_default_surface_serves_short_descriptions(tmp_path) -> None:
    tools = await _tools(tmp_path, full_descriptions=False)
    for t in tools:
        assert t.name in SHORT_DESCRIPTIONS, f"{t.name} has no short description"
        assert t.description == SHORT_DESCRIPTIONS[t.name]


async def test_short_surface_fits_budget(tmp_path) -> None:
    short = _wire_bytes(await _tools(tmp_path, full_descriptions=False))
    full = _wire_bytes(await _tools(tmp_path, full_descriptions=True))
    assert short <= _SHORT_SURFACE_BUDGET_BYTES, short
    assert short < full / 2, (short, full)


def test_each_short_description_is_short() -> None:
    for name, text in SHORT_DESCRIPTIONS.items():
        assert len(text.encode()) <= _SHORT_DESC_CAP_BYTES, name


async def test_full_descriptions_flag_restores_long_forms(tmp_path) -> None:
    from bettermemory._handlers import DESC_MEMORY_SEARCH

    tools = {t.name: t for t in await _tools(tmp_path, full_descriptions=True)}
    assert tools["memory_search"].description == DESC_MEMORY_SEARCH


def test_short_forms_cover_every_registered_tool_name() -> None:
    # Every tool the builder can register has a short form, so the full
    # surface is short too unless full_tool_descriptions is set.
    import re
    from pathlib import Path

    import bettermemory.builder as b

    names = set(re.findall(r'_desc\("(\w+)"', Path(b.__file__).read_text()))
    missing = names - set(SHORT_DESCRIPTIONS)
    assert not missing or missing <= _FULL_ONLY, missing


# Curation-tier tools registered only under full_tool_surface. They keep
# their long descriptions: a client that opted into the full surface is
# running a deliberate curation pass.
_FULL_ONLY = {
    "memory_restore",
    "memory_list_tombstones",
    "memory_health",
    "memory_curate",
    "memory_acknowledge_miss",
    "memory_rename_scope",
    "memory_conflicts",
    "episode_patterns",
}


async def test_core_tool_surface_registers_only_the_core_set(tmp_path) -> None:
    from bettermemory.builder import CORE_TOOLS

    cfg = Config(
        storage=StorageConfig(directory=str(tmp_path)),
        behavior=BehaviorConfig(
            full_tool_surface=False,
            full_tool_descriptions=False,
            core_tool_surface=True,
        ),
        proposals=ProposalsConfig(),
    )
    mcp = build_server(config=cfg, store=Store(tmp_path), state=SessionState())
    tools = await mcp.list_tools()
    assert {t.name for t in tools} == set(CORE_TOOLS)
    # Measured at 5,069 bytes when introduced (12,212 for the 18-tool default).
    assert _wire_bytes(tools) <= 6_000, _wire_bytes(tools)


async def test_core_tool_surface_keeps_confirm_when_confirmation_is_on(
    tmp_path,
) -> None:
    cfg = Config(
        storage=StorageConfig(directory=str(tmp_path)),
        behavior=BehaviorConfig(
            core_tool_surface=True, require_write_confirmation=True
        ),
        proposals=ProposalsConfig(),
    )
    mcp = build_server(config=cfg, store=Store(tmp_path), state=SessionState())
    names = {t.name for t in await mcp.list_tools()}
    assert {"memory_write_confirm", "memory_write_cancel"} <= names
