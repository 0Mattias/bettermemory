"""A process that stops around a commit leaves a memory with every row about
it, or neither: its outside-input label, its standing answer, the user's
words it rests on, the pairs it filed and its event."""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import identity, outside_input, standing
from bettermemory.models import LinkType
from bettermemory.store import Store

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau

SESSION = "6c2f0e1a-1111-4222-8333-944455556666"
RULE = "Always sign commits in the ledger repository."
OPPOSITE = "Never sign commits in the ledger repository."
SAID = "stop signing commits in the ledger repository"


class _Stopped(BaseException):
    """The process ends here: nothing after it runs."""


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    """A session that read a web page before it writes."""
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    harness = Harness(tmp_path / "store", monkeypatch)
    monkeypatch.setattr(identity, "current_harness_session", lambda: SESSION)
    outside_input.OUTSIDE.clear()
    outside_input.OUTSIDE.note(harness.store.path, SESSION, "WebFetch")
    return harness


def _stop_at_commit(
    monkeypatch: pytest.MonkeyPatch, when: Callable[[Store], bool]
) -> None:
    """End the process right after the first commit that leaves `when` true."""
    real = Store._move_head

    def moved(store: Store) -> None:
        real(store)
        if when(store):
            raise _Stopped

    monkeypatch.setattr(Store, "_move_head", moved)


async def test_a_new_memory_is_never_without_its_label(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    other = h.seed("The staging host atlas listens on port 5432.")
    _stop_at_commit(monkeypatch, lambda store: len(store.load_all()) == 2)
    with pytest.raises(_Stopped):
        await h.write(
            "The staging host atlas answers on port 6543.", review={"standing": 0.3}
        )
    (new,) = [m.id for m in h.store.load_all() if m.id != other]
    assert set(h.store.outside_withheld([new])) == {new}
    assert standing.answers(h.store, [new]) == {new: 0.3}
    assert [row["id"] for row in h.events("write")] == [new]
    assert len(h.store.pending_conflict_pairs()) == 1


async def test_a_slots_new_value_is_never_without_its_label(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    key = ["key:ledger-rewrite"]
    held = h.store.write(
        content="The ledger rewrite is at step one.", scopes=key, home=h.home
    ).id
    _stop_at_commit(monkeypatch, lambda store: len(store.load_all()) == 2)
    with pytest.raises(_Stopped):
        await h.write("The ledger rewrite is at step two.", scopes=key)
    (new,) = [m.id for m in h.store.load_all() if m.id != held]
    assert set(h.store.outside_withheld([held, new])) == {new}


async def test_a_replaced_rule_is_never_without_the_users_words(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    rule = h.seed_rule(RULE)
    _stop_at_commit(monkeypatch, lambda store: len(store.load_all()) == 2)
    with pytest.raises(_Stopped):
        named = {"standing": 0.9, "said": SAID, "relation": {rule: "update"}}
        await h.write(OPPOSITE, review=named)
    (row,) = h.events("standing_guard")
    assert row["said"] == SAID


async def test_an_edited_memory_is_never_without_its_label(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    rule = h.seed_rule(RULE)
    edited = h.seed("The ledger repository is young.")
    _stop_at_commit(monkeypatch, lambda store: OPPOSITE in store.load_one(edited).body)
    with pytest.raises(_Stopped):
        await call_tool(
            h.server,
            "memory_update",
            {
                "id": edited,
                "content": OPPOSITE,
                "standing": 0.9,
                "said": SAID,
                "review": {"relation": {rule: "update"}},
            },
        )
    links = [(x.type, x.target_id) for x in h.store.load_one(edited).links]
    assert links == [(LinkType.SUPERSEDES, rule)]
    assert set(h.store.outside_withheld([edited])) == {edited}
    assert [row["id"] for row in h.events("update")] == [edited]
    assert [row["said"] for row in h.events("standing_guard")] == [SAID]


@pytest.mark.parametrize("door", ["write", "update"])
async def test_a_label_that_cannot_be_written_leaves_no_memory(
    h: Harness, monkeypatch: pytest.MonkeyPatch, door: str
) -> None:
    held = h.seed("The ledger repository is young.")

    def fails(*_args: Any, **_kwargs: Any) -> bool:
        raise OSError("no space left on device")

    monkeypatch.setattr(outside_input, "label_committed", fails)
    new = "The ledger export runs at 04:30."
    with pytest.raises((ToolError, OSError)):
        if door == "write":
            await h.write(new)
        else:
            await call_tool(
                h.server,
                "memory_update",
                {"id": held, "content": new, "standing": 0.0},
            )
    assert [m.body.strip() for m in h.store.load_all()] == [
        "The ledger repository is young."
    ]
    assert h.events("write") == h.events("update") == []
