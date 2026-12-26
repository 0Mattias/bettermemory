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


@pytest.mark.parametrize("how", ["forget", "aside"])
@pytest.mark.parametrize("waits", [True, False])
async def test_a_step_in_one_project_over_a_fact_of_all(h: Desk, how: str, waits: bool) -> None:
    """Dmitri owns billing everywhere, in the shop Elena does (from the web), and
    a clean memory of the shop replaced Elena. That one goes: a session in the
    shop finds Dmitri as current again (or not), and the reply has to say which."""
    shop = h.caller("shop").home()
    from bettermemory.in_force import in_force
    from bettermemory.admission import Admission
    from bettermemory.membership import REVIEW_STRATA
    from bettermemory.outside_input import Unconfirmed
    from bettermemory.rules import RuleView

    old = put(h, OLD, HOME)
    mid = put(h, NEW, shop, old, waits=waits)
    end = put(h, FARID, shop, mid)

    def current() -> bool:
        view = Unconfirmed(h.store, RuleView(Admission.of(REVIEW_STRATA, h.caller("shop")), h.store))
        found = in_force(h.store, [old], view)[old]
        return not found.history and not found.held

    assert not current()
    h.stand("shop")
    res = await rm(h, end, how)
    rows = {r["id"]: r.get("in_force", False) for r in res.get("uncovered", ())}
    print(waits, how, current(), {"old": rows.get(old), "mid": rows.get(mid)})
    assert not current() or rows.get(old)
