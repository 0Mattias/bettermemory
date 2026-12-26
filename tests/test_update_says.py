"""What `memory_update` says of the check and the source of a memory."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory.models import Source

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau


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


async def test_an_edit_of_the_text_says_that_its_check_went(h: Harness) -> None:
    memory = (await h.write("The importer drops empty rows."))["id"]
    plain = await _tool(
        h, "memory_update", id=memory, content="The importer drops rows.", standing=0
    )
    assert "went with it" not in plain.get("hint", "")
    await _tool(h, "memory_update", id=memory, verified=True)
    edit = await _tool(
        h, "memory_update", id=memory, content="The importer keeps rows.", standing=0
    )
    assert "The old text's check went with it" in edit["hint"]
    assert f'memory_update(id="{memory}", verified=True)' in edit["hint"]


async def test_a_guess_the_user_confirms_is_no_guess_any_more(h: Harness) -> None:
    said = "yes, the importer drops empty rows"
    memory = (await h.write("The importer drops empty rows."))["id"]
    await _tool(h, "memory_update", id=memory, verified=True)
    assert h.store.load_one(memory).source == Source.INFERRED
    done = await _tool(h, "memory_update", id=memory, verified=True, said=said)
    assert "verified" in done
    stored = h.store.load_one(memory)
    assert stored.source == Source.EXPLICIT and stored.last_verified_at is not None
    row = h.events("standing_guard")[-1]
    assert (row["standing"], row["said"]) == ([memory], said)

    hunch = (await h.write("The queue may stall at noon.", category="hunch"))["id"]
    await _tool(h, "memory_update", id=hunch, category="fact", said="it does stall")
    assert h.store.load_one(hunch).source == Source.EXPLICIT
