"""`Store.events_known_to` and the update that reads by it.

`memory_update` asks the log whether another session changed the text after
this one last saw it. That read took every search of the memory by any
session, most of a long log. Held here: the narrow read answers as the read
of every row does, and its cost does not follow other sessions' searches.
"""

from __future__ import annotations

import random
from datetime import datetime, timedelta, timezone
from typing import Any

import pytest

from bettermemory.recall import CHANGE_KINDS, changed_since_seen, written_by_another
from bettermemory.store import Store

SINCE = datetime.now(timezone.utc) - timedelta(days=1)


def _record(store: Store, kind: str, session: str, **fields: Any) -> None:
    store.record_event(kind, session=session, **fields)


def _random_row(store: Store, rng: random.Random) -> None:
    """A row of one of two conversations; `ours` runs two servers."""
    server, conversation = rng.choice(
        [("ours", "h1"), ("ours-restarted", "h1"), ("theirs", "h2")]
    )
    memory = rng.choice(["m", "m", "n"])
    kind = rng.choice(["search", "show", "write", "update", "prompt_recall", "use"])
    if kind == "prompt_recall":
        _record(store, kind, conversation, shown_ids=[memory])
        return
    fields: dict[str, Any] = {"harness_session": conversation}
    if kind == "search":
        fields |= {
            "returned": [memory],
            "expanded_id": rng.choice([None, memory]),
        }
    elif kind == "update":
        fields |= {"id": memory, "fields": [rng.choice(["content", "scopes"])]}
        if rng.random() < 0.2:
            fields["status"] = "stale"
    elif kind == "write":
        fields |= {"id": memory, "status": rng.choice(["committed", "duplicate"])}
    else:
        fields["id"] = memory
    if kind in ("search", "show") and rng.random() < 0.1:
        # Another conversation's change came in while it was shown.
        change = {"id": memory, "fields": ["content"], "harness_session": "h4"}
        _record(store, "update", "fourth", **change)
        fields["overtaken"] = True
    _record(store, kind, server, **fields)


@pytest.mark.parametrize("hinted", [True, False])
def test_the_narrow_read_answers_as_the_read_of_every_row(
    store: Store, hinted: bool
) -> None:
    """Also in a store that lacks the session index."""
    if not hinted:
        store.conn.execute("DROP INDEX log_by_session")
    rng = random.Random(7)
    answers = set()
    for _ in range(120):
        _random_row(store, rng)
        for session, harness in (("ours", "h1"), ("theirs", None), ("other", "h3")):
            who: dict[str, Any] = {"session": session, "harness_session": harness}
            every = list(store.events_of_kinds(CHANGE_KINDS, since=SINCE, naming=["m"]))
            narrow = list(
                store.events_known_to(CHANGE_KINDS, naming="m", since=SINCE, **who)
            )
            assert [e for e in every if e in narrow] == narrow
            expected = changed_since_seen(every, "m", **who)
            assert changed_since_seen(narrow, "m", **who) is expected
            # What the first, cheaper question rules out was never a change.
            assert written_by_another(every, "m", **who) or not expected
            answers.add(expected)
    assert answers == {True, False}


def test_other_sessions_searches_cost_nothing(store: Store) -> None:
    _record(store, "session_brief", "h1", ids=["m"])
    _record(store, "update", "theirs", id="m", fields=["content"])
    for n in range(50):
        _record(
            store, "search", f"s{n}", returned=["m"], harness_session=f"conversation{n}"
        )
    rows = list(
        store.events_known_to(
            CHANGE_KINDS,
            naming="m",
            since=SINCE,
            session="ours",
            harness_session="h1",
        )
    )
    assert [row["kind"] for row in rows] == ["session_brief", "update"]


def test_no_kind_and_no_window_read_nothing(store: Store) -> None:
    _record(store, "show", "ours", id="m")
    ahead = datetime.now(timezone.utc) + timedelta(days=1)
    for kinds, since in (((), SINCE), (("show",), ahead)):
        assert not list(
            store.events_known_to(kinds, naming="m", since=since, session="ours")
        )
