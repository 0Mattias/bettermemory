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


@pytest.mark.parametrize("aside", ["never", "before the end", "after the end", "all along"])
@pytest.mark.parametrize("how", ["restore"])
@pytest.mark.parametrize("n", [1, 2, 3])
async def test_an_undo_of_several_in_a_row(h: Desk, aside: str, how: str, n: int) -> None:
    """Dmitri <- one or more of hermes's, each in the place of the last <- Gil.
    hermes's are taken back. Gil replaced them all, so Dmitri stays outdated, also
    where Dmitri was set aside for a while and put back."""
    demo = h.caller("demo").home()
    old = put(h, OLD, demo)
    last = old
    ids = []
    for k in range(n):
        last = put(h, f"Agent {k} owns billing.", demo, last, client="hermes")
        ids.append(last)
    if aside in ("before the end", "all along"):
        await rm(h, old, "aside")
        if aside == "before the end":
            await call_tool(h.server, "memory_admin", {"action": "restore", "id": old})
    put(h, GIL, demo, last)
    if aside == "after the end":
        await rm(h, old, "aside")
    if aside in ("after the end", "all along"):
        await call_tool(h.server, "memory_admin", {"action": "restore", "id": old})
    assert "Dmitri" not in str(h.shown("demo"))
    undo(h, "hermes")
    print(n, aside, "Dmitri" in str(h.shown("demo")), h.store.returned_rows(),
          [x.target_id == old for x in h.store.load_all()[-1].links])
    assert "Dmitri" not in str(h.shown("demo"))
