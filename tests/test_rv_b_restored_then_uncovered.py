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
from bettermemory.project_file import PROJECT_FILE_NAME
from .test_membership_security import checkout, project_file


@pytest.mark.parametrize("how", ["forget", "aside"])
@pytest.mark.parametrize("restored", [False, True])
@pytest.mark.parametrize("where", ["above", "scoped", "same"])
async def test_a_fact_put_back_and_then_uncovered(
    h: Desk, tmp_path: Path, how: str, restored: bool, where: str
) -> None:
    """Dmitri's fact was set aside by mistake and restored while Elena's, of the
    project above (or kept to this one by its scope), replaces it. Then Elena's
    goes: Dmitri's is outdated, and the reply names it."""
    files = {f"part/{PROJECT_FILE_NAME}": project_file("part")}
    root = checkout(tmp_path / "root", files=files)
    h.places |= {"root": root, "part": root / "part"}
    part = h.caller("part").home()
    old = put(h, OLD, part)
    if where == "above":
        new = put(h, NEW, h.caller("root").home(), old)
    elif where == "scoped":
        new = put(h, NEW, HOME, old, scopes=(f"projects:{name_of(h, 'part')}",))
    else:
        new = put(h, NEW, part, old)
    assert "Dmitri" not in str(h.shown("part"))
    h.stand("part")
    if restored:
        await rm(h, old, "aside")
        await call_tool(h.server, "memory_admin", {"action": "restore", "id": old})
        assert "Dmitri" not in str(h.shown("part"))
    res = await rm(h, new, how)
    print(where, restored, res.get("uncovered"), h.store.returned_rows())
    assert "Dmitri" not in str(h.shown("part"))
    assert [row["id"] for row in res["uncovered"]] == [old]
