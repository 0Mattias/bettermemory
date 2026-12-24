"""A plain fact whose replacement is removed does not hold again.

"Dmitri owns billing" was replaced by "Elena owns billing". Asked to
forget who owns billing, the agent removed the second memory, and the
first was in force again: the next session's brief gave it as current, and
the reply had said nothing about it. A standing memory in the same place
is held and named (ENG-200, `test_reentry_hold`), but a forget named none
of those either, since it leaves no tombstone whose links could be read.

The reply now names each memory the removal uncovered with the calls that
settle it, and nothing delivers it as current until one of them is made.
"""

from __future__ import annotations

import os
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from bettermemory import standing
from bettermemory.admission import EVERY_RECORD
from bettermemory.handlers.restore import restore_with_trust_check
from bettermemory.identity import Actor
from bettermemory.in_force import in_force
from bettermemory.recall import RecallState, session_brief
from bettermemory.rollback import apply_rollback, plan_rollback
from bettermemory.store import StandingAnswer

from ._mcp import call_tool
from ._review_rows import FACTS, Harness, fix_origin_and_identity, set_tau

OLD = "Dmitri owns billing."
NEW = "Elena owns billing."
NEWER = "Farid owns billing."

#: The two removals `memory_remove` makes.
REMOVALS: dict[str, dict[str, Any]] = {
    "forget": {},
    "restorable": {"restorable": True, "reason": "asked to"},
}


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    yield


