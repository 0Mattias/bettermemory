"""`[behavior] progressive_tools` hides the loop and scope tools from
`tools/list` until `memory_tools` is called. Driven through a real client
session, because the hiding is on the wire and not in the registry."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import anyio
import pytest
from mcp import types
from mcp.client.client import Client
from mcp.server.mcpserver import MCPServer

from bettermemory import tool_groups
from bettermemory.builder import build_server
from bettermemory.config import BehaviorConfig, Config, ProposalsConfig, StorageConfig
from bettermemory.session import SessionState
from bettermemory.store import Store
from bettermemory.tool_groups import TOOL_GROUPS

_LOOP = set(TOOL_GROUPS["loop"])
_SCOPES = set(TOOL_GROUPS["scopes"])

# The shipped list with the setting on: names, descriptions and input
# schemas. Measured at 9,556 bytes when introduced, against 12,212 for the
# 18-tool default.
_HIDDEN_SURFACE_BUDGET_BYTES = 10_000


def _server(tmp_path: Path, **behavior: Any) -> MCPServer:
    cfg = Config(
        storage=StorageConfig(directory=str(tmp_path)),
        behavior=BehaviorConfig(
            full_tool_surface=False, full_tool_descriptions=False, **behavior
        ),
        proposals=ProposalsConfig(),
    )
    return build_server(config=cfg, store=Store(tmp_path), state=SessionState())


@pytest.fixture(autouse=True)
def _short_refetch_wait(monkeypatch: pytest.MonkeyPatch) -> None:
    """Most clients here never refetch mid-call; don't sit out the wait."""
    monkeypatch.setattr(tool_groups, "REFETCH_TIMEOUT_SECONDS", 0.05)


async def _names(client: Client) -> set[str]:
    listed = await client.list_tools(cache_mode="refresh")
    return {t.name for t in listed.tools}


async def test_off_by_default_lists_the_same_tools(tmp_path: Path) -> None:
    async with Client(_server(tmp_path)) as client:
        names = await _names(client)
    assert _LOOP | _SCOPES <= names
    assert "memory_tools" not in names
    assert len(names) == 18


# "legacy" is the initialize handshake Claude Code speaks today; "auto"
# negotiates the 2026-07-28 revision, whose requests carry no session.
@pytest.mark.parametrize("mode", ["legacy", "auto"])
async def test_groups_are_hidden_until_memory_tools_shows_them(
    tmp_path: Path, mode: str
) -> None:
    server = _server(tmp_path, progressive_tools=True)
    async with Client(server, mode=mode) as client:
        before = await _names(client)
        assert "memory_tools" in before
        assert not before & (_LOOP | _SCOPES)
        assert len(before) == 13

        shown = await client.call_tool("memory_tools", {"groups": ["loop"]})
        assert not shown.is_error
        assert shown.structured_content is not None
        assert shown.structured_content["shown_groups"] == ["loop"]
        assert shown.structured_content["tools"] == list(TOOL_GROUPS["loop"])
        assert await _names(client) == before | _LOOP

        # No argument shows everything, and a repeat is harmless.
        await client.call_tool("memory_tools", {})
        await client.call_tool("memory_tools", {"groups": ["scopes"]})
        assert await _names(client) == before | _LOOP | _SCOPES


async def test_the_client_is_told_the_list_changed(tmp_path: Path) -> None:
    """A handshake-era client refetches only if the capability was advertised
    AND the notification arrives, so both halves are load-bearing."""
    changed = anyio.Event()

    async def on_message(message: Any) -> None:
        if isinstance(message, types.ToolListChangedNotification):
            changed.set()

    server = _server(tmp_path, progressive_tools=True)
    async with Client(server, mode="legacy", message_handler=on_message) as client:
        capability = client.server_capabilities.tools
        assert capability is not None and capability.list_changed
        await client.call_tool("memory_tools", {"groups": ["loop"]})
        with anyio.fail_after(5):
            await changed.wait()


async def test_the_answer_waits_for_the_refetch(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Claude Code 2.1.354 sends the model's next request as soon as the call
    returns. Answered before the refetch, that request lacked the tools."""
    monkeypatch.setattr(tool_groups, "REFETCH_TIMEOUT_SECONDS", 5)
    order: list[str] = []
    changed = anyio.Event()

    async def on_message(message: Any) -> None:
        if isinstance(message, types.ToolListChangedNotification):
            changed.set()

    async def refetch(client: Client) -> None:
        await changed.wait()
        assert _LOOP <= await _names(client)
        order.append("refetched")

    server = _server(tmp_path, progressive_tools=True)
    async with Client(server, mode="legacy", message_handler=on_message) as client:
        with anyio.fail_after(4):
            async with anyio.create_task_group() as tg:
                tg.start_soon(refetch, client)
                result = await client.call_tool("memory_tools", {"groups": ["loop"]})
                order.append("answered")
    assert order == ["refetched", "answered"]
    assert result.structured_content is not None
    assert "hint" not in result.structured_content


async def test_a_client_that_does_not_refetch_is_told_what_to_do(
    tmp_path: Path,
) -> None:
    server = _server(tmp_path, progressive_tools=True)
    async with Client(server, mode="legacy") as client:
        first = await client.call_tool("memory_tools", {"groups": ["loop"]})
        again = await client.call_tool("memory_tools", {"groups": ["loop"]})
    assert first.structured_content is not None
    assert first.structured_content["hint"] == tool_groups.HINT_NOT_REFETCHED
    # Nothing new to show, so nothing to wait for or hint about.
    assert again.structured_content is not None
    assert "hint" not in again.structured_content


async def test_a_hidden_tool_still_answers_by_name(tmp_path: Path) -> None:
    server = _server(tmp_path, progressive_tools=True)
    async with Client(server) as client:
        result = await client.call_tool("episode_write", {"body": "tried X, failed"})
    assert not result.is_error, result.content


async def test_unknown_group_is_refused(tmp_path: Path) -> None:
    server = _server(tmp_path, progressive_tools=True)
    async with Client(server) as client:
        before = await _names(client)
        result = await client.call_tool("memory_tools", {"groups": ["curation"]})
        assert result.is_error
        assert await _names(client) == before


async def test_core_surface_wins(tmp_path: Path) -> None:
    server = _server(tmp_path, progressive_tools=True, core_tool_surface=True)
    async with Client(server) as client:
        names = await _names(client)
    assert "memory_tools" not in names
    assert len(names) == 5


async def test_hidden_surface_fits_budget(tmp_path: Path) -> None:
    server = _server(tmp_path, progressive_tools=True)
    async with Client(server) as client:
        listed = await client.list_tools()
    payload = [
        {"name": t.name, "description": t.description, "inputSchema": t.input_schema}
        for t in listed.tools
    ]
    size = len(json.dumps(payload, sort_keys=True, separators=(",", ":")).encode())
    assert size <= _HIDDEN_SURFACE_BUDGET_BYTES, size


def test_every_grouped_tool_is_one_the_builder_registers(tmp_path: Path) -> None:
    registered = set(_server(tmp_path)._tool_manager._tools)
    grouped = [name for names in TOOL_GROUPS.values() for name in names]
    assert set(grouped) <= registered
    assert len(grouped) == len(set(grouped))
