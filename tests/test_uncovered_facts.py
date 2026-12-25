"""A plain fact whose replacement is removed does not hold again.

"Dmitri owns billing" was replaced by "Elena owns billing". Asked to
forget who owns billing, the agent removed the second memory, and the
first was in force again: the next session's brief gave it as current, and
the reply had said nothing about it. A standing memory in the same place
is held and named (ENG-200, `test_reentry_hold`), but a forget named none
of those either, since it leaves no tombstone whose links could be read.

The reply now names each memory the removal uncovered with the calls that
settle it, and nothing delivers it as current until one of them is made.

Two readers then found that this held too much: a fact another project had
in force all along, and the rewrite of what was to stay once a private
detail was forgotten. A fact is held only where the removed memory had
replaced it for everyone who is shown it, and a held one refuses nothing.
"""

from __future__ import annotations

import dataclasses
import json
import os
from collections.abc import Iterator
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import standing, store_returned
from bettermemory.admission import EVERY_RECORD, Admission, covers
from bettermemory.handlers.restore import restore_with_trust_check
from bettermemory.identity import Actor
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.recall import RecallState, session_brief
from bettermemory.rollback import apply_rollback, plan_rollback
from bettermemory.models import LinkType, MemoryLink, generate_ulid
from bettermemory.store import StandingAnswer, Store

from ._mcp import call_tool
from ._review_rows import FACTS, Harness, fix_origin_and_identity, set_tau
from .test_membership_security import Lab, checkout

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
    assert f'memory_update(id="{old}", content=' in res["hint"]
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
    """With its middle gone nothing linked the oldest value to the newest,
    so both read as current. The newest takes the link over, and nothing
    else in it changes."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    newer = _replace(h, new, NEWER)
    before = h.store.load_one(newer)
    res = await _remove(h, new, how)
    assert "uncovered" not in res and h.store.returned_rows() == {}
    after = h.store.load_one(newer)
    assert after.model_copy(update={"links": before.links}) == before
    hits = await _tool(h, "memory_search", query="who owns billing")
    assert {hit["id"]: hit.get("superseded_by") for hit in hits} == {
        newer: None,
        old: [newer],
    }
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


@pytest.mark.parametrize("way", ["content", "restore"])
async def test_its_text_or_its_restore_puts_it_back_in_force(
    h: Harness, way: str
) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    if way == "content":
        res = await _tool(h, "memory_update", id=old, content=OLD, standing=0.1)
    else:
        res = await _tool(h, "memory_admin", action="restore", id=old)
    assert res["status"] == "committed", res
    assert "in force again" in res["hint"] and "uncovered" not in res
    assert _brief(h, "again") == (old,)
    assert "held" not in await _tool(h, "memory_show", id=old)


@pytest.mark.parametrize(
    "edit", [{"scopes": ["tools", "ops"]}, {"standing": 0.1}, {"confidence": "low"}]
)
async def test_any_other_change_leaves_it_out_and_says_so(
    h: Harness, edit: dict[str, Any]
) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    res = await _tool(h, "memory_update", id=old, **edit)
    assert res["status"] == "committed", res
    assert [row["id"] for row in res["uncovered"]] == [old]
    assert f'memory_update(id="{old}", content=' in res["hint"]
    assert not _delivered(h, old)


async def test_a_check_leaves_it_out_and_says_so(h: Harness) -> None:
    """`verified=True` says that the memory holds, and puts nothing back."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    res = await _tool(h, "memory_update", id=old, verified=True)
    assert "verified" in res and res["superseded_by"] == [new]
    await _remove(h, new, "forget")
    res = await _tool(h, "memory_update", id=old, verified=True)
    assert "verified" in res and [row["id"] for row in res["uncovered"]] == [old]
    assert f'memory_update(id="{old}", content=' in res["hint"]
    assert not _delivered(h, old)


async def test_a_new_value_in_its_slot_is_in_force(h: Harness) -> None:
    """A write to a key takes the place of the memory that holds it. When
    that one was held, the value it had was, and not the one written now."""
    key = ["tools", "key:billing-owner"]
    old = (await h.write(OLD, scopes=key))["id"]
    await _remove(h, _replace(h, old, NEW), "forget")
    assert not _delivered(h, old)
    done = await h.write(NEWER, scopes=key)
    assert (done["status"], done["id"]) == ("committed", old)
    assert _delivered(h, old) and _brief(h, "next") == (old,)
    [hit] = await _tool(h, "memory_search", query="who owns billing")
    assert hit["id"] == old and "held" not in hit


