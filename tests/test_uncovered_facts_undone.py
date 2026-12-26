"""A fact that was replaced and is out of force stays so through what replaces
it for a while: a write that is undone, and one that only another project is
shown. And one that held does so again.
"""

from __future__ import annotations

from pathlib import Path

import pytest

from bettermemory.identity import Actor
from bettermemory.membership import GLOBAL
from bettermemory.rollback import apply_rollback, plan_rollback, store_slots
from bettermemory.store import RecordHome

from ._review_rows import Harness
from .test_uncovered_facts import (
    NEW,
    NEWER,
    OLD,
    REMOVALS,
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
    assert not apply_rollback(h.store, plan).failures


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


async def test_a_slot_undone_after_another_one_let_the_fact_go(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    await _again(h, new)
    slot = await _slot(h, old)
    await _tool(h, "memory_update", id=new, links=[])
    await _remove(h, new, "forget")
    _undo(h, "hermes")
    assert set(_brief(h, "undone")) == {old, slot}


@pytest.mark.parametrize("how", [*REMOVALS, "both"])
@pytest.mark.parametrize("chained", [True, False])
async def test_an_undo_does_not_bring_back_what_one_removed_since_replaced(
    h: Harness, how: str, chained: bool
) -> None:
    """While the undone write replaced the fact, no mark said that the other one
    did too. Set aside first and forgotten later, it is said all the same."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    _replace(h, new if chained else old, NEWER, "hermes")
    if how == "both":
        await _remove(h, new, "restorable")
        how = "forget"
    await _remove(h, new, how)
    assert h.store.returned_rows() == {}
    _undo(h, "hermes")
    assert not _delivered(h, old)


async def test_an_undo_brings_back_what_an_earlier_undo_had_let_go(h: Harness) -> None:
    """The first undone write leaves a tombstone that links the fact, beside one
    that still replaces it. It is no replacement removed."""
    old = h.seed(OLD)
    _replace(h, old, NEW, "claude")
    _replace(h, old, NEWER, "hermes")
    _undo(h, "claude")
    assert not _delivered(h, old)
    _undo(h, "hermes")
    assert _delivered(h, old)


async def test_the_fact_was_said_to_hold_after_the_removal(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    _replace(h, old, NEWER, "hermes")
    await _remove(h, new, "restorable")
    await _tool(h, "memory_update", id=old, content=OLD, standing=0.0)
    _undo(h, "hermes")
    assert _delivered(h, old)


async def test_restored_then_let_go_then_the_other_undone(h: Harness) -> None:
    """Removed by mistake, restored, and corrected: it replaces nothing."""
    old = h.seed(OLD)
    first = _replace(h, old, NEW)
    _replace(h, old, NEWER, "hermes")
    await _again(h, first)
    res = await _tool(h, "memory_update", id=first, links=[])
    assert res["status"] == "committed", res
    _undo(h, "hermes")
    assert _delivered(h, old)


async def test_restored_then_both_undone_apart(h: Harness) -> None:
    old = h.seed(OLD)
    first = _replace(h, old, NEW, "hermes")
    _replace(h, old, NEWER, "claude")
    await _again(h, first)
    _undo(h, "hermes")
    _undo(h, "claude")
    assert _delivered(h, old)


async def test_restored_then_let_go_and_the_other_let_go(h: Harness) -> None:
    old = h.seed(OLD)
    first, second = _replace(h, old, NEW), _replace(h, old, NEWER)
    await _again(h, first)
    await _tool(h, "memory_update", id=first, links=[])
    await _tool(h, "memory_update", id=second, links=[])
    assert _delivered(h, old)


async def test_a_rollback_says_nothing_new_of_a_fact_it_did_not_touch(
    h: Harness,
) -> None:
    """A slot of one project linked a fact of every project, which another
    memory had put out before. Undoing the slot changes nothing of that, and a
    second word would stand over one another device said in between."""
    wide = RecordHome(GLOBAL, None, "everywhere")
    old = h.store.write(content=OLD, scopes=["tools"], home=wide).id
    link = [{"type": "supersedes", "target_id": old}]
    new = h.store.write(content=NEW, scopes=["tools"], home=wide, links=link).id
    await _remove(h, new, "forget")
    mark = h.store.returned_rows([old])
    assert mark
    await _slot(h, old)
    assert h.store.returned_rows([old]) == mark
    said = _returned(h.store)
    _undo(h, "hermes")
    assert h.store.returned_rows([old]) == mark
    assert _returned(h.store) == said


async def test_a_rollback_of_a_slot_whose_link_another_one_has_too(
    h: Harness,
) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    _replace(h, old, HANA)
    await _slot(h, old)
    said = _returned(h.store)
    _undo(h, "hermes")
    assert h.store.returned_rows() == {} and _returned(h.store) == said


async def test_the_fact_was_restored_while_replaced(h: Harness) -> None:
    """Removed itself and restored by the user, it was out before that."""
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    _replace(h, old, NEWER, "hermes")
    await _remove(h, old, "restorable")
    _undo(h, "hermes")
    await _tool(h, "memory_admin", action="restore", id=old)
    assert _delivered(h, old)
    _replace(h, old, HANA, "zed")
    _undo(h, "zed")
    assert _delivered(h, old)
