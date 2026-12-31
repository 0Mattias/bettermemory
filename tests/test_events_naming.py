"""`Store.events_of_kinds(..., naming=...)` and the search that reads by it.

A search annotates each hit with its rejections of the last thirty days.
The rows that can say so are the ``use`` rows of that window that name a
hit, a few among everything the store logged in a month. Three things are
held here: the narrowed read returns every row the full read returns that
names one of the strings, in the same order; the window's negative rows
are read once and then only past the last row read
(`Store.negative_uses`); and a search parses the negative rows and the
rows that name a rejected hit and no others, so its cost does not follow
the window's.
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import store as store_module
from bettermemory import store_events
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store
from bettermemory.store_rows import _event_from_columns

from ._internal_rows import raw_hits

from .test_recall_prompt import PromptWorld, world as world
from .test_server_negative_outcomes import _call, _seed, _unwrap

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


async def test_a_search_parses_only_the_rows_that_name_its_hits(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cfg = Config(storage=StorageConfig(directory=str(tmp_path / "store")))
    # The rejection the search computed, as its working rows carry it.
    raw_hits(monkeypatch)
    state = SessionState()
    with Store(cfg.resolved_directory()) as store:
        recorder = Recorder(store=store, session_id=state.session_id, enabled=True)
        server = build_server(config=cfg, store=store, state=state, recorder=recorder)
        memory_id = await _seed(server, "python package dependency records")
        before = _unwrap(await _call(server, "memory_search", query="python"))
        assert "recent_negative_outcomes" not in before[0]
        for index in range(150):
            store.record_event("search", session="other", query=f"q{index}")
            store.record_event(
                "use",
                session="other",
                ids=[f"01OTHER{index:019d}"],
                outcome="applied" if index % 30 else "ignored",
            )
        await _call(
            server,
            "memory_record_use",
            memory_ids=[memory_id],
            outcome="ignored",
            note="not now",
        )

        parsed: list[str] = []

        def counting(ts: str, session: str | None, kind: str, payload: str) -> Any:
            parsed.append(kind)
            return _event_from_columns(ts, session, kind, payload)

        monkeypatch.setattr(store_module, "_event_from_columns", counting)
        hits = _unwrap(await _call(server, "memory_search", query="python"))
        hit = next(row for row in hits if row["id"] == memory_id)
        assert hit["recent_negative_outcomes"][0]["outcome"] == "ignored"
        assert hit["recent_negative_outcomes"][0]["note"] == "not now"
        # 300 telemetry rows stand in the window, five of the `use` rows
        # negative. The search parses those and the one that names its
        # hit, and whatever else it reads of its own session: not the
        # window.
        first = len(parsed)
        assert first < 25, first

        # The negative rows are kept as they are read: a second search
        # parses only the rows that name its rejected hit.
        del parsed[:]
        again = _unwrap(await _call(server, "memory_search", query="python"))
        assert again[0]["recent_negative_outcomes"][0]["note"] == "not now"
        assert len(parsed) < first, (len(parsed), first)


def test_negative_uses_reads_each_row_once_and_follows_the_log(store: Store) -> None:
    assert store.negative_uses(SINCE) == []
    _use(store, ["A1"])
    store.record_event("use", session="s", ids=["B2"], outcome="applied")
    store.record_event("use", session="s", ids=["C3"], outcome="contradicted")
    first = store.negative_uses(SINCE)
    assert [(e["ids"], e["outcome"]) for e in first] == [
        (["A1"], "ignored"),
        (["C3"], "contradicted"),
    ]

    reads: list[str] = []

    def counting(ts: str, session: str | None, kind: str, payload: str) -> Any:
        reads.append(kind)
        return _event_from_columns(ts, session, kind, payload)

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(store_module, "_event_from_columns", counting)
        assert store.negative_uses(SINCE) == first
        assert reads == [], "nothing new in the log: nothing is read again"
        store.record_event("search", session="s", query="x")
        _use(store, ["D4"])
        later = store.negative_uses(SINCE)
        assert reads == ["use"], "only the row past the last one read"
    assert [e["ids"] for e in later] == [["A1"], ["C3"], ["D4"]]


def test_negative_uses_keeps_to_its_window(store: Store) -> None:
    _use(store, ["A1"])
    assert len(store.negative_uses(SINCE)) == 1
    # A later start drops what is before it, and an earlier one than the
    # events held reads the window again.
    ahead = datetime.now(timezone.utc) + timedelta(hours=1)
    assert store.negative_uses(ahead) == []
    assert [e["ids"] for e in store.negative_uses(SINCE)] == [["A1"]]
