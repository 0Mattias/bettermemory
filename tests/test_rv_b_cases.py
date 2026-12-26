"""Single cases, each a few acts of a user, by what a new session is shown."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from bettermemory import store_records
from bettermemory.identity import Actor
from bettermemory.outside_input import confirm
from bettermemory.rollback import apply_rollback, plan_rollback, store_slots

from ._review_rows import Harness
from .test_uncovered_facts import (
    NEW, NEWER, OLD, _brief, _delivered, _remove, _replace, _returned, _setup, _tool, h,
)
from .test_uncovered_facts_undone import HANA, KEY, _again, _slot, _undo
from .test_uncovered_facts_waiting import WIKI, _from_the_web, _no_outside_input

__all__ = ["_no_outside_input", "_setup", "h"]


class Killed(BaseException):
    pass


async def test_a_tombstone_pruned_under_another(h: Harness) -> None:
    """Elena replaced Dmitri and was removed, and the tombstone is pruned while
    another one replaces Dmitri. That one is undone."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    _replace(h, old, NEWER, "hermes")
    await _remove(h, new, "restorable")
    h.store.prune_tombstones(timedelta(days=-1))
    assert not _delivered(h, old)
    _undo(h, "hermes")
    assert not _delivered(h, old)


async def test_a_tombstone_pruned_then_let_go(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    await _remove(h, new, "restorable")
    h.store.prune_tombstones(timedelta(days=-1))
    assert not _delivered(h, old)


@pytest.mark.parametrize("at", range(1, 6))
@pytest.mark.parametrize("was_out", [True, False])
async def test_an_undo_of_a_slot_that_is_stopped(
    h: Harness, monkeypatch: pytest.MonkeyPatch, at: int, was_out: bool
) -> None:
    """A fact that is outdated, linked by a value of hermes's in claude's slot."""
    old = h.seed(OLD)
    if was_out:
        await _remove(h, _replace(h, old, NEW), "forget")
    await _slot(h, old)
    real, n = type(h.store)._move_head, [0]

    def moved(self):  # type: ignore[no-untyped-def]
        done = real(self)
        n[0] += 1
        if n[0] == at:
            raise Killed
        return done

    monkeypatch.setattr(type(h.store), "_move_head", moved)
    stopped = False
    try:
        _undo(h, "hermes")
    except Killed:
        stopped = True
    monkeypatch.setattr(type(h.store), "_move_head", real)
    print(at, "stopped", stopped, n, h.store.returned_rows())
    mid = _delivered(h, old)
    _undo(h, "hermes")
    assert (mid, _delivered(h, old)) == (not was_out, not was_out)


async def test_a_slot_rewritten_keeps_a_fact_out(h: Harness) -> None:
    """The slot's value that replaced the fact is itself replaced in place."""
    old = h.seed(OLD)
    slot = await _slot(h, old)
    h.as_host("claude")
    done = await h.write("Mo signs the bills.", scopes=KEY)
    assert done["id"] == slot
    print(h.store.load_one(slot).links)
    assert not _delivered(h, old)
    await _remove(h, slot, "forget")
    assert not _delivered(h, old)


async def test_a_waiting_value_of_a_slot(h: Harness) -> None:
    old = h.seed(OLD)
    slot = await _slot(h, old)
    waits = await _from_the_web(h, slot, "Zed signs the bills, says the wiki.")
    assert set(_brief(h, "a")) == {slot}
    await _remove(h, slot, "forget")
    assert _brief(h, "b") == ()
    confirm(h.recorder, waits)
    assert _brief(h, "c") == (waits,)


async def test_an_edit_makes_one_that_waited_clean(h: Harness) -> None:
    """Confirmed, then edited in a session that read the web: it waits again,
    as an edit, and replaces what it did."""
    old = h.seed(OLD)
    waits = await _from_the_web(h, old)
    confirm(h.recorder, waits)
    h.recorder.record("outside_input", id=waits, door="update", tools=["WebFetch"],
                      owner_lines=[])
    print(_brief(h, "x"))
    assert not _delivered(h, old)
    await _remove(h, waits, "forget")
    assert not _delivered(h, old)


@pytest.mark.parametrize("how", ["restorable", "forget"])
async def test_undo_then_restore_then_remove(h: Harness, how: str) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW, "hermes")
    _undo(h, "hermes")
    assert _delivered(h, old)
    await _tool(h, "memory_admin", action="restore", id=new)
    assert not _delivered(h, old)
    await _remove(h, new, how)
    assert not _delivered(h, old)


async def test_undone_then_forgotten(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW, "hermes")
    other = _replace(h, old, NEWER, "zed")
    _undo(h, "hermes")
    await _remove(h, new, "forget")
    _undo(h, "zed")
    assert _delivered(h, old), other


async def test_said_again_while_replaced(h: Harness) -> None:
    """Dmitri was out, Farid replaced Dmitri, the user says that Dmitri holds, and
    Farid is forgotten: what Farid replaced is outdated."""
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    farid = _replace(h, old, NEWER)
    await _tool(h, "memory_update", id=old, content="Dmitri owns billing!", standing=0.0)
    assert not _delivered(h, old)
    res = await _remove(h, farid, "forget")
    assert [r["id"] for r in res["uncovered"]] == [old]
    assert not _delivered(h, old)


async def test_since_undoes_the_later_alone(h: Harness) -> None:
    old = h.seed(OLD)
    first = _replace(h, old, NEW, "hermes")
    since = datetime.now(timezone.utc)
    second = _replace(h, first, NEWER, "hermes")
    plan = plan_rollback(h.store.load_all(), client="hermes", since=since,
                         slots=store_slots(h.store))
    apply_rollback(h.store, plan)
    assert _delivered(h, first) and not _delivered(h, old), second
    _undo(h, "hermes")
    assert _delivered(h, old)


async def test_the_older_undone_first(h: Harness) -> None:
    """old <- a(hermes) <- b(zed). hermes is undone, then zed."""
    old = h.seed(OLD)
    a = _replace(h, old, NEW, "hermes")
    b = _replace(h, a, NEWER, "zed")
    _undo(h, "hermes")
    assert _brief(h, "1") == (b,)
    _undo(h, "zed")
    assert _brief(h, "2") == (old,)


async def test_undone_and_the_end_let_go(h: Harness) -> None:
    """old <- a(hermes) <- b. hermes undone, then b lets everything go."""
    old = h.seed(OLD)
    a = _replace(h, old, NEW, "hermes")
    b = _replace(h, a, NEWER, "zed")
    _undo(h, "hermes")
    await _tool(h, "memory_update", id=b, links=[])
    assert set(_brief(h, "1")) == {old, b}