@pytest.fixture
def h(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Harness:
    return Harness(tmp_path / "store", monkeypatch)


def _replace(h: Harness, target: str, text: str, client: str | None = None) -> str:
    """A memory that replaces `target`, written straight to the store."""
    return h.store.write(
        content=text,
        scopes=["tools"],
        origin=h.store.load_one(target).origin,
        home=h.home,
        links=[{"type": "supersedes", "target_id": target}],
        actor=None if client is None else Actor(client=client),
    ).id


async def _tool(h: Harness, name: str, **args: Any) -> Any:
    found = await call_tool(h.server, name, args)
    return found["result"] if set(found) == {"result"} else found


async def _remove(h: Harness, record_id: str, how: str) -> dict[str, Any]:
    res: dict[str, Any] = await _tool(h, "memory_remove", id=record_id, **REMOVALS[how])
    assert res["removed"] == record_id, res
    return res


def _delivered(h: Harness, record_id: str) -> bool:
    """Whether `record_id` is delivered in its own slot."""
    found = in_force(h.store, [record_id], EVERY_RECORD)[record_id]
    return not found.history and not found.held


def _brief(h: Harness, session: str) -> tuple[str, ...]:
    """The ids the brief of a new session prints."""
    return session_brief(
        store=h.store,
        config=h.config,
        state=RecallState(),
        cwd=Path(os.getcwd()),
        session_id=session,
        source="startup",
        transcript_path=None,
    ).ids


# ---------------------------------------------------------------------------
# The case
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("how", REMOVALS)
async def test_a_removal_names_the_fact_it_uncovers_and_no_brief_gives_it(
    h: Harness, how: str
) -> None:
    kept = h.seed(FACTS[0])
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    assert set(_brief(h, "before")) == {kept, new}
    res = await _remove(h, new, how)
    assert [(row["id"], row["text"]) for row in res["uncovered"]] == [(old, OLD)]
    assert "held" not in res
    assert f'memory_remove(id="{old}")' in res["hint"]
    assert f'memory_update(id="{old}", standing=<0 to 1>)' in res["hint"]
    assert _brief(h, "after") == (kept,)
    assert h.store.log_verify()["status"] == "ok"


async def test_a_search_and_a_show_say_that_it_is_out_of_force(h: Harness) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    hits = await _tool(h, "memory_search", query="who owns billing")
    assert [(hit["id"], hit.get("held")) for hit in hits] == [(old, True)]
    shown = await _tool(h, "memory_show", id=old)
    assert shown["held"] is True
    assert "standing memory" not in shown["held_hint"]
    assert f'memory_remove(id="{old}")' in shown["held_hint"]


async def test_a_removal_that_uncovers_nothing_says_nothing(h: Harness) -> None:
    old = h.seed(OLD)
    first = _replace(h, old, NEW)
    _replace(h, old, NEWER)
    for record_id in (first, h.seed(FACTS[0])):
        res = await _remove(h, record_id, "forget")
        assert "uncovered" not in res and "hint" not in res


async def test_restoring_the_removed_memory_puts_everything_back(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    before = in_force(h.store, [old, new], EVERY_RECORD)
    await _remove(h, new, "restorable")
    res = await _tool(h, "memory_admin", action="restore", id=new)
    assert res["status"] == "committed", res
    assert in_force(h.store, [old, new], EVERY_RECORD) == before
    assert old not in h.store.returned_rows()
    assert _brief(h, "restored") == (new,)


# ---------------------------------------------------------------------------
# A chain
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("how", REMOVALS)
async def test_the_middle_of_a_chain_leaves_only_its_end_in_force(
    h: Harness, how: str
) -> None:
    """With its middle gone nothing links the oldest value to the newest,
    so both read as current."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    newer = _replace(h, new, NEWER)
    res = await _remove(h, new, how)
    assert [row["id"] for row in res["uncovered"]] == [old]
    assert _brief(h, "middle") == (newer,)
    if how == "restorable":
        await _tool(h, "memory_admin", action="restore", id=new)
        found = in_force(h.store, [old, new], EVERY_RECORD)
        assert {found[old].id, found[new].id} == {newer}
        assert h.store.returned_rows() == {}


async def test_each_removal_down_a_chain_names_the_next(h: Harness) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    newer = _replace(h, new, NEWER)
    for record_id, under in ((newer, new), (new, old)):
        res = await _remove(h, record_id, "forget")
        assert [row["id"] for row in res["uncovered"]] == [under]
        assert _brief(h, f"without {record_id}") == ()
    assert "uncovered" not in await _remove(h, old, "forget")


# ---------------------------------------------------------------------------
# Back in force
# ---------------------------------------------------------------------------


async def test_its_own_update_puts_it_back_in_force(h: Harness) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    res = await _tool(h, "memory_update", id=old, standing=0.1)
    assert res["status"] == "committed", res
    assert _brief(h, "again") == (old,)
    assert "held" not in await _tool(h, "memory_show", id=old)


async def test_the_same_statement_written_again_is_told_how(h: Harness) -> None:
    """The write is refused as a duplicate of a memory nothing delivers. It
    does not put that memory back, since overlap reads only the words."""
    old = h.seed(FACTS[0])
    await _remove(h, _replace(h, old, NEW), "forget")
    res = await h.write(FACTS[0])
    assert res["status"] == "duplicate", res
    assert f'memory_update(id="{old}", standing=<0 to 1>)' in res["hint"]
    assert not _delivered(h, old)


async def test_a_dropped_link_says_the_older_fact_holds(h: Harness) -> None:
    """It is in force at once, and removing the other memory later does
    not take it out."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    res = await _tool(h, "memory_update", id=new, links=[])
    assert res["status"] == "committed", res
    assert _delivered(h, old)
    assert "uncovered" not in await _remove(h, new, "forget")
    assert _delivered(h, old)


def test_a_fact_restored_itself_is_in_force(h: Harness) -> None:
    old = h.seed(OLD)
    h.store.tombstone(old, "set aside")
    restore_with_trust_check(h.store, old)
    assert h.store.returned_rows()[old]["via"] == old
    assert _delivered(h, old)


def test_a_rollback_puts_back_what_its_writes_replaced(h: Harness) -> None:
    """It undoes the write, so what the write replaced holds as before;
    not where a kept write had replaced that one in turn."""
    old, older = h.seed(OLD), h.seed(FACTS[0])
    _replace(h, old, NEW, "hermes")
    middle = _replace(h, older, FACTS[1], "hermes")
    newest = _replace(h, middle, FACTS[2], "claude-code")
    report = plan_rollback(h.store.load_all(), client="hermes")
    report = apply_rollback(h.store, report)
    assert len(report.actions_taken) == 2, report
    assert _delivered(h, old)
    assert _delivered(h, newest)
    assert not _delivered(h, older)


# ---------------------------------------------------------------------------
# Beside a standing memory
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("how", REMOVALS)
async def test_a_standing_memory_is_named_under_held_by_both_removals(
    h: Harness, how: str
) -> None:
    rule, fact = h.seed(FACTS[0]), h.seed(OLD)
    h.store.put_standing(rule, StandingAnswer(0.9, "asked", "test/test"))
    both = h.store.write(
        content=NEW,
        scopes=["tools"],
        home=h.home,
        links=[{"type": "supersedes", "target_id": i} for i in (rule, fact)],
    ).id
    res = await _remove(h, both, how)
    assert [row["id"] for row in res["held"]] == [rule]
    assert [row["id"] for row in res["uncovered"]] == [fact]
    assert res["hint"].index("`held`") < res["hint"].index("`uncovered`")
    assert standing.held_ids(h.store) == {rule}
    assert standing.uncovered_ids(h.store) == {fact}
