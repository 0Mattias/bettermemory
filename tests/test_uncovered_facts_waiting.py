"""A memory that waits for the user (`outside_input`) replaces nothing until it
is confirmed: beside a fact whose replacement goes, refused, and confirmed."""

from __future__ import annotations

from collections.abc import Iterator
from typing import Any

import pytest

from bettermemory import identity
from bettermemory.outside_input import CONFIRMED_KIND, OUTSIDE, confirm

from ._review_rows import Harness
from .test_uncovered_facts import (
    NEW,
    NEWER,
    OLD,
    REMOVALS,
    _brief,
    _remove,
    _replace,
    _returned,
    _setup,
    _tool,
    h,
)
from .test_uncovered_facts_undone import _undo

__all__ = ["_setup", "h"]

WIKI = "Hana owns billing since May, says the wiki."


@pytest.fixture(autouse=True)
def _no_outside_input() -> Iterator[None]:
    OUTSIDE.clear()
    yield
    OUTSIDE.clear()


async def _from_the_web(
    h: Harness, old: str | None, text: str = NEWER, client: str | None = None
) -> str:
    """A memory that replaces `old` once the user has confirmed it."""
    with h.monkeypatch.context() as patch:
        patch.setattr(identity, "current_harness_session", lambda *a, **k: "web")
        OUTSIDE.note(h.store.path, "web", "WebFetch")
        if client is not None:
            patch.setenv(identity.ENV_CLIENT, client)
        links: dict[str, Any] = {} if old is None else {"supersedes": [old]}
        done = await h.write(text, **links)
        OUTSIDE.clear()
    assert done["status"] == "committed", done
    return str(done["id"])


