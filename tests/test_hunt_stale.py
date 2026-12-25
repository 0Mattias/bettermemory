"""One session does not undo another's change of a memory, however close.

`test_update_after_another_session.py` holds the rule with one call after
another. Here a call of the other session lands inside ours: between the
read of a text and the row that says it was read, and between a commit and
the row that says it was made.
"""

from __future__ import annotations

import asyncio
import threading
from collections.abc import Callable
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig, TelemetryConfig
from bettermemory.events import Recorder
from bettermemory.handlers import _guard
from bettermemory.identity import ENV_HARNESS_SESSION
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool

READ = "Customers can return items within 30 days."
THEIRS = f"{READ} Porto items go back to Ghent."
MINE = "Customers can return items within 45 days."
BOTH = f"{MINE} Porto items go back to Ghent."

Open = Callable[..., Any]


def _server(store: Store, session: str, *, telemetry: bool = True) -> Any:
    return build_server(
        config=Config(
            storage=StorageConfig(directory=str(store.path.parent)),
            telemetry=TelemetryConfig(enabled=telemetry),
        ),
        store=store,
        state=SessionState(session_id=session),
        recorder=Recorder(store=store, session_id=session, enabled=telemetry),
    )


@pytest.fixture
def opened(store: Store, monkeypatch: pytest.MonkeyPatch) -> Open:
    """Opens a session's own server on the one store."""
    monkeypatch.delenv(ENV_HARNESS_SESSION, raising=False)
    return lambda session, **more: _server(store, session, **more)


async def _call(server: Any, tool: str, **arguments: Any) -> Any:
    return await call_tool(server, tool, arguments)


def _between(
    store: Store,
    monkeypatch: pytest.MonkeyPatch,
    kind: str,
    session: str,
    tool: str,
    **arguments: Any,
) -> list[dict[str, Any]]:
    """Have `session` call `tool`, once, as another process does, when the
    next row of `kind` is about to be recorded. Its reply is the one item of
    the list, or, where the store was held, that it was refused."""
    real = Recorder.record
    started: list[str] = []
    replies: list[dict[str, Any]] = []

    def run() -> None:
        with Store.open(store.path, keys_dir=store.keys_dir) as other:
            other.set_busy_timeout(0.05)
            try:
                reply = asyncio.run(_call(_server(other, session), tool, **arguments))
            except Exception as exc:  # the refusal is the answer
                reply = {"status": f"refused: {exc}"}
            replies.append(reply)

    def record(self: Recorder, row: str, **fields: Any) -> None:
        if row == kind and not started:
            started.append(row)
            thread = threading.Thread(target=run)
            thread.start()
            thread.join()
        real(self, row, **fields)

    monkeypatch.setattr(Recorder, "record", record)
    return replies


@pytest.mark.parametrize("telemetry", [True, False])
@pytest.mark.parametrize("known", [True, False])
@pytest.mark.parametrize("sight", ["show", "search"])
async def test_a_change_that_lands_while_the_text_is_shown_was_not_seen(
    store: Store,
    opened: Open,
    monkeypatch: pytest.MonkeyPatch,
    sight: str,
    known: bool,
    telemetry: bool,
) -> None:
    ours = opened("ours", telemetry=telemetry)
    theirs = opened("theirs", telemetry=telemetry)
    id = (await _call(theirs, "memory_write", content=READ, scopes=["shop"]))["id"]
    if known:
        await _call(ours, "memory_show", id=id)
    replies = _between(
        store, monkeypatch, sight, "theirs", "memory_update", id=id, content=THEIRS
    )
    shown = await (
        _call(ours, "memory_show", id=id)
        if sight == "show"
        else _call(ours, "memory_search", query="return items days")
    )
    assert id in str(shown)
    assert "Porto" not in str(shown)
    assert replies[0]["status"] == "committed"

    reply = await _call(ours, "memory_update", id=id, content=MINE)
    assert reply["status"] == "stale"
    assert reply["body"] == f"{THEIRS}\n"
    # The reply is a sight, so the edit goes through when it is sent again.
    again = await _call(ours, "memory_update", id=id, content=BOTH)
    assert again["status"] == "committed"