async def test_a_restore_of_a_memory_in_force_is_still_refused(h: Harness) -> None:
    with pytest.raises(Exception, match=r"active|tombston"):
        await _tool(h, "memory_admin", action="restore", id=h.seed(OLD))


async def test_a_link_to_what_it_replaces_puts_it_back(h: Harness) -> None:
    """Held, it would take the other memory's slot and deliver nothing."""
    old, other = h.seed(OLD), h.seed(NEWER)
    await _remove(h, _replace(h, old, NEW), "forget")
    link = {"type": "supersedes", "target_id": other}
    res = await _tool(h, "memory_update", id=old, links=[link])
    assert "in force again" in res["hint"], res
    assert _brief(h, "linked") == (old,)


async def test_the_start_of_a_chain_does_not_come_back_beside_its_end(
    h: Harness,
) -> None:
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    newer = _replace(h, new, NEWER)
    await _remove(h, new, "forget")
    res = await _tool(h, "memory_update", id=old, content=OLD, standing=0.1)
    assert res["status"] == "committed" and res["superseded_by"] == [newer], res
    assert f'supersedes=["{newer}"]' in res["hint"]
    assert _brief(h, "chain") == (newer,)
    # Its end forgotten too, the start is named and can come back.
    res = await _remove(h, newer, "forget")
    assert [row["id"] for row in res["uncovered"]] == [old]
    await _tool(h, "memory_admin", action="restore", id=old)
    assert _delivered(h, old)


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


async def test_two_memories_cannot_replace_each_other(h: Harness) -> None:
    """Going back to an earlier value by linking it to what replaced it, or
    to what replaced that, is refused with the write that does it; the
    current value stays in force."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    newer = _replace(h, new, NEWER)
    for target in (new, newer):
        link = {"type": "supersedes", "target_id": target}
        with pytest.raises(Exception, match="neither would be in force") as refused:
            await _tool(h, "memory_update", id=old, links=[link], standing=0)
        assert f'memory_remove(id="{target}"' in str(refused.value)
    assert h.store.load_one(old).links == [] and _brief(h, "after") == (newer,)
    # Forwards is an ordinary link, and one it has already is no new one.
    other = h.seed("Billing questions go to the finance channel.")
    ahead = [{"type": "supersedes", "target_id": i} for i in (new, other)]
    res = await _tool(h, "memory_update", id=newer, links=ahead, standing=0)
    assert res["status"] == "committed"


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


async def test_a_rollback_leaves_out_what_was_out_before_its_writes(
    h: Harness,
) -> None:
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "restorable")
    _replace(h, old, NEWER, "hermes")
    apply_rollback(h.store, plan_rollback(h.store.load_all(), client="hermes"))
    assert not _delivered(h, old)
    # Said to hold in between, it does so again.
    await _tool(h, "memory_update", id=old, content=OLD, standing=0)
    assert _delivered(h, old)
    _replace(h, old, NEWER, "hermes")
    apply_rollback(h.store, plan_rollback(h.store.load_all(), client="hermes"))
    assert _delivered(h, old)


@pytest.mark.parametrize("how", REMOVALS)
async def test_the_later_of_two_that_replaced_each_other_holds_without_the_other(
    h: Harness, how: str
) -> None:
    """Two devices each linked their own over the other's."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    link = MemoryLink(type=LinkType.SUPERSEDES, target_id=new)
    fact = h.store.load_one(old)
    h.store.update(fact.model_copy(update={"links": [link]}))
    assert _delivered(h, old) and not _delivered(h, new)
    assert "uncovered" not in await _remove(h, new, how)
    assert _delivered(h, old)


# ---------------------------------------------------------------------------
# What a held fact refuses
# ---------------------------------------------------------------------------


async def test_the_same_statement_written_again_is_stored(h: Harness) -> None:
    old = h.seed(FACTS[0])
    await _remove(h, _replace(h, old, NEW), "forget")
    res = await h.pre_answer(FACTS[0], labels={old: "restates"})
    assert res["status"] == "committed", res
    assert _brief(h, "again") == (res["id"],)
    assert h.store.load_one(old).corroborations == 0


