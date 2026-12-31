"""A memory with a last day (`until`), through the tools and the session start.

"No merges until Friday" is a rule on Friday and none on Saturday. After its
day a memory stops coming up by itself, a search says that it ended, and
nothing of it is removed.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import sqlite3
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import store_ends
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.lifetimes import lapsed_ids, read_until
from bettermemory.models import Memory, utcnow
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.standing import guarded_anywhere, standing_ids
from bettermemory.admission import EVERY_RECORD
from bettermemory.store import Store

from ._mcp import call_tool
from ._review_rows import set_tau

_REVIEW = {"unsafe": 0.0, "secret": 0.0, "standing": 0.0}


def _day(offset: int) -> str:
    return (utcnow().astimezone().date() + timedelta(days=offset)).isoformat()


class Desk:
    def __init__(self, store: Store) -> None:
        self.store = store
        self.server = build_server(
            config=Config(storage=StorageConfig(directory=str(store.path.parent))),
            store=store,
            state=SessionState(session_id="s"),
            recorder=Recorder(store=store, session_id="s"),
        )

    def call(self, tool: str, **arguments: Any) -> dict[str, Any]:
        reply = asyncio.run(call_tool(self.server, tool, arguments))
        assert isinstance(reply, dict), reply
        return reply

    def write(self, text: str, **more: Any) -> dict[str, Any]:
        more.setdefault("review", _REVIEW)
        return self.call("memory_write", content=text, scopes=["tools"], **more)

    def hit(self, query: str, id: str) -> dict[str, Any]:
        reply = self.call("memory_search", query=query)
        return next(h for h in reply["result"] if h["id"] == id)


@pytest.fixture
def desk(store: Store) -> Desk:
    return Desk(store)


def _pass_a_week(monkeypatch: pytest.MonkeyPatch) -> None:
    real = store_ends.has_ended
    late = utcnow() + timedelta(days=7)
    monkeypatch.setattr(
        store_ends, "has_ended", lambda until, now=None: real(until, now or late)
    )


def test_a_dated_memory_says_when_it_ends_and_that_it_ended(
    desk: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    reply = desk.write("The staging cluster is frozen for the audit.", until=_day(2))
    assert reply["status"] == "committed" and reply["until"] == _day(2)
    id = reply["id"]
    assert desk.hit("staging cluster frozen", id)["until"] == _day(2)
    assert desk.call("memory_show", id=id)["until"] == _day(2)
    _pass_a_week(monkeypatch)
    hit = desk.hit("staging cluster frozen", id)
    assert hit["ended"] == _day(2) and "until" not in hit
    shown = desk.call("memory_show", id=id)
    assert shown["ended"] == _day(2) and "frozen" in shown["body"]
    assert desk.store.has_memory(id)


def test_after_its_day_a_memory_does_not_come_up_and_no_rule_holds(
    desk: Desk,
) -> None:
    rule = desk.write(
        "Never merge to main during the freeze.",
        until=_day(0),
        source="explicit-statement",
        category="ambient",
        review={**_REVIEW, "standing": 1.0},
    )["id"]
    fact = desk.write("The audit runs in room four.", until=_day(0))["id"]
    plain = desk.write("The release train leaves on Mondays.")["id"]
    store, now = desk.store, utcnow()
    memories = [store.load_one(i) for i in (rule, fact, plain)]
    # The last day itself still counts.
    assert lapsed_ids(store, memories, now=now) == set()
    assert standing_ids(store, EVERY_RECORD, [rule]) == [rule]
    tomorrow = now + timedelta(days=1)
    assert lapsed_ids(store, memories, now=tomorrow) == {rule, fact}
    desk.call("memory_update", id=rule, until=_day(-1), said="the freeze is over")
    assert standing_ids(store, EVERY_RECORD, [rule]) == []
    assert guarded_anywhere(store, [rule]) == []


def test_an_end_date_is_the_memory_s_lifetime(desk: Desk) -> None:
    """A freeze until March is not forgotten in February for want of use."""
    id = desk.write("The audit runs in room four.", until=_day(200))["id"]
    old = desk.write("The printer is on the second floor.")["id"]
    later = utcnow() + timedelta(days=150)
    memories = [desk.store.load_one(i) for i in (id, old)]
    assert lapsed_ids(desk.store, memories, now=later) == {old}


def test_an_edit_sets_moves_and_clears_the_date(desk: Desk) -> None:
    id = desk.write("The staging cluster is frozen for the audit.")["id"]
    first = desk.store.load_one(id)
    assert first.valid_until is None
    assert '"valid_until"' not in desk.store.log_rows()[0].payload
    reply = desk.call("memory_update", id=id, until=_day(3))
    assert reply["until"] == _day(3)
    # Another change, of the text too, leaves it.
    desk.call(
        "memory_update",
        id=id,
        content="The staging cluster is frozen for the yearly audit.",
        standing=0.0,
    )
    assert desk.store.load_one(id).valid_until == _day(3)
    # Some clients send every argument of the schema.
    desk.call("memory_update", id=id, until="", confidence="high")
    assert desk.store.load_one(id).valid_until == _day(3)
    assert "until" not in desk.call("memory_update", id=id, until="none")
    assert desk.store.load_one(id).valid_until is None
    assert desk.store.ends_of([id]) == {}
    assert desk.store.log_verify()["status"] == "ok"


def test_a_day_that_is_none_is_refused_with_what_is_wanted(desk: Desk) -> None:
    for wrong in ("Friday", "2026-02-30", "20260301", "2026-3-1", "tomorrow"):
        with pytest.raises(ValueError, match="YYYY-MM-DD"):
            read_until(wrong, stored=None, now=utcnow())
    with pytest.raises(Exception, match="is over already"):
        desk.write("The office is closed.", until=_day(-1))
    assert desk.store.count_memories() == 0


def test_a_memory_with_an_end_may_say_what_holds_only_until_then(desk: Desk) -> None:
    text = "The checkout service is currently pinned to version 4."
    assert desk.write(text)["status"] == "transient_warning"
    id = desk.write(text, until=_day(5))["id"]
    # Without its end it would last, so it meets the check then.
    refused = desk.call("memory_update", id=id, until="none")
    assert refused["status"] == "transient_warning"
    assert desk.store.load_one(id).valid_until == _day(5)


def test_the_end_of_a_rule_rests_on_the_users_words(
    desk: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    set_tau(monkeypatch)
    rule = desk.write(
        "Always run the linter before a commit.",
        source="explicit-statement",
        category="ambient",
        everywhere=True,
        review={**_REVIEW, "standing": 1.0, "said": "always lint before a commit"},
    )["id"]
    refused = desk.call("memory_update", id=rule, until=_day(1))
    assert refused["status"] == "refused_standing"
    assert desk.store.load_one(rule).valid_until is None
    said = {"id": rule, "said": "only until the release is out"}
    assert desk.call("memory_update", until=_day(3), **said)["until"] == _day(3)
    # A rule that holds longer takes nothing from the user.
    assert desk.call("memory_update", id=rule, until=_day(5))["until"] == _day(5)
    sooner = desk.call("memory_update", id=rule, until=_day(4))
    assert sooner["status"] == "refused_standing"


def test_a_repeat_says_that_its_date_was_not_kept(desk: Desk) -> None:
    text = "The staging cluster is frozen for the audit."
    id = desk.write(text)["id"]
    reply = desk.write(text, until=_day(4))
    assert reply["status"] == "duplicate"
    assert f'memory_update(id="{id}", until="{_day(4)}")' in reply["hint"]


def test_a_repeat_with_the_date_that_is_kept_leaves_nothing_to_do(desk: Desk) -> None:
    text = "The staging cluster is frozen for the audit."
    desk.write(text, until=_day(3))
    reply = desk.write(text, until=_day(3))
    assert reply["status"] == "duplicate"
    assert "nothing left to do" in reply["hint"]
    assert "not saved" not in reply["hint"]
    moved = desk.write(text, until=_day(4))["hint"]
    assert "nothing left to do" not in moved and "not saved" in moved


def test_a_repeat_without_an_end_says_how_the_stored_end_goes(desk: Desk) -> None:
    text = "The staging cluster is frozen for the audit."
    id = desk.write(text, until=_day(3))["id"]
    hint = desk.write(text, until="none")["hint"]
    assert f'memory_update(id="{id}", until="none")' in hint
    assert "nothing left to do" not in hint
    desk.call("memory_update", id=id, until="none")
    assert "nothing left to do" in desk.write(text, until="none")["hint"]


def test_a_date_is_not_offered_to_a_memory_that_says_the_opposite(desk: Desk) -> None:
    desk.write("The beta flag for the importer is on.")
    reply = desk.write("The beta flag for the importer is off.", until=_day(3))
    assert reply["status"] == "duplicate"
    assert "Compare the two" in reply["hint"]
    assert "until=" not in reply["hint"]


def test_a_repeat_of_what_has_ended_says_how_it_holds_again(desk: Desk) -> None:
    text = "Never merge to main during the freeze."
    rule = {
        "source": "explicit-statement",
        "category": "ambient",
        "review": {**_REVIEW, "standing": 1.0},
    }
    id = desk.write(text, **rule)["id"]
    desk.call("memory_update", id=id, until=_day(-1), said="the freeze is over")
    for sent in (text, "Never merge to main during the whole freeze."):
        reply = desk.write(sent, **rule)
        assert reply["status"] == "duplicate", reply
        assert _day(-1) in reply["hint"]
        assert f'memory_update(id="{id}", until="none")' in reply["hint"]
    dated = desk.write(text, until=_day(4), **rule)["hint"]
    assert dated.count(f'memory_update(id="{id}", until="{_day(4)}")') == 1
    assert "until" not in desk.call("memory_update", id=id, until="none")
    assert standing_ids(desk.store, EVERY_RECORD, [id]) == [id]


def test_a_damaged_row_with_a_date_ends_no_read(desk: Desk) -> None:
    dated = desk.write("The staging cluster is frozen.", until=_day(2))["id"]
    plain = desk.write("The kettle is in the hall.")["id"]
    path, keys = desk.store.path, desk.store.keyring.keys_dir
    with contextlib.closing(sqlite3.connect(path)) as conn, conn:
        conn.execute(
            "UPDATE log SET payload = substr(payload, 1, length(payload) - 2) "
            "WHERE instr(payload, '\"valid_until\"') > 0"
        )
    with contextlib.closing(Store.open(path, keys_dir=keys)) as store:
        assert store.ends_of([dated, plain]) == {}
        assert Desk(store).hit("where is the kettle", plain)["id"] == plain


def test_the_next_value_of_a_key_brings_its_own_date(desk: Desk) -> None:
    slot = {"scopes": ["tools", "key:freeze"], "review": _REVIEW}
    first = desk.call("memory_write", content="Frozen.", until=_day(2), **slot)
    assert first["until"] == _day(2)
    second = desk.call("memory_write", content="Open again.", **slot)
    assert "until" not in second
    assert desk.store.load_one(second["id"]).valid_until is None


def test_the_same_words_sent_to_a_key_again_move_the_date(desk: Desk) -> None:
    slot = {"content": "Frozen.", "scopes": ["tools", "key:freeze"], "review": _REVIEW}
    id = desk.call("memory_write", until=_day(2), **slot)["id"]
    assert desk.call("memory_write", until=_day(9), **slot)["until"] == _day(9)
    # A repeat that says nothing of a day leaves the one it has.
    assert desk.call("memory_write", **slot)["until"] == _day(9)
    assert desk.call("memory_write", until="", **slot)["until"] == _day(9)
    assert "until" not in desk.call("memory_write", until="none", **slot)
    assert desk.store.load_one(id).valid_until is None


@pytest.mark.parametrize("until", [None, _day(9)])
def test_a_value_that_has_ended_holds_again_when_it_is_sent_again(
    desk: Desk, until: str | None
) -> None:
    slot = {"content": "Frozen.", "scopes": ["tools", "key:freeze"], "review": _REVIEW}
    id = desk.call("memory_write", **slot)["id"]
    desk.call("memory_update", id=id, until=_day(-1))
    reply = desk.call("memory_write", until=until, **slot)
    assert reply["status"] == "committed" and "ended" not in reply
    assert reply.get("until") == until
    assert desk.store.load_one(id).valid_until == until


def test_a_rule_that_has_ended_is_in_force_again_when_it_is_sent_again(
    desk: Desk, monkeypatch: pytest.MonkeyPatch
) -> None:
    set_tau(monkeypatch)
    said = "never deploy the parser on a friday"
    rule = {
        "content": "Never deploy the parser on a Friday.",
        "scopes": ["tools", "key:deploys"],
        "review": {**_REVIEW, "standing": 1.0, "said": said},
        "everywhere": True,
    }
    id = desk.call("memory_write", **rule)["id"]
    desk.call("memory_update", id=id, until=_day(-1), said="the rule is over")
    assert standing_ids(desk.store, EVERY_RECORD, [id]) == []
    assert desk.call("memory_write", **rule)["status"] == "committed"
    assert standing_ids(desk.store, EVERY_RECORD, [id]) == [id]


def test_a_removed_and_restored_memory_keeps_its_date(desk: Desk) -> None:
    store = desk.store
    id = desk.write("The staging cluster is frozen.", until=_day(9))["id"]
    store.tombstone(id, "by mistake")
    assert store.ends_of([id]) == {}
    store.restore(id)
    assert store.load_one(id).valid_until == _day(9)
    assert store.ends_of([id]) == {id: _day(9)}


def test_the_dates_are_read_whoever_wrote_them_and_not_from_a_row_taken_back(
    desk: Desk, memory_dir: Path
) -> None:
    store = desk.store
    assert store.ends_of(store.memory_ids()) == {}
    assert store_ends.ENDS_SINCE_KEY not in store.meta()
    with Store(memory_dir) as other:
        made = other.write(content="Frozen.", scopes=["tools"], valid_until=_day(1))
    assert store.ends_of([made.id]) == {made.id: _day(1)}

    class _Back(Exception):
        pass

    with pytest.raises(_Back), store.batch():
        gone = store.write(content="Never kept.", scopes=["tools"], valid_until=_day(1))
        assert store.ends_of([gone.id]) == {gone.id: _day(1)}
        raise _Back
    kept = store.write(content="Kept.", scopes=["tools"], valid_until=_day(1))
    assert store.ends_of([gone.id, kept.id]) == {kept.id: _day(1)}


def test_forgetting_leaves_no_date_behind(desk: Desk) -> None:
    id = desk.write("The staging cluster is frozen.", until="2099-07-19")["id"]
    desk.call("memory_remove", id=id)
    for row in desk.store.log_rows():
        assert "2099-07-19" not in row.payload
    assert desk.store.log_verify()["status"] == "ok"


def test_the_day_ends_with_the_day_of_this_machine(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import time

    if not hasattr(time, "tzset"):
        pytest.skip("this system has no tzset")
    noon = datetime(2026, 3, 6, 23, 30, tzinfo=timezone.utc)
    monkeypatch.setenv("TZ", "UTC")
    time.tzset()
    try:
        assert not store_ends.has_ended("2026-03-06", noon)
        monkeypatch.setenv("TZ", "Asia/Tokyo")
        time.tzset()
        assert store_ends.has_ended("2026-03-06", noon)
    finally:
        monkeypatch.undo()
        time.tzset()


def test_a_record_holds_one_spelling_of_a_day(desk: Desk) -> None:
    made = desk.store.write(content="Frozen.", scopes=["tools"], valid_until=_day(1))
    record = json.loads(made.model_dump_json())
    for wrong in ("2026-3-6", "20260306", " 2026-03-06", "2026-03-06T00:00:00", "x"):
        with pytest.raises(ValueError):
            Memory.model_validate({**record, "valid_until": wrong})