async def test_a_change_that_lands_while_a_stale_reply_is_given_was_not_seen(
    store: Store, opened: Open, monkeypatch: pytest.MonkeyPatch
) -> None:
    ours, theirs = opened("ours"), opened("theirs")
    id = (await _call(theirs, "memory_write", content=READ, scopes=["shop"]))["id"]
    await _call(ours, "memory_show", id=id)
    await _call(theirs, "memory_update", id=id, content=THEIRS)
    later = f"{THEIRS} Lisbon items stay."
    replies = _between(
        store, monkeypatch, "update", "theirs", "memory_update", id=id, content=later
    )
    assert (await _call(ours, "memory_update", id=id, content=MINE))["body"] == (
        f"{THEIRS}\n"
    )
    assert replies[0]["status"] == "committed"
    assert (await _call(ours, "memory_update", id=id, content=BOTH))["status"] == (
        "stale"
    )


@pytest.mark.parametrize("telemetry", [True, False])
async def test_of_two_edits_at_one_moment_one_is_told(
    store: Store, opened: Open, monkeypatch: pytest.MonkeyPatch, telemetry: bool
) -> None:
    """Their edit is made; ours comes before the row that says so."""
    ours = opened("ours", telemetry=telemetry)
    theirs = opened("theirs", telemetry=telemetry)
    id = (await _call(theirs, "memory_write", content=READ, scopes=["shop"]))["id"]
    await _call(ours, "memory_show", id=id)
    replies = _between(
        store, monkeypatch, "update", "ours", "memory_update", id=id, content=MINE
    )
    reply = await _call(theirs, "memory_update", id=id, content=THEIRS)
    assert reply["status"] == "committed"
    assert replies[0]["status"] != "committed"
    assert store.load_one(id).body == f"{THEIRS}\n"


async def test_an_edit_at_the_moment_a_slot_is_rewritten_is_told(
    store: Store, opened: Open, monkeypatch: pytest.MonkeyPatch
) -> None:
    ours, theirs = opened("ours"), opened("theirs")
    slot = {"scopes": ["shop", "key:returns"]}
    id = (await _call(theirs, "memory_write", content=READ, **slot))["id"]
    await _call(ours, "memory_show", id=id)
    replies = _between(
        store, monkeypatch, "write", "ours", "memory_update", id=id, content=MINE
    )
    written = await _call(theirs, "memory_write", content=THEIRS, **slot)
    assert (written["status"], written["id"]) == ("committed", id)
    assert replies[0]["status"] != "committed"
    assert store.load_one(id).body == f"{THEIRS}\n"


# -- a removal made from an old read ----------------------------------------


@pytest.mark.parametrize("restorable", [False, True])
async def test_a_removal_from_an_old_read_gives_the_text_back_first(
    store: Store, opened: Open, restorable: bool
) -> None:
    ours, theirs = opened("ours"), opened("theirs")
    how = {"restorable": True, "reason": "done"} if restorable else {}
    id = (await _call(theirs, "memory_write", content=READ, scopes=["shop"]))["id"]
    await _call(ours, "memory_show", id=id)
    await _call(theirs, "memory_update", id=id, content=THEIRS)

    reply = await _call(ours, "memory_remove", id=id, **how)
    assert (reply["status"], reply["body"]) == ("stale", f"{THEIRS}\n")
    assert "send the same call again" in reply["hint"]
    assert store.load_one(id).body == f"{THEIRS}\n"

    assert (await _call(ours, "memory_remove", id=id, **how))["removed"] == id
    assert not store.has_memory(id)