@pytest.mark.parametrize("label", ["unrelated", "conflict", "update"])
async def test_the_rest_of_a_forgotten_memory_is_written_anew(
    h: Harness, label: str
) -> None:
    """The way to forget one detail: remove the memory, then write what
    stays. The held fact it had replaced refuses nothing, is credited with
    nothing and disputes nothing."""
    rest = "The billing service uses Stripe and its contact is {} in finance."
    old = h.seed(rest.format("Dmitri"))
    new = _replace(h, old, rest.format("Elena") + " Elena's number is on the fridge.")
    await _remove(h, new, "forget")
    text = rest.format("Elena")
    res = await h.pre_answer(text, labels={old: label})
    assert res["status"] == "committed" and "conflicts_filed" not in res, res
    assert list(h.store.pending_conflict_pairs()) == []
    assert h.store.load_one(old).corroborations == 0
    assert _brief(h, "rest") == (res["id"],)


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


# ---------------------------------------------------------------------------
# Where the fact held all along
# ---------------------------------------------------------------------------


def _at(h: Harness, path: Path) -> Any:
    """The home of a memory written in another project at `path`."""
    return resolve_caller(h.store, h.config, str(checkout(path))).home()


def _outside(h: Harness, path: Path) -> Any:
    path.mkdir()
    return resolve_caller(h.store, h.config, str(path)).home()


@pytest.mark.parametrize("how", REMOVALS)
@pytest.mark.parametrize("place", ["other", "outside"])
async def test_a_fact_shown_where_the_removed_one_was_not_stays_in_force(
    h: Harness, tmp_path: Path, place: str, how: str
) -> None:
    home = (_at if place == "other" else _outside)(h, tmp_path / place)
    old = h.store.write(content=OLD, scopes=["tools"], home=home).id
    new = h.store.write(
        content=NEW,
        scopes=["tools"],
        home=h.home,
        links=[{"type": "supersedes", "target_id": old}],
    ).id
    res = await _remove(h, new, how)
    (row,) = res["uncovered"]
    assert row["id"] == old and row["in_force"] is True
    assert row["text"] == (None if place == "other" else OLD)
    # Another project's fact is not this session's to remove.
    assert (f'memory_remove(id="{old}")' in res["hint"]) == (place == "outside")
    assert _delivered(h, old) and h.store.returned_rows() == {}


@pytest.mark.parametrize("how", REMOVALS)
@pytest.mark.parametrize("place", ["other", "outside"])
async def test_a_removal_elsewhere_brings_back_nothing_that_was_out(
    h: Harness, tmp_path: Path, place: str, how: str
) -> None:
    home = (_at if place == "other" else _outside)(h, tmp_path / place)
    old = h.store.write(content=OLD, scopes=["tools"], home=home).id
    link = {"type": "supersedes", "target_id": old}
    own = h.store.write(content=NEW, scopes=["tools"], home=home, links=[link]).id
    h.store.tombstone(own, "gone")
    elsewhere = _replace(h, old, NEWER)
    await _remove(h, elsewhere, how)
    assert not _delivered(h, old)
    assert h.store.returned_rows()[old]["via"] == own


@pytest.mark.parametrize(
    ("newer", "older", "covered"),
    [
        ("part", "part", True),
        ("root", "part", True),
        ("part", "root", False),
        ("other", "root", False),
        ("plain", "root", True),
        ("plain", "plain", True),
        ("root", "plain", False),
        ("vault", "root", False),
    ],
)
def test_who_is_shown_a_replacement(
    tmp_path: Path, newer: str, older: str, covered: bool
) -> None:
    lab = Lab(tmp_path)
    view = Admission.of("search_auto_scope", lab.callers["root"])
    homes = [view.home(lab.records[name]) for name in (newer, older)]
    assert covers(view, *homes) is covered
    assert not covers(view, None, homes[1])
    assert not covers(view, homes[0], None)


