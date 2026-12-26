"""What the replies about a ``key:`` slot say."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory.models import Source

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau

KEY = ["key:status"]
RULE = "Always merge the ledger branch with a squash."


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    return Harness(tmp_path / "store", monkeypatch)


async def _tool(h: Harness, tool: str, **args: Any) -> dict[str, Any]:
    return await call_tool(h.server, tool, args)


async def test_a_new_value_names_the_scopes_it_drops(h: Harness) -> None:
    await h.write("The rewrite is at step one.", scopes=[*KEY, "search", "net"])
    new = await h.write("The rewrite is at step two.", scopes=[*KEY, "net"])
    assert new["replaced"]["scopes_dropped"] == ["search"]
    again = await h.write("The rewrite is at step three.", scopes=[*KEY, "net"])
    assert "scopes_dropped" not in again["replaced"]


async def test_the_same_value_again_keeps_what_the_call_leaves_out(h: Harness) -> None:
    text = "The rewrite is at step one."
    first = await h.write(
        text, scopes=[*KEY, "net"], confidence="high", source="explicit-statement"
    )
    await _tool(h, "memory_update", id=first["id"], verified=True)
    checked = h.store.load_one(first["id"]).last_verified_at
    assert checked is not None
    again = await h.write(text, scopes=KEY)
    assert again["id"] == first["id"] and "replaced" not in again
    memory = h.store.load_one(first["id"])
    assert memory.scopes == [*KEY, "net"]
    assert memory.confidence.value == "high"
    assert memory.source == Source.EXPLICIT
    assert memory.last_verified_at == checked