async def test_a_removal_is_asked_about_once_more_as_it_is_made(
    store: Store, opened: Open, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Their change lands after the first question and before the forget."""
    ours, theirs = opened("ours"), opened("theirs")
    id = (await _call(theirs, "memory_write", content=READ, scopes=["shop"]))["id"]
    await _call(ours, "memory_show", id=id)
    guard, changed = _guard.guard, []

    def guarded(*args: Any, **kwargs: Any) -> Any:
        def change() -> None:
            with Store.open(store.path, keys_dir=store.keys_dir) as other:
                server = _server(other, "theirs")
                edit = _call(server, "memory_update", id=id, content=THEIRS)
                changed.append(asyncio.run(edit))

        thread = threading.Thread(target=change)
        thread.start()
        thread.join()
        return guard(*args, **kwargs)

    monkeypatch.setattr(_guard, "guard", guarded)
    reply = await _call(ours, "memory_remove", id=id)
    assert changed[0]["status"] == "committed"
    assert reply["status"] == "stale"
    assert store.load_one(id).body == f"{THEIRS}\n"


async def test_a_removal_of_what_was_seen_goes_through(
    store: Store, opened: Open
) -> None:
    ours, theirs, third = opened("ours"), opened("theirs"), opened("third")
    ids = [
        (await _call(theirs, "memory_write", content=text, scopes=["shop"]))["id"]
        for text in (READ, "The till opens at nine.", "Parcels leave from gate four.")
    ]
    await _call(ours, "memory_show", id=ids[0])
    await _call(theirs, "memory_update", id=ids[0], scopes=["shop", "returns"])
    # Another part of it changed; nothing did; and one never met.
    await _call(ours, "memory_show", id=ids[1])
    await _call(theirs, "memory_update", id=ids[2], content="Parcels leave at six.")
    for id, server in zip(ids, (ours, ours, third), strict=True):
        assert (await _call(server, "memory_remove", id=id))["removed"] == id


# -- lists, stamps and answers made from an old read ------------------------


async def test_a_list_made_from_an_old_read_does_not_undo_another(
    store: Store, opened: Open
) -> None:
    ours, theirs = opened("ours"), opened("theirs")
    ids = [
        (await _call(theirs, "memory_write", content=text, scopes=["shop"]))["id"]
        for text in (
            "The label printer is at 10.0.0.5.",
            "Shipping labels are A6 size.",
            "The warehouse has a new Zebra device.",
        )
    ]
    old, size, new = ids
    replaces = {"type": "supersedes", "target_id": old}
    extends = {"type": "extends", "target_id": size}
    await _call(ours, "memory_show", id=new)
    await _call(theirs, "memory_update", id=new, links=[replaces])
    await _call(theirs, "memory_update", id=new, scopes=["shop", "warehouse"])

    reply = await _call(ours, "memory_update", id=new, links=[extends])
    assert reply["status"] == "stale"
    assert reply["links"] == [replaces]
    assert reply["scopes"] == ["shop", "warehouse"]
    # The reply gave both lists, so either can now be sent.
    both = [replaces, extends]
    for change in ({"links": both}, {"scopes": ["shop", "hardware"]}):
        assert (await _call(ours, "memory_update", id=new, **change))["status"] == (
            "committed"
        )
    kept = store.load_one(new)
    assert [link.target_id for link in kept.links] == [old, size]
    assert kept.scopes == ["shop", "hardware"]
    # Theirs is the old read now. A list with all there is takes nothing.
    more = ["shop", "hardware", "warehouse"]
    for scopes, status in ((["shop"], "stale"), (more, "committed")):
        reply = await _call(theirs, "memory_update", id=new, scopes=scopes)
        assert reply["status"] == status


async def test_a_list_that_drops_only_what_was_seen_goes_through(opened: Open) -> None:
    ours, theirs = opened("ours"), opened("theirs")
    written = await _call(
        theirs, "memory_write", content=READ, scopes=["shop", "returns"]
    )
    id = written["id"]
    await _call(ours, "memory_show", id=id)
    await _call(theirs, "memory_update", id=id, content=THEIRS)
    reply = await _call(ours, "memory_update", id=id, scopes=["shop"])
    assert reply["status"] == "committed"


@pytest.mark.parametrize(
    "judges", [{"verified": True}, {"standing": 0.1}, {"category": "ambient"}]
)
async def test_a_text_never_seen_is_not_judged(
    store: Store, opened: Open, judges: dict[str, Any]
) -> None:
    ours, theirs = opened("ours"), opened("theirs")
    id = (await _call(theirs, "memory_write", content=READ, scopes=["shop"]))["id"]
    await _call(ours, "memory_show", id=id)
    await _call(theirs, "memory_update", id=id, content=THEIRS)
    before = store.load_one(id)

    reply = await _call(ours, "memory_update", id=id, **judges)
    assert (reply["status"], reply["body"]) == ("stale", f"{THEIRS}\n")
    assert "send the same call again" in reply["hint"]
    assert store.load_one(id) == before

    again = await _call(ours, "memory_update", id=id, **judges)
    assert "stale" not in str(again.get("status"))
