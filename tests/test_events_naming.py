"""`Store.events_of_kinds(..., naming=...)`: the narrowed read returns every
row the full read returns that names one of the strings, in the same order.
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from typing import Any

import pytest

from bettermemory import store as store_module
from bettermemory import store_events
from bettermemory.store import Store
from bettermemory.store_rows import _event_from_columns

from .test_recall_prompt import PromptWorld, world as world

SINCE = datetime.now(timezone.utc) - timedelta(days=1)


def _use(store: Store, ids: Any, **fields: Any) -> None:
    store.record_event("use", session="s", ids=ids, outcome="ignored", **fields)


def _named(event: dict[str, Any], wanted: set[str]) -> bool:
    ids = event.get("ids") or event.get("memory_ids") or []
    return bool(wanted & {i for i in ids if isinstance(i, str)})


def test_the_whole_log_is_read_without_a_search_for_its_start(store: Store) -> None:
    """A window that starts in 1970 holds every row. Its floor was looked up
    all the same, a walk over every stamp in the log, and a session start reads
    such a window three times."""
    _use(store, ["A1"])
    _use(store, ["B2"])
    known = list(store.events_of_kinds(("use",), since=SINCE))
    assert len(known) == 2
    said: list[str] = []
    store.conn.set_trace_callback(said.append)
    try:
        epoch = datetime(1970, 1, 1, tzinfo=timezone.utc)
        assert list(store.events_of_kinds(("use",), since=epoch)) == known
    finally:
        store.conn.set_trace_callback(None)
    assert said and not any("MIN(seq)" in statement for statement in said)


def test_naming_keeps_every_row_that_names_one(store: Store) -> None:
    _use(store, ["A1", "B2"])
    store.record_event("search", session="s", query="A1")
    _use(store, ["C3"])
    store.record_event("use", session="s", memory_ids=["A1"], outcome="applied")
    _use(store, ["B2"], note="unlike A1")
    _use(store, ["D4"])

    every = list(store.events_of_kinds(("use",), since=SINCE))
    assert len(every) == 5
    for wanted in ({"A1"}, {"B2", "D4"}, {"C3"}, {"A1", "B2", "C3", "D4"}):
        narrowed = list(store.events_of_kinds(("use",), since=SINCE, naming=wanted))
        # In order, a part of the full read, and no row that names one left out.
        assert [e for e in every if e in narrowed] == narrowed
        assert [e for e in every if _named(e, wanted)] == [
            e for e in narrowed if _named(e, wanted)
        ]
    # The same characters in another field are kept: the reader decides.
    assert len(list(store.events_of_kinds(("use",), since=SINCE, naming=["A1"]))) == 3


def test_naming_nothing_reads_nothing_and_a_long_list_reads_the_kinds(
    store: Store, monkeypatch: pytest.MonkeyPatch
) -> None:
    _use(store, ["A1"])
    _use(store, ["B2"])
    assert list(store.events_of_kinds(("use",), since=SINCE, naming=[])) == []
    assert list(store.events_of_kinds(("use",), since=SINCE, naming=["Z9"])) == []
    monkeypatch.setattr(store_events, "NAMING_BOUND", 1)
    assert (
        len(list(store.events_of_kinds(("use",), since=SINCE, naming=["Z8", "Z9"])))
        == 2
    )


def test_naming_spells_a_string_as_the_log_does(store: Store) -> None:
    odd = 'quoted "id" with a \\ and an é'
    _use(store, [odd])
    _use(store, ["plain"])
    found = list(store.events_of_kinds(("use",), since=SINCE, naming=[odd]))
    assert [event["ids"] for event in found] == [[odd]]


def test_a_sessions_rows_since_a_moment_are_the_windows_rows_of_it(
    store: Store,
) -> None:
    now = datetime.now(timezone.utc)
    with store._transaction() as tx:
        for minutes in (90, 30, 61, 60, 59, 0):
            ts = (now - timedelta(minutes=minutes)).isoformat()[:19] + "Z"
            for session in ("s", "other"):
                store._append(
                    tx, "use", {"ids": [str(minutes)]}, session=session, ts=ts
                )
            store._append(tx, "show", {"id": "x"}, session="s", ts=ts)
    since = now - timedelta(minutes=60)
    window = store.events_of_kinds(("use",), since=since)
    wanted = [event for event in window if event["session"] == "s"]
    assert [event["ids"] for event in wanted] == [["30"], ["60"], ["59"], ["0"]]
    assert list(store.session_events_of_kinds("s", ("use",), since=since)) == wanted
    with store._transaction() as tx:
        tx.execute("DROP INDEX log_by_session")
    assert list(store.session_events_of_kinds("s", ("use",), since=since)) == wanted
    assert len(list(store.session_events_of_kinds("s", ("use",)))) == 6


def test_a_prompt_parses_no_other_sessions_rows_but_those_that_name_a_hit(
    world: PromptWorld, monkeypatch: pytest.MonkeyPatch
) -> None:
    memory = world.write()
    earlier = (datetime.now(timezone.utc) - timedelta(hours=2)).isoformat()
    ts = earlier.replace("+00:00", "Z")

    def log(kind: str, session: str, **fields: Any) -> None:
        with world.store._transaction() as tx:
            world.store._append(tx, kind, fields, session=session, ts=ts)

    for index in range(30):
        log("search", "other", returned=[f"01OTHER{index:019d}"])
        log("turn_audited", "other", session_id="other", prompt_id=str(index))
    parsed: list[str | None] = []

    def counting(ts: str, session: str | None, kind: str, payload: str) -> Any:
        parsed.append(session)
        return _event_from_columns(ts, session, kind, payload)

    monkeypatch.setattr(store_module, "_event_from_columns", counting)
    assert world.recall(session_id="one").ids == (memory.id,)
    assert "other" not in parsed
    # A search this conversation made on its server names the hit: it is read.
    log("search", "server", returned=[memory.id], harness_session="two")
    assert world.recall(session_id="two").ids == ()
    assert "server" in parsed and "other" not in parsed
