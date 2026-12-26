from __future__ import annotations
import os
from pathlib import Path
from typing import Any
import pytest
from bettermemory.handlers.everywhere import HOME
from bettermemory.identity import Actor
from bettermemory.membership import GLOBAL, Declaration
from bettermemory.rollback import apply_rollback, plan_rollback, store_slots
from ._mcp import call_tool
from .test_everywhere import SAID, Desk, h

__all__ = ["h"]
OLD, NEW, FARID, GIL = (f"{w} owns billing." for w in ("Dmitri", "Elena", "Farid", "Gil"))


def put(h: Desk, text: str, home: Any, *old: str, client: str = "c", waits: bool = False,
        scopes: tuple[str, ...] = ("tools",)) -> str:
    with h.store.batch():
        i = h.store.write(content=text, scopes=list(scopes), home=home, actor=Actor(client=client),
                          links=[{"type": "supersedes", "target_id": o} for o in old]).id
        if waits:
            h.recorder.record("outside_input", id=i, door="write", tools=["WebFetch"], owner_lines=[])
    return i


async def rm(h: Desk, i: str, how: str = "forget") -> dict[str, Any]:
    more = {"restorable": True, "reason": "x"} if how != "forget" else {}
    return await call_tool(h.server, "memory_remove", {"id": i, "said": SAID, **more})


def undo(h: Desk, client: str) -> None:
    apply_rollback(h.store, plan_rollback(h.store.load_all(), client=client, slots=store_slots(h.store)))


def move(h: Desk, i: str, target: str) -> None:
    h.caller("demo").model.declare(Declaration("move", "u", record=i, target=target))


def name_of(h: Desk, place: str) -> str:
    row = h.store.conn.execute("SELECT name FROM projects WHERE id = ?",
                               (h.caller(place).home().project,)).fetchone()
    return str(row[0])
from datetime import timedelta

KEY = ["tools", "key:billing-owner"]


class Killed(BaseException):
    pass


@pytest.mark.parametrize("pruned", [False, True])
async def test_a_pruned_replacement_under_an_undone_one(h: Desk, pruned: bool) -> None:
    """Elena replaced Dmitri and was set aside; hermes's replaces him too. After a
    prune of old removals hermes is undone: Dmitri is as outdated as before."""
    demo = h.caller("demo").home()
    old = put(h, OLD, demo)
    new = put(h, NEW, demo, old)
    put(h, FARID, demo, old, client="hermes")
    await rm(h, new, "aside")
    if pruned:
        h.store.prune_tombstones(timedelta(days=-1))
    undo(h, "hermes")
    assert "Dmitri" not in str(h.shown("demo"))


@pytest.mark.parametrize("stopped", [False, True])
async def test_an_undo_of_a_slot_stopped_after_its_first_step(
    h: Desk, monkeypatch: pytest.MonkeyPatch, stopped: bool
) -> None:
    """Dmitri was outdated. hermes wrote over claude's value of a key, with a link
    to Dmitri. The undo is stopped once the value is back, and run again."""
    demo = h.caller("demo").home()
    old = put(h, OLD, demo)
    await rm(h, put(h, NEW, demo, old))
    h.as_host("claude")
    first = await h.write("Gil signs the bills.", scopes=KEY)
    h.as_host("hermes")
    done = await h.write("Gus signs the bills.", scopes=KEY, supersedes=[old])
    assert done["id"] == first["id"]
    h.as_host(None)
    assert "Dmitri" not in str(h.shown("demo"))
    if stopped:
        real = type(h.store)._move_head

        def moved(self: Any) -> Any:
            real(self)
            raise Killed

        monkeypatch.setattr(type(h.store), "_move_head", moved)
        with pytest.raises(Killed):
            undo(h, "hermes")
        monkeypatch.setattr(type(h.store), "_move_head", real)
    undo(h, "hermes")
    assert "Gil" in str(h.shown("demo"))
    assert "Dmitri" not in str(h.shown("demo"))
