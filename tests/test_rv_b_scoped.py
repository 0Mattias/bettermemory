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


@pytest.mark.parametrize("known", [True, False])
@pytest.mark.parametrize("how", ["forget", "aside"])
async def test_a_wide_one_kept_to_another_project_goes(h: Desk, known: bool, how: str) -> None:
    """It says of its scope that it is the demo project's: it never replaced the
    shop's fact in the shop, which is shown there before and after."""
    shop = h.caller("shop").home()
    old = put(h, OLD, shop)
    name = name_of(h, "demo") if known else "elsewhere"
    wide = put(h, NEW, HOME, old, scopes=("tools", f"projects:{name}"))
    assert "Dmitri" in str(h.shown("shop"))
    res = await rm(h, wide, how)
    print(res, h.store.returned_rows())
    assert "Dmitri" in str(h.shown("shop"))


@pytest.mark.parametrize("how", ["forget", "aside"])
@pytest.mark.parametrize("then", ["moves", "undone", "let go by a scope"])
async def test_a_wide_one_kept_to_the_shop_goes_beside_another(h: Desk, how: str, then: str) -> None:
    """The scope names the shop, so it did replace the shop's fact there. It is
    removed while another one replaces the fact as well, and that one goes."""
    shop = h.caller("shop").home()
    old = put(h, OLD, shop)
    kept = put(h, NEW, HOME, old, scopes=(f"projects:{name_of(h, 'shop')}",))
    assert "Dmitri" not in str(h.shown("shop"))
    other = put(h, FARID, shop if then != "let go by a scope" else HOME, old, client="hermes")
    await rm(h, kept, how)
    if then == "moves":
        move(h, other, h.caller("demo").home().project)
    elif then == "undone":
        undo(h, "hermes")
    else:
        await h.update(other, scopes=[f"projects:{name_of(h, 'demo')}"])
    print(h.store.returned_rows())
    assert "Dmitri" not in str(h.shown("shop"))