def test_a_memory_that_names_a_project_is_covered_by_that_project_s(
    tmp_path: Path,
) -> None:
    """Written outside any project with a ``projects:`` scope, it is
    delivered in that project alone."""
    lab = Lab(tmp_path)
    view = Admission.of("search_auto_scope", lab.callers["root"])
    root, other, plain = (
        view.home(lab.records[name]) for name in ("root", "other", "plain")
    )
    assert root is not None and other is not None and plain is not None
    named = dataclasses.replace(plain, named=frozenset({root.project}))
    assert covers(view, root, named)
    assert covers(view, named, root)
    assert not covers(view, other, named)
    assert covers(view, plain, named)
    assert covers(view, named, plain)


async def test_a_fact_an_earlier_candidate_put_back_stays_in_force(
    h: Harness,
) -> None:
    """It left a mark where a link was dropped; removing the other memory
    later is no removal of a replacement."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    memory = h.store.load_one(new)
    h.store.update(memory.model_copy(update={"links": []}))
    assert h.store.returned_rows()[old]["via"] == new
    assert "uncovered" not in await _remove(h, new, "forget")
    assert _delivered(h, old)


async def test_the_tombstones_answer_lists_every_held_fact(h: Harness) -> None:
    assert "uncovered" not in await _tool(h, "memory_admin", action="tombstones")
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "forget")
    res = await _tool(h, "memory_admin", action="tombstones")
    assert res["uncovered_total"] == 1 and res["uncovered"][0]["id"] == old
    assert 'memory_update(id="<id>", content=' in res["uncovered_hint"]


async def test_forgetting_a_shared_replacement_leaves_the_fact_held(
    h: Harness, tmp_path: Path
) -> None:
    """The memory that replaced it was moved out of every project
    (`memory move ID --project global`); it replaced the fact here still, so
    forgetting it does not say that the old value holds again."""
    old = h.seed(OLD)
    new = h.store.write(
        content=NEW,
        scopes=["tools"],
        home=_outside(h, tmp_path / "outside"),
        links=[{"type": "supersedes", "target_id": old}],
    ).id
    assert not _delivered(h, old)
    res = await _remove(h, new, "forget")
    assert [row["id"] for row in res["uncovered"]] == [old]
    assert "in_force" not in res["uncovered"][0] and not _delivered(h, old)


async def test_the_end_of_a_chain_takes_over_only_what_it_covers(
    h: Harness, tmp_path: Path
) -> None:
    """A chain that ends in another project says nothing here."""
    old = h.seed(OLD)
    new = _replace(h, old, NEW)
    end = h.store.write(
        content=NEWER,
        scopes=["tools"],
        home=_at(h, tmp_path / "other"),
        links=[{"type": "supersedes", "target_id": new}],
    ).id
    res = await _remove(h, new, "forget")
    assert [row["id"] for row in res["uncovered"]] == [old]
    assert h.store.load_one(end).links == [] and not _delivered(h, old)


def test_a_full_or_unsigned_memory_takes_no_link(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    old, end = h.seed(OLD), h.seed(NEWER)
    monkeypatch.setattr(store_returned, "LINK_CAP", 0)
    assert not store_returned.link_past(h.store, end, [old])
    monkeypatch.undo()
    assert not store_returned.link_past(h.store, end, [end])
    assert not store_returned.link_past(h.store, "01JF8ZQ0000000000000000001", [old])
    monkeypatch.setattr(
        type(h.store), "provenance_for", lambda *a: {end: "unaccounted"}
    )
    assert not store_returned.link_past(h.store, end, [old])
    assert h.store.load_one(end).links == []


def _returned(store: Store) -> list[tuple[str, dict[str, Any]]]:
    rows = store._conn.execute(
        "SELECT kind, payload FROM log WHERE kind LIKE 'returned_%' ORDER BY seq"
    )
    return [(kind, json.loads(payload)) for kind, payload in rows]


AHEAD = "2090-01-01T00:00:00Z"
JUST_AFTER = "2090-01-01T00:00:00.000001Z"


async def test_a_word_said_knowing_one_from_the_future_is_later(h: Harness) -> None:
    """Of two words the later stands on every device of the owner, and one of
    those can have a clock that runs ahead (native ``store::out_of_force``)."""
    old = h.seed(OLD)
    ahead = {"record_id": old, "via": _replace(h, old, NEW), "returned": AHEAD}
    with h.store._transaction() as tx:
        h.store._mutate(tx, "memory_delete", {"id": ahead["via"]}, session=None)
        h.store._tx_returns.clear()
        h.store._mutate(tx, "returned_put", {"returned": ahead}, session="sync:hub")
    assert standing.uncovered_ids(h.store) == {old}
    assert h.store.release_returned(old)
    assert _returned(h.store)[-1] == (
        "returned_delete",
        {"record_id": old, "released": JUST_AFTER},
    )
    # What puts it out of force again is said after that.
    newer = _replace(h, old, NEWER)
    await call_tool(h.server, "memory_remove", {"id": newer})
    kind, payload = _returned(h.store)[-1]
    assert kind == "returned_put"
    assert payload["returned"]["returned"] == "2090-01-01T00:00:00.000002Z"
    # Also where it was removed and restored in between.
    await call_tool(
        h.server, "memory_remove", {"id": old, "restorable": True, "reason": "x"}
    )
    h.store.restore(old)
    kind, payload = _returned(h.store)[-1]
    assert kind == "returned_put"
    assert payload["returned"]["via"] == old
    assert payload["returned"]["returned"] == "2090-01-01T00:00:00.000003Z"
    # And one that knows of none from the future says no time but its own.
    other = h.seed(FACTS[0])
    await call_tool(
        h.server, "memory_remove", {"id": _replace(h, other, "Not so any more.")}
    )
    assert h.store.release_returned(other)
    assert _returned(h.store)[-1] == ("returned_delete", {"record_id": other})


async def test_a_mark_that_a_removal_adds_is_said_after_one_from_the_future(
    h: Harness,
) -> None:
    old = h.seed(OLD)
    held = {"record_id": old, "released": AHEAD}
    with h.store._transaction() as tx:
        h.store._mutate(tx, "returned_delete", held, session="sync:hub")
    assert h.store.mark_returned(old, via=generate_ulid())
    assert _returned(h.store)[-1][1]["returned"]["returned"] == JUST_AFTER


async def test_a_mark_is_no_earlier_than_what_it_is_about(h: Harness) -> None:
    """No word goes to the other devices with a memory that is replaced. One
    that a clock ahead said before the replacement must not come last."""
    old = h.seed(OLD)
    new = h.store.load_one(_replace(h, old, NEW))
    ahead = datetime(2090, 1, 1, tzinfo=timezone.utc)
    h.store.put_memory(new.model_copy(update={"updated": ahead}), session="sync:hub")
    await call_tool(h.server, "memory_remove", {"id": new.id})
    kind, payload = _returned(h.store)[-1]
    assert kind == "returned_put" and payload["returned"]["returned"] == AHEAD


async def test_an_edit_says_that_a_replaced_fact_holds(h: Harness) -> None:
    """It has no mark, as another one replaces it: that one can stop, here or
    on another device, and the last word would be that the fact is out."""
    old = h.seed(OLD)
    await _remove(h, _replace(h, old, NEW), "restorable")
    _replace(h, old, NEWER)
    said = len(_returned(h.store))
    # What changes neither text nor links says nothing of it.
    await _tool(h, "memory_update", id=old, confidence="low")
    assert len(_returned(h.store)) == said
    text = "Dmitri owns all billing."
    done = await _tool(h, "memory_update", id=old, content=text, standing=0)
    assert done["status"] == "committed", done
    assert _returned(h.store)[-1] == ("returned_delete", {"record_id": old})
    assert not h.store.returned_rows()


async def test_the_second_text_of_a_replaced_fact_is_not_current(h: Harness) -> None:
    """Native ``received::split_off`` marks the copy by its version, which is
    no memory: the one that replaced the fact is still in force."""
    old = h.seed(OLD)
    _replace(h, old, NEW)
    copy = h.seed("Dmitri of the shop owns billing.")
    mark = {
        "record_id": copy,
        "via": generate_ulid(),
        "returned": "2026-01-01T00:00:00Z",
    }
    with h.store._transaction() as tx:
        h.store._mutate(tx, "returned_put", {"returned": mark}, session="sync:hub")
    assert standing.uncovered_ids(h.store) == {copy}
    shown = await call_tool(h.server, "memory_show", {"id": copy})
    assert shown["held"] is True
    assert shown["held_hint"].startswith("This memory was replaced, and nothing in")
    assert standing.settling_calls([copy]) in shown["held_hint"]
