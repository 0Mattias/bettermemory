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

KEY = ["tools", "key:billing-owner"]


@pytest.mark.parametrize("over", ["the slot", "one between"])
async def test_an_undone_value_that_another_replaced(h: Desk, over: str) -> None:
    """hermes wrote over claude's value of a key and linked Dmitri as replaced. A
    memory of another client replaced that value. hermes is undone: the other one
    stands in the place of what hermes's value had replaced, Dmitri included."""
    demo = h.caller("demo").home()
    old = put(h, OLD, demo)
    h.as_host("claude")
    first = await h.write("Gil signs the bills.", scopes=KEY)
    h.as_host("hermes")
    done = await h.write("Gus signs the bills.", scopes=KEY, supersedes=[old])
    assert done["id"] == first["id"]
    h.as_host(None)
    last = first["id"]
    if over == "one between":
        last = put(h, "Agent owns billing.", demo, last, client="hermes")
    put(h, "Zoe owns billing and signs.", demo, last)
    print(h.shown("demo"))
    assert "Dmitri" not in str(h.shown("demo"))
    undo(h, "hermes")
    print(h.shown("demo"))
    assert "Dmitri" not in str(h.shown("demo"))
