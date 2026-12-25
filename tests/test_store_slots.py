"""A slot that two devices filled before they synced: the later value is the
current one, wherever a memory's links are read."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import outside_input
from bettermemory.admission import EVERY_RECORD
from bettermemory.handlers.slots import Place, check_move, place
from bettermemory.in_force import in_force
from bettermemory.location import resolve_caller
from bettermemory.models import Category, LinkType, MemoryLink, Source
from bettermemory.standing import out_of_force
from bettermemory.store import ConcurrentUpdateError, StandingAnswer
from bettermemory.store_returned import replaced_by
from bettermemory.store_slots import LATER_VALUE, later_values

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import checkout

LID = "The kettle rewrite waits at the lid."
SPOUT = "The kettle rewrite waits at the spout."
KEY = ["key:kettle-rewrite"]
DAY = datetime(2026, 12, 1, tzinfo=timezone.utc)


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


def _came(h: Harness, body: str, day: int, *, home: Any = None, **more: Any) -> str:
    """A memory as a sync leaves it: put as it stood on the other device."""
    if home is None:
        home = h.home
    memory = h.store.write(
        content=body, scopes=more.pop("scopes", KEY), home=home, **more
    )
    at = DAY + timedelta(days=day)
    h.store.put_memory(memory.model_copy(update={"updated": at}))
    return memory.id


def _current(h: Harness) -> set[str]:
    ids = [memory.id for memory in h.store.load_all()]
    return {one.id for one in in_force(h.store, ids, EVERY_RECORD).values()}


def test_the_later_of_two_values_is_current(h: Harness) -> None:
    later, earlier = _came(h, SPOUT, 4), _came(h, LID, 3)
    assert _current(h) == {later}
    links = h.store.links_for_many([earlier, later])
    assert links[earlier] == ([], [("supersedes", later, LATER_VALUE)])
    assert links[later] == ([], [])
    # Changed again there while it was away, the other one is.
    old = h.store.load_one(earlier)
    h.store.put_memory(old.model_copy(update={"updated": DAY + timedelta(days=5)}))
    assert _current(h) == {earlier}
    # Nothing is written for it, and nothing is left when one goes.
    assert h.store.load_one(earlier).links == []
    h.store.tombstone(earlier, "stale")
    assert _current(h) == {later}


async def test_a_search_says_which_value_is_current(h: Harness) -> None:
    later, earlier = _came(h, SPOUT, 4), _came(h, LID, 3)
    found = await call_tool(
        h.server, "memory_search", {"query": "kettle rewrite waits"}
    )
    hits = {hit["id"]: hit for hit in found["result"]}
    assert hits[earlier]["superseded_by"] == [later]
    assert "superseded_by" not in hits[later]


async def test_a_write_takes_the_place_of_all_of_them(h: Harness) -> None:
    # The other device's clock is ahead of this one's.
    ahead = (datetime.now(timezone.utc) - DAY).days + 30
    _came(h, SPOUT, ahead)
    _came(h, LID, ahead + 1)
    done = await h.write("The kettle rewrite is at the handle.", scopes=KEY)
    assert done["status"] == "committed"
    assert _current(h) == {done["id"]}
    written = h.store.load_one(done["id"])
    assert "handle" in written.body
    # The other one is history by a link from here on.
    assert [row["id"] for row in done["supersedes"]] == [
        link.target_id for link in written.links if link.type == LinkType.SUPERSEDES
    ]
    assert len(done["supersedes"]) == 1


def test_what_holds_no_slot_or_another_one_stands(h: Harness, tmp_path: Path) -> None:
    held = _came(h, LID, 5)
    away = resolve_caller(h.store, h.config, str(checkout(tmp_path / "else"))).home()
    rule = StandingAnswer(0.9, "asked", "test/test")
    others = {
        _came(h, SPOUT, day, **more)
        for day in (1, 9)
        for more in (
            {"scopes": ["key:kettle"]},
            {"scopes": ["kettle", "monkey:kettle-rewrite"]},
            {"home": away} if day == 1 else {"scopes": ["key:kettle-rewrite-2"]},
            {"category": Category.HUNCH},
            {"category": Category.AMBIENT},
            {"standing": rule},
        )
    }
    current = _current(h)
    # `key:kettle` was written on both days, so one of those two went.
    assert held in current and len(current & others) == len(others) - 1
    assert len({*others}) == 12


def test_a_value_that_was_replaced_by_a_link_holds_no_slot(h: Harness) -> None:
    last = _came(h, LID, 3)
    gone = _came(h, SPOUT, 9)
    record = h.store.load_one(last)
    link = MemoryLink(type=LinkType.SUPERSEDES, target_id=gone)
    h.store.put_memory(record.model_copy(update={"links": [link]}))
    assert _current(h) == {last}
    assert h.store.inbound_links([last], ["supersedes"]) == {}


def test_what_outside_input_wrote_replaces_nothing(h: Harness) -> None:
    confirmed, attacker = _came(h, LID, 3), _came(h, SPOUT, 9)
    h.store.record_event(
        outside_input.LABEL_KIND, id=attacker, tools=["WebFetch"], owner_lines=[]
    )
    assert confirmed in _current(h)
    # Nor does a link of it make an older value current again.
    older = _came(h, f"{LID} An older one.", 1)
    record = h.store.load_one(attacker)
    link = MemoryLink(type=LinkType.SUPERSEDES, target_id=confirmed)
    h.store.put_memory(record.model_copy(update={"scopes": ["tea"], "links": [link]}))
    assert h.store.links_for_many([older])[older][1] == [
        ("supersedes", confirmed, LATER_VALUE)
    ]


def test_a_value_of_another_project_named_by_its_scope_stands(h: Harness) -> None:
    """One folder with the work on several projects: a slot for each."""
    called = "SELECT name FROM projects WHERE id = ?"
    name = str(h.store.conn.execute(called, (h.home.project,)).fetchone()[0])
    shop = _came(h, LID, 3, scopes=[*KEY, "projects:shop"])
    blog = _came(h, SPOUT, 4, scopes=[*KEY, "projects:blog"])
    own = _came(h, "The kettle rewrite waits.", 5)
    assert _current(h) == {shop, blog, own}
    # The same other one again, and its own by its name.
    later = _came(h, SPOUT, 6, scopes=[*KEY, "projects:shop"])
    again = _came(h, LID, 6, scopes=[*KEY, f"projects:{name.lower()}"])
    assert _current(h) == {later, blog, again}


def test_projects_that_were_joined_share_their_slots(
    h: Harness, tmp_path: Path
) -> None:
    there = resolve_caller(h.store, h.config, str(checkout(tmp_path / "else")))
    earlier = _came(h, LID, 3, home=there.home())
    later = _came(h, SPOUT, 4)
    assert _current(h) == {earlier, later}
    theirs = there.resolution.project
    assert theirs is not None
    with h.store.batch():
        there.model._merge(theirs, h.home.project, evidence="test")
    assert _current(h) == {later}


def test_a_rule_that_nobody_answered_here_is_not_hidden(h: Harness) -> None:
    said = "Never boil the kettle dry."
    rule, later = _came(h, said, 3, source=Source.EXPLICIT), _came(h, LID, 9)
    assert _current(h) == {rule, later}
    # Told that it is none, it is a value like any other.
    no = StandingAnswer(0.0, "asked", "test/test")
    told = _came(h, said, 4, source=Source.EXPLICIT, standing=no)
    assert _current(h) == {rule, later}
    assert set(h.store.links_for_many([told])[told][1]) == {
        ("supersedes", later, LATER_VALUE)
    }


def test_the_later_value_stays_so_when_a_scope_is_renamed(h: Harness) -> None:
    ids = [_came(h, f"{LID} {day}", day, scopes=[*KEY, "tea"]) for day in (4, 9, 2)]
    read = h.store.load_one(ids[1])
    h.store.rename_scope("tea", "coffee")
    assert _current(h) == {ids[1]}
    # Who read it before the rename does not undo that.
    with pytest.raises(ConcurrentUpdateError):
        h.store.update(read)
    # Also where the later one has not got the scope that is renamed.
    last = _came(h, f"{LID} last", 12)
    h.store.rename_scope("coffee", "cocoa")
    assert _current(h) == {last}
    assert "cocoa" in h.store.load_one(ids[0]).scopes
    h.store.rename_scope(KEY[0], "key:kettle")
    assert _current(h) == {last}


def test_many_keys_are_read_once(h: Harness) -> None:
    ids = [_came(h, f"{LID} {n}", n, scopes=[f"key:slot-{n % 4}"]) for n in range(8)]
    asked: list[str] = []
    h.store._conn.set_trace_callback(asked.append)
    links = h.store.links_for_many(ids)
    h.store._conn.set_trace_callback(None)
    assert [bool(links[one][1]) for one in ids] == [True] * 4 + [False] * 4
    assert sum("JOIN homes" in sql for sql in asked) == 1


def test_an_edit_keeps_the_later_value_current(h: Harness) -> None:
    """Both are from a device whose clock is ahead."""
    ahead = (datetime.now(timezone.utc) - DAY).days
    earlier, later = _came(h, LID, ahead + 3), _came(h, SPOUT, ahead + 9)
    read = h.store.load_one(later)
    h.store.update(read.model_copy(update={"body": f"{SPOUT} Again."}))
    assert _current(h) == {later}
    # What says nothing new makes no value current: a link, as an answered
    # conflict leaves one, or another scope.
    read = h.store.load_one(earlier)
    about = MemoryLink(type=LinkType.CONTRADICTS, target_id=later)
    h.store.update(
        read.model_copy(update={"links": [about], "scopes": [*KEY, "tea"]}),
        preserve_verification=True,
    )
    assert h.store.load_one(earlier).updated > read.updated
    assert _current(h) == {later}
    # Its text does, where the clocks agree.
    for one, day in ((earlier, 3), (later, 9)):
        at = DAY + timedelta(days=day)
        h.store.put_memory(h.store.load_one(one).model_copy(update={"updated": at}))
    read = h.store.load_one(earlier)
    h.store.update(read.model_copy(update={"body": f"{LID} After all."}))
    assert _current(h) == {earlier}


async def test_a_removal_names_the_older_value_that_is_current_again(
    h: Harness,
) -> None:
    ids = [_came(h, f"{LID} {day}", day) for day in (1, 3, 9)]
    # One before the current value goes without a word.
    reply = await call_tool(h.server, "memory_remove", {"id": ids[0]})
    assert "uncovered" not in reply
    reply = await call_tool(h.server, "memory_remove", {"id": ids[2]})
    (row,) = reply["uncovered"]
    assert (row["id"], row["in_force"]) == (ids[1], True)
    assert "older value is the current one again" in reply["hint"]
    # As on any other device, which only hears of the removal.
    assert _current(h) == {ids[1]}
    assert out_of_force(h.store) == set()
    # What is written next is the value.
    said = await h.write(SPOUT, scopes=KEY)
    assert _current(h) == {said["id"]}
    assert h.store.load_one(said["id"]).body.strip() == SPOUT


async def test_a_replaced_value_hides_none_that_is_written_after(h: Harness) -> None:
    """Whatever is edited in it, and also where its date is ahead."""
    ahead = (datetime.now(timezone.utc) - DAY).days
    for day in (9, ahead + 9):
        replaced = _came(h, LID, day)
        other = _came(h, "The kettle rewrite is dropped.", 1, scopes=["tea"])
        record = h.store.load_one(other)
        link = MemoryLink(type=LinkType.SUPERSEDES, target_id=replaced)
        h.store.put_memory(record.model_copy(update={"links": [link]}))
        said = await h.write(SPOUT, scopes=KEY)
        assert _current(h) == {other, said["id"]}
        read = h.store.load_one(replaced)
        h.store.update(read.model_copy(update={"body": f"{LID} Mended."}))
        assert _current(h) == {other, said["id"]}
        # Nor once what replaced it is gone: it is out of force then.
        await call_tool(h.server, "memory_remove", {"id": other})
        assert out_of_force(h.store) == {replaced}
        assert h.store.links_for_many([said["id"]])[said["id"]][1] == []
        h.store.forget([replaced, said["id"]])


def test_a_slot_is_the_one_a_write_takes(h: Harness) -> None:
    """The reads here and `handlers.slots.place` say of the same memories
    that they hold one slot, in one project and in two that were joined."""
    model = resolve_caller(h.store, h.config, h.root).model
    named = h.store.membership_rows("projects")
    names = [str(row["name"]).lower() for row in named] + ["shop", "blog"]
    more = [[f"projects:{name}"] for name in names]
    every = [KEY + one for one in [[], *more, more[-1] + more[-2], more[0] + more[-1]]]
    ids = [_came(h, f"{LID} {n}", n, scopes=one) for n, one in enumerate(every)]
    memories = {memory.id: memory for memory in h.store.get_many(ids)}
    later = later_values(h.store, ids)
    homes = model.homes(ids)

    def at(memory_id: str) -> Place:
        memory, home = memories[memory_id], homes[memory_id]
        assert home is not None
        return place(model, memory.scopes, home.project, memory.origin)

    for n, one in enumerate(ids):
        same = [other for other in ids[n + 1 :] if at(other) == at(one)]
        assert [by for by, _ in later.get(one, [])] == same[-1:], every[n]
    assert len({at(one) for one in ids}) < len(ids)


def _links(h: Harness, source: str, target: str, day: int) -> None:
    link = MemoryLink(type=LinkType.SUPERSEDES, target_id=target)
    more = {"links": [link], "updated": DAY + timedelta(days=day)}
    h.store.put_memory(h.store.load_one(source).model_copy(update=more))


@pytest.mark.parametrize("scopes", [KEY, ["kettle"]])
def test_of_two_that_replaced_each_other_the_later_stands(
    h: Harness, scopes: list[str]
) -> None:
    """Each device wrote its own value over the other's, and then they synced."""
    one, other = _came(h, LID, 3, scopes=scopes), _came(h, SPOUT, 4, scopes=scopes)
    _links(h, one, other, 5)
    _links(h, other, one, 6)
    assert _current(h) == {other}
    assert replaced_by(h.store, one) == [other] and replaced_by(h.store, other) == []
    links = h.store.links_for_many([one, other])
    assert [edge[1] for edge in links[one][1]] == [other] and links[other][1] == []
    _links(h, one, other, 7)
    assert _current(h) == {one}
    # With the later one gone, the other says what holds.
    h.store.tombstone(one, "stale")
    assert _current(h) == {other}


async def test_an_edit_of_the_older_value_says_what_it_took(h: Harness) -> None:
    later, earlier = _came(h, SPOUT, 4), _came(h, LID, 3)
    edit = {"id": earlier, "content": LID + " Still.", "standing": 0.0}
    said = await call_tool(h.server, "memory_update", edit)
    assert said["replaced"]["id"] == later and said["replaced"]["text"] == SPOUT
    assert _current(h) == {earlier}
    # One that is dated ahead stays the current one, and the reply says so.
    ahead = _came(h, SPOUT, 4000)
    said = await call_tool(h.server, "memory_update", {**edit, "content": LID})
    assert said["superseded_by"] == [ahead] and "replaced" not in said


def test_an_older_value_is_not_moved_over_another_ones(
    h: Harness, tmp_path: Path
) -> None:
    here = _came(h, SPOUT, 4), _came(h, LID, 3)
    folder = checkout(tmp_path / "there")
    caller = resolve_caller(h.store, h.config, folder)
    there = _came(h, "The kettle rewrite is done there.", 1, home=caller.home())
    for memory_id in here:
        with pytest.raises(ValueError, match=there):
            check_move(h.store, caller.model, memory_id, caller.home().project)
