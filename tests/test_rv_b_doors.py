"""The other doors: rules, keys, capture undo, a `projects:` scope, merges."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from bettermemory import capture as cap, capture_review as cr
from bettermemory.handlers.everywhere import HOME
from bettermemory.identity import Actor
from bettermemory.membership import GLOBAL, Declaration
from bettermemory.outside_input import OUTSIDE, confirm
from bettermemory.rollback import apply_rollback, plan_rollback, store_slots
from bettermemory.store import StandingAnswer

from ._mcp import call_tool
from .test_everywhere import AMERICAN, BRITISH, CANADIAN, SAID, WORDS, Desk, h
from .test_slot_taken_back import Two, neutral_git, two
from .test_uncovered_facts_moved import _cli, _out

__all__ = ["h", "neutral_git", "two"]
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


@pytest.mark.parametrize("how", ["forget", "aside"])
async def test_a_removal_from_another_folder(h: Desk, how: str) -> None:
    """The shop's outdated fact, replaced twice; each goes, asked for elsewhere."""
    shop = h.caller("shop").home()
    old = put(h, OLD, shop)
    a, b = put(h, NEW, shop, old), put(h, FARID, shop, old)
    h.stand("plain")
    await rm(h, a, how)
    res = await rm(h, b, how)
    assert "Dmitri" not in str(h.shown("shop"))
    assert res["uncovered"][0]["admitted"] is False


async def test_a_wide_one_and_an_own_one(h: Desk) -> None:
    """A memory of every project and one of the shop replaced the shop's fact.
    The shop's goes, then the wide one is taken into the demo project."""
    shop, demo = h.caller("shop").home(), h.caller("demo").home()
    old = put(h, OLD, shop)
    wide, own = put(h, NEW, HOME, old), put(h, FARID, shop, old)
    await rm(h, own)
    h.stand("demo")
    await h.update(wide, everywhere=False)
    assert "Dmitri" not in str(h.shown("shop"))
    await rm(h, wide)
    assert "Dmitri" not in str(h.shown("shop"))


async def test_the_scope_of_a_wide_one_and_a_removal(h: Desk) -> None:
    shop = h.caller("shop").home()
    old = put(h, OLD, shop)
    wide = put(h, NEW, HOME, old, scopes=("tools", "projects:demo"))
    assert "Dmitri" in str(h.shown("shop"))
    res = await rm(h, wide)
    assert "Dmitri" in str(h.shown("shop")), res


async def test_a_wide_one_is_kept_to_the_shop_itself(h: Desk) -> None:
    """`projects:shop` on what replaced the shop's fact: it still does there."""
    shop = h.caller("shop").home()
    name = Path(h.places["shop"]).name
    old = put(h, OLD, shop)
    wide = put(h, NEW, HOME, old)
    res = await h.update(wide, scopes=[f"projects:{name}"])
    print(res, h.store.returned_rows(), h.shown("shop"))
    assert "Dmitri" not in str(h.shown("shop"))
    await rm(h, wide)
    assert "Dmitri" not in str(h.shown("shop"))


async def test_a_wide_one_kept_to_the_shop_is_undone(h: Desk) -> None:
    shop = h.caller("shop").home()
    name = Path(h.places["shop"]).name
    old = put(h, OLD, shop)
    put(h, NEW, HOME, old, client="hermes", scopes=(f"projects:{name}",))
    assert "Dmitri" not in str(h.shown("shop"))
    undo(h, "hermes")
    assert "Dmitri" in str(h.shown("shop"))


async def test_a_wide_one_kept_to_the_shop_beside_an_undo(h: Desk) -> None:
    """It replaced the fact and was set aside; another one that did is undone."""
    shop = h.caller("shop").home()
    name = Path(h.places["shop"]).name
    old = put(h, OLD, shop)
    kept = put(h, NEW, HOME, old, scopes=(f"projects:{name}",))
    put(h, FARID, shop, old, client="hermes")
    await rm(h, kept, "aside")
    undo(h, "hermes")
    assert "Dmitri" not in str(h.shown("shop"))