@pytest.mark.parametrize("how", REMOVALS)
@pytest.mark.parametrize("chained", [True, False])
async def test_what_replaced_a_fact_goes_while_another_waits(
    h: Harness, how: str, chained: bool
) -> None:
    """The reply names the fact, and the one that waits changes nothing of it,
    nor does its removal."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    waits = await _from_the_web(h, new if chained else old)
    assert _brief(h, "before") == (new,)
    res = await _remove(h, new, how)
    assert [row["id"] for row in res["uncovered"]] == [old]
    assert _brief(h, "after") == ()
    said = _returned(h.store)
    assert "uncovered" not in await _remove(h, waits, how)
    assert _brief(h, "refused") == () and _returned(h.store) == said


async def test_an_outdated_fact_stays_out_under_two_that_wait(h: Harness) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    said = _returned(h.store)
    one, two = await _from_the_web(h, old), await _from_the_web(h, old, WIKI)
    assert _brief(h, "both") == ()
    await _remove(h, one, "forget")
    assert _brief(h, "one") == ()
    await _remove(h, two, "restorable")
    await _tool(h, "memory_admin", action="restore", id=two)
    assert _brief(h, "restored") == ()
    assert not [row for row in _returned(h.store)[len(said) :] if old in row[1]]


@pytest.mark.parametrize("how", REMOVALS)
async def test_a_fact_holds_when_what_waited_to_replace_it_goes(
    h: Harness, how: str
) -> None:
    old = h.seed(OLD)
    one, two = await _from_the_web(h, old), await _from_the_web(h, old, WIKI)
    for record_id in (one, two):
        assert _brief(h, f"before {record_id}") == (old,)
        assert "uncovered" not in await _remove(h, record_id, how)
    assert _brief(h, "after") == (old,)
    if how == "restorable":
        await _tool(h, "memory_admin", action="restore", id=one)
        assert _brief(h, "restored") == (old,)


async def test_an_undo_beside_one_that_waits(h: Harness) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    new = _replace(h, old, "Gil owns billing.", "hermes")
    await _from_the_web(h, old)
    assert _brief(h, "before") == (new,)
    _undo(h, "hermes")
    assert _brief(h, "undone") == ()


async def test_one_that_waits_goes_and_what_waited_over_it_is_undone(
    h: Harness,
) -> None:
    """Neither had replaced the fact, which holds all along."""
    old = h.seed(OLD)
    first = await _from_the_web(h, old, client="hermes")
    await _from_the_web(h, first, NEWER + " Since May.", client="hermes")
    assert _brief(h, "both") == (old,)
    await _remove(h, first, "forget")
    assert _brief(h, "one") == (old,)
    _undo(h, "hermes")
    assert _brief(h, "undone") == (old,)


async def test_a_waiting_one_is_given_its_link_by_an_update(h: Harness) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    waits = await _from_the_web(h, None, "Farid signs what the shop pays for quaggas.")
    link = [{"type": "supersedes", "target_id": old}]
    res = await _tool(h, "memory_update", id=waits, links=link)
    assert res["status"] == "committed", res
    assert _brief(h, "linked") == ()
    # Nor does taking it off say that the fact holds: it never replaced it.
    await _tool(h, "memory_update", id=waits, links=[])
    assert _brief(h, "unlinked") == ()


@pytest.mark.parametrize("was_out", [False, True])
async def test_once_confirmed_it_replaces_what_it_links(
    h: Harness, was_out: bool
) -> None:
    """The mark goes in the transaction of the confirmation, and comes back with
    the removal."""
    old = h.seed(OLD)
    if was_out:
        await _remove(h, _replace(h, old, NEW), "forget")
    waits = await _from_the_web(h, old)
    assert bool(h.store.returned_rows([old])) == was_out
    confirm(h.recorder, waits)
    assert h.store.returned_rows([old]) == {}
    assert _brief(h, "confirmed") == (waits,)
    kinds = [str(row.kind) for row in h.store.log_rows()]
    after = kinds[kinds.index(CONFIRMED_KIND) + 1 :]
    assert ("returned_delete" in after) == was_out
    res = await _remove(h, waits, "restorable")
    assert [row["id"] for row in res["uncovered"]] == [old]
    assert _brief(h, "removed") == ()


@pytest.mark.parametrize("was_out", [False, True])
async def test_an_undo_of_one_that_was_confirmed(h: Harness, was_out: bool) -> None:
    old = h.seed(OLD)
    if was_out:
        await _remove(h, _replace(h, old, NEW), "forget")
    confirm(h.recorder, await _from_the_web(h, old, client="hermes"))
    _undo(h, "hermes")
    assert _brief(h, "undone") == (() if was_out else (old,))


async def test_a_confirmed_one_lets_the_fact_go(h: Harness) -> None:
    """The user says that both hold."""
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    waits = await _from_the_web(h, old)
    confirm(h.recorder, waits)
    await _tool(h, "memory_update", id=waits, links=[])
    assert set(_brief(h, "both")) == {old, waits}


@pytest.mark.parametrize("was_out", [False, True])
async def test_a_step_on_the_way_to_one_that_waits_for_nobody_counts(
    h: Harness, was_out: bool
) -> None:
    """A clean memory replaced the one that waits: what that one would have
    replaced is outdated, and still is when both are gone."""
    old = h.seed(OLD)
    if was_out:
        await _remove(h, _replace(h, old, NEW), "forget")
    waits = await _from_the_web(h, old)
    end = _replace(h, waits, WIKI)
    assert _brief(h, "end") == (end,)
    assert h.store.returned_rows([old]) == {}
    res = await _remove(h, end, "forget")
    assert {row["id"] for row in res["uncovered"]} == {old, waits}
    assert _brief(h, "removed") == ()


async def test_an_undo_of_what_replaced_one_that_waits(h: Harness) -> None:
    """The fact holds as it did beside the one that waits."""
    old = h.seed(OLD)
    _replace(h, await _from_the_web(h, old), WIKI, "hermes")
    _undo(h, "hermes")
    assert _brief(h, "undone") == (old,)


async def test_what_waited_over_one_that_waited_replaces_once_confirmed(
    h: Harness,
) -> None:
    old = h.seed(OLD)
    first = await _from_the_web(h, old)
    second = await _from_the_web(h, first, WIKI)
    await _remove(h, first, "restorable")
    assert _brief(h, "waits") == (old,)
    confirm(h.recorder, second)
    assert _brief(h, "confirmed") == (second,)
