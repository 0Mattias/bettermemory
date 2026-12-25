"""A dispute that was settled is not announced any more: by a correction of
the wrong side's text (`handlers.settled_disputes`), by its removal, or by
one side replacing the other (`Store.open_conflict_pairs`)."""

from __future__ import annotations

import os
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from bettermemory.brief_text import DISPUTED_MARK
from bettermemory.conflicts import ConflictQueue
from bettermemory.models import Memory
from bettermemory.recall import RecallState, session_brief

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_recall_disputed import _file

WRONG = "The staging API listens on port 9400."
RIGHT = "The staging API listens on port 9500."


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    yield


@pytest.fixture
def h(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Harness:
    return Harness(tmp_path / "store", monkeypatch)


async def _tool(h: Harness, name: str, **args: Any) -> Any:
    if "content" in args:
        args["standing"] = 0
    found = await call_tool(h.server, name, args)
    return found["result"] if set(found) == {"result"} else found


def _two(h: Harness) -> tuple[Memory, Memory]:
    """The wrong one and the right one, filed as disagreeing."""
    wrong, right = (h.store.load_one(h.seed(text)) for text in (WRONG, RIGHT))
    _file(h.store, wrong, right, "value")
    assert _brief(h).count(DISPUTED_MARK) == 2
    return wrong, right


def _brief(h: Harness) -> str:
    _brief.n = getattr(_brief, "n", 0) + 1  # type: ignore[attr-defined]
    return session_brief(
        store=h.store,
        config=h.config,
        state=RecallState(),
        cwd=Path(os.getcwd()),
        session_id=f"brief-{_brief.n}",  # type: ignore[attr-defined]
        source="startup",
        transcript_path=None,
    ).stdout


def _link(h: Harness, source: Memory, target: Memory, *types: str) -> None:
    links = [{"type": kind, "target_id": target.id} for kind in types]
    fresh = h.store.load_one(source.id)
    h.store.update(fresh.model_validate({**fresh.model_dump(), "links": links}))


async def test_a_corrected_text_settles_the_pair(h: Harness) -> None:
    wrong, right = _two(h)
    text = "The staging API listens on port 9500, behind nginx."
    res = await _tool(h, "memory_update", id=wrong.id, content=text)
    assert res["agrees_with"] == [right.id]
    assert "no longer disagrees" in res["hint"]
    assert DISPUTED_MARK not in _brief(h)
    assert ConflictQueue(h.store).pending() == []


async def test_an_edit_that_leaves_the_values_apart_settles_nothing(
    h: Harness,
) -> None:
    wrong, _right = _two(h)
    text = "The staging API listens on port 9400, behind nginx."
    res = await _tool(h, "memory_update", id=wrong.id, content=text)
    assert "agrees_with" not in res
    assert _brief(h).count(DISPUTED_MARK) == 2


async def test_a_pair_filed_on_other_words_stays(h: Harness) -> None:
    """No value was in question before the edit, so none settles it."""
    one = h.store.load_one(h.seed("The importer retries a failed row."))
    two = h.store.load_one(h.seed("The importer drops a failed row."))
    _file(h.store, one, two, "review")
    res = await _tool(
        h, "memory_update", id=one.id, content="The importer retries a bad row."
    )
    assert "agrees_with" not in res and _brief(h).count(DISPUTED_MARK) == 2


async def test_a_corrected_text_drops_the_link_a_verdict_left(h: Harness) -> None:
    wrong, right = _two(h)
    _link(h, wrong, right, "contradicts")
    shown = await _tool(h, "memory_show", id=right.id)
    assert "says it contradicts" in shown["reason"]
    res = await _tool(h, "memory_update", id=wrong.id, content=RIGHT + " Since May.")
    assert res["agrees_with"] == [right.id]
    shown = await _tool(h, "memory_show", id=right.id)
    assert "says it contradicts" not in (shown.get("reason") or "")
    assert h.store.load_one(wrong.id).links == []


@pytest.mark.parametrize("restorable", [False, True])
async def test_the_one_that_is_left_is_not_disputed(
    h: Harness, restorable: bool
) -> None:
    wrong, _right = _two(h)
    args = {"restorable": True, "reason": "wrong port"} if restorable else {}
    await _tool(h, "memory_remove", id=wrong.id, **args)
    assert RIGHT in _brief(h) and DISPUTED_MARK not in _brief(h)


async def test_the_one_that_replaced_the_other_is_not_disputed(h: Harness) -> None:
    wrong, right = _two(h)
    _link(h, right, wrong, "supersedes", "contradicts")
    text = _brief(h)
    assert RIGHT in text and WRONG not in text and DISPUTED_MARK not in text
    for record in (right, wrong):
        shown = await _tool(h, "memory_show", id=record.id)
        assert "says it contradicts" not in (shown.get("reason") or "")