@pytest.mark.parametrize("how", ["forget", "aside"])
async def test_a_wide_one_kept_to_the_shop_goes_then_the_other_moves(h: Desk, how: str) -> None:
    shop = h.caller("shop").home()
    name = Path(h.places["shop"]).name
    old = put(h, OLD, shop)
    kept = put(h, NEW, HOME, old, scopes=(f"projects:{name}",))
    other = put(h, FARID, shop, old)
    await rm(h, kept, how)
    h.stand("demo")
    model = h.caller("demo").model
    model.declare(Declaration("move", "u", record=other, target=GLOBAL))
    assert "Dmitri" not in str(h.shown("shop"))
    model.declare(Declaration("move", "u", record=other, target=h.caller("demo").home().project))
    print(h.store.returned_rows())
    assert "Dmitri" not in str(h.shown("shop"))


async def test_a_capture_is_undone(h: Desk) -> None:
    demo = h.caller("demo").home()
    old, other = put(h, OLD, demo), put(h, "Rita signs for quaggas.", demo)
    gone = put(h, NEW, demo, other)
    batch = "b1"
    one = put(h, FARID, demo, old, other)
    two_ = put(h, GIL, demo, one)
    await rm(h, gone)
    import bettermemory.capture_review as review

    mp = h.monkeypatch
    ids = [one, two_]
    mp.setattr(review.cap, "batch_ids", lambda *a, **k: ids, raising=False)
    for i in ids:
        h.store.tombstone(i, reason=f"capture undo: batch {batch}")
    from bettermemory.standing import bring_back_undone, removed_exceptions
    bring_back_undone(h.store, ids)
    removed_exceptions(h.store, ids)
    assert "Dmitri" in str(h.shown("demo"))
    assert "Rita" not in str(h.shown("demo"))


async def test_a_rule_waits(h: Desk) -> None:
    """A rule from the web over a rule of the user, refused."""
    old = (await h.rule(BRITISH, everywhere=True))["id"]
    w = put(h, AMERICAN, HOME, old, waits=True)
    h.store.put_standing(w, StandingAnswer(0.9, "review", "x"))
    assert BRITISH in str(h.shown("shop"))
    await rm(h, w)
    assert BRITISH in str(h.shown("shop"))


async def test_a_merge_with_two_moves(two: Two) -> None:
    old = await two.save("blog", OLD, scope="tools")
    shop = two.home(await two.save("shop", "The shop sells quaggas.", scope="tools"))
    two.stand("blog")
    two.project("merge", str(shop.project))
    new = await two.save("shop", NEW, scope="tools", supersedes=[old])
    assert "Dmitri" not in str(two.shown("blog"))
    two.stand("blog")
    two.project("unjoin", str(shop.project))
    print(two.shown("blog"), two.shown("shop"))
    # Apart again, the shop's word is not the blog's.
    assert "Dmitri" in str(two.shown("blog"))
    await call_tool(two.server, "memory_remove", {"id": new})
    assert "Dmitri" in str(two.shown("blog"))


async def test_removed_while_one_and_then_apart(two: Two) -> None:
    """What the shop said while the two were one was shown in the blog: the fact
    was outdated then and is so after they are parted."""
    old = await two.save("blog", OLD, scope="tools")
    shop = two.home(await two.save("shop", "The shop sells quaggas.", scope="tools"))
    two.stand("blog")
    two.project("merge", str(shop.project))
    new = await two.save("shop", NEW, scope="tools", supersedes=[old])
    await call_tool(two.server, "memory_remove", {"id": new, "restorable": True, "reason": "x"})
    assert "Dmitri" not in str(two.shown("blog"))
    two.stand("blog")
    two.project("unjoin", str(shop.project))
    assert "Dmitri" not in str(two.shown("blog"))
    # And one again.
    two.project("merge", str(shop.project))
    assert "Dmitri" not in str(two.shown("blog"))
