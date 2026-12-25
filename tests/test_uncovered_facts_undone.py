"""A fact that was replaced and is out of force stays so through what replaces
it for a while: a write that is undone, and one that only another project is
shown. And one that held does so again.
"""

from __future__ import annotations

from pathlib import Path

from bettermemory.identity import Actor
from bettermemory.rollback import apply_rollback, plan_rollback, store_slots

from ._review_rows import Harness
from .test_uncovered_facts import (
    NEW,
    NEWER,
    OLD,
    _at,
    _brief,
    _delivered,
    _remove,
    _replace,
    _returned,
    _setup,
    _tool,
    h,
)

__all__ = ["_setup", "h"]


def _undo(h: Harness, client: str) -> None:
    slots = store_slots(h.store)
    plan = plan_rollback(h.store.load_all(), client=client, slots=slots)
    apply_rollback(h.store, plan)


async def test_a_write_removed_restored_and_undone_leaves_the_fact(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW, "hermes")
    await _remove(h, new, "restorable")
    await _tool(h, "memory_admin", action="restore", id=new)
    _undo(h, "hermes")
    assert _delivered(h, old)


async def test_a_value_put_back_does_not_bring_back_what_it_had_linked(
    h: Harness,
) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    key = ["tools", "key:billing-owner"]
    h.as_host("claude")
    first = await h.write("Gil signs the bills.", scopes=key)
    h.as_host("hermes")
    done = await h.write(NEWER, scopes=key, supersedes=[old])
    assert (done["status"], done["id"]) == ("committed", first["id"])
    _undo(h, "hermes")
    assert h.store.load_one(first["id"]).body.startswith("Gil")
    assert not _delivered(h, old)


async def test_a_removal_elsewhere_says_nothing_of_what_is_replaced_at_home(
    h: Harness, tmp_path: Path
) -> None:
    """A word that it holds would bring it back on a device that has removed
    the one at home."""
    home = _at(h, tmp_path / "other")
    old = h.store.write(content=OLD, scopes=["tools"], home=home).id
    link = {"type": "supersedes", "target_id": old}
    own = h.store.write(content=NEW, scopes=["tools"], home=home, links=[link]).id
    h.store.tombstone(own, "gone")
    h.store.write(content=NEWER, scopes=["tools"], home=home, links=[link])
    elsewhere = _replace(h, old, "Hana owns billing.")
    said = _returned(h.store)
    assert "uncovered" not in await _remove(h, elsewhere, "forget")
    assert _returned(h.store) == said


KEY = ["tools", "key:billing-owner"]
HANA = "Hana owns billing."


async def _again(h: Harness, record_id: str) -> None:
    """Removed by mistake, and restored."""
    await _remove(h, record_id, "restorable")
    await _tool(h, "memory_admin", action="restore", id=record_id)


async def _slot(h: Harness, old: str) -> str:
    """A slot of claude's that hermes writes into, replacing `old`."""
    h.as_host("claude")
    first = await h.write("Gil signs the bills.", scopes=KEY)
    h.as_host("hermes")
    done = await h.write("Gus signs the bills.", scopes=KEY, supersedes=[old])
    assert (done["status"], done["id"]) == ("committed", first["id"]), done
    h.as_host(None)
    return str(first["id"])


async def test_a_second_undo_does_not_bring_back_the_start_of_a_chain(
    h: Harness,
) -> None:
    old, other = h.seed(OLD), h.seed("Dmitri signs the invoices.")
    links = [{"type": "supersedes", "target_id": i} for i in (old, other)]
    mid = h.store.write(
        content=NEW,
        scopes=["tools"],
        home=h.home,
        links=links,
        actor=Actor(client="hermes"),
    ).id
    end = _replace(h, mid, NEWER)
    _undo(h, "hermes")
    assert _brief(h, "first") == (end,)
    _replace(h, old, HANA, "hermes")
    _undo(h, "hermes")
    assert _brief(h, "second") == (end,)


async def test_an_undo_of_the_middle_and_another_leaves_the_end(h: Harness) -> None:
    old = h.seed(OLD)
    mid = _replace(h, old, NEW, "hermes")
    await _again(h, mid)
    end = _replace(h, mid, NEWER)
    _replace(h, old, HANA, "hermes")
    _undo(h, "hermes")
    assert _brief(h, "undone") == (end,)


async def test_a_memory_and_then_a_slot_undone_in_one_run(h: Harness) -> None:
    old = h.seed(OLD)
    await _again(h, _replace(h, old, NEW, "hermes"))
    slot = await _slot(h, old)
    _undo(h, "hermes")
    assert set(_brief(h, "undone")) == {old, slot}


async def test_a_slot_and_then_a_memory_undone_in_one_run(h: Harness) -> None:
    old = h.seed(OLD)
    slot = await _slot(h, old)
    await _again(h, slot)
    _replace(h, old, NEW, "hermes")
    _undo(h, "hermes")
    assert set(_brief(h, "undone")) == {old, slot}
