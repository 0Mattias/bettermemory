"""An edit made from an old read does not undo another session's change.

`memory_update` takes the whole new text. Two sessions that read one memory
and each change a fact of it used to end with the second one's text alone,
both told ``committed``: the store's check compares with the record as the
call read it, and the edit was made from an earlier read. The handler now
asks the log whether another session changed the text after this one last
saw it (`recall.changed_since_seen`), and answers ``stale`` with the text as
it stands.
"""

from __future__ import annotations

from collections.abc import Callable
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import review
from bettermemory.config import Config, StorageConfig, TelemetryConfig
from bettermemory.events import Recorder
from bettermemory.identity import ENV_HARNESS_SESSION
from bettermemory.recall import changed_since_seen
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool

READ = "Customers can return items within 30 days."
THEIRS = f"{READ} Porto items go back to Ghent."
MINE = "Customers can return items within 45 days."
BOTH = f"{MINE} Porto items go back to Ghent."

Open = Callable[..., Any]


@pytest.fixture
def opened(store: Store, monkeypatch: pytest.MonkeyPatch) -> Open:
    """Opens a session's own server on the one store."""
    monkeypatch.delenv(ENV_HARNESS_SESSION, raising=False)

    def server(*, telemetry: bool = True) -> Any:
        state = SessionState()
        return build_server(
            config=Config(
                storage=StorageConfig(directory=str(store.path.parent)),
                telemetry=TelemetryConfig(enabled=telemetry),
            ),
            store=store,
            state=state,
            recorder=Recorder(
                store=store, session_id=state.session_id, enabled=telemetry
            ),
        )

    return server


async def _update(server: Any, id: str, **change: Any) -> dict[str, Any]:
    reply = await call_tool(server, "memory_update", {"id": id, **change})
    assert isinstance(reply, dict)
    return reply


async def _saved(server: Any, content: str = READ) -> str:
    written = await call_tool(
        server, "memory_write", {"content": content, "scopes": ["shop"]}
    )
    assert written["status"] == "committed", written
    return str(written["id"])


@pytest.mark.parametrize("telemetry", [True, False])
@pytest.mark.parametrize("sight", ["show", "search", "write", "update"])
async def test_a_change_made_since_is_given_back_not_undone(
    store: Store, opened: Open, sight: str, telemetry: bool
) -> None:
    """Each way to have seen the text: the edit made from it is not written,
    the reply holds the text that is there, and the edit sent again with both
    changes goes through."""
    ours, theirs = opened(telemetry=telemetry), opened(telemetry=telemetry)
    id = await _saved(ours if sight == "write" else theirs)
    if sight == "show":
        await call_tool(ours, "memory_show", {"id": id})
    elif sight == "search":
        hits = await call_tool(ours, "memory_search", {"query": "return items days"})
        assert id in str(hits)
    elif sight == "update":
        assert (await _update(ours, id, content=f"{READ} Really."))["status"] == (
            "committed"
        )
    await call_tool(theirs, "memory_show", {"id": id})
    assert (await _update(theirs, id, content=THEIRS))["status"] == "committed"

    reply = await _update(ours, id, content=MINE)
    assert reply["status"] == "stale"
    assert reply["memory_id"] == id
    assert reply["body"] == f"{THEIRS}\n"
    assert "send the update again" in reply["hint"]
    assert store.load_one(id).body == f"{THEIRS}\n"

    assert (await _update(ours, id, content=BOTH))["status"] == "committed"
    assert store.load_one(id).body == f"{BOTH}\n"
    # And the other session's next edit is held to the same.
    assert (await _update(theirs, id, content=READ))["status"] == "stale"


async def test_a_move_of_a_text_changed_since_is_asked_about_again(
    store: Store, opened: Open
) -> None:
    """``everywhere`` takes a text to other projects, so it is given back too
    when it is not the one this session read."""
    ours, theirs = opened(), opened()
    id = await _saved(theirs)
    await call_tool(ours, "memory_show", {"id": id})
    assert (await _update(theirs, id, content=THEIRS))["status"] == "committed"
    move: dict[str, Any] = {"everywhere": True, "standing": 0.9, "said": "in every one"}
    reply = await _update(ours, id, **move)
    assert reply["status"] == "stale" and reply["body"] == f"{THEIRS}\n"
    done = await _update(ours, id, **move)
    assert done["status"] == "committed" and done["holds_in"] == "every project"


LONG = (
    "The billing service runs in the payments cluster and is deployed from the "
    "release branch by the platform team, who also keep its dashboards and "
    "alert rules in the ops folder. It keeps invoices in the ledger database. "
    + "Every invoice is kept for seven years and then moved to the archive. " * 6
    + "The nightly export starts at 02:00. The on-call contact is Dmitri."
)
MIDDLING = (
    "The billing service runs in the payments cluster and is deployed from the "
    "release branch by the platform team, who also keep its dashboards and "
    "alert rules in the ops folder. It keeps invoices in the ledger database. "
    "The nightly export starts at 02:00. The on-call contact is Dmitri."
)


async def test_a_hit_that_came_whole_is_a_sight_of_the_change(
    store: Store, opened: Open
) -> None:
    """A text a snippet would have cut, short enough for the hit to carry."""
    ours, theirs = opened(), opened()
    id = await _saved(theirs, content=MIDDLING)
    await call_tool(ours, "memory_show", {"id": id})
    elena = MIDDLING.replace("Dmitri", "Elena")
    assert (await _update(theirs, id, content=elena))["status"] == "committed"
    hits = await call_tool(ours, "memory_search", {"query": "billing payments cluster"})
    assert "Elena" in str(hits)
    edit = elena.replace("02:00", "03:30")
    assert (await _update(ours, id, content=edit))["status"] == "committed"


@pytest.mark.parametrize("expand_top", [False, True])
async def test_a_hit_with_a_part_of_the_text_is_no_sight_of_a_change_in_the_rest(
    store: Store, opened: Open, expand_top: bool
) -> None:
    """The hit after the change ends before the changed sentence; one that
    carries the body shows it."""
    ours, theirs = opened(), opened()
    id = await _saved(theirs, content=LONG)
    await call_tool(ours, "memory_show", {"id": id})
    elena = LONG.replace("Dmitri", "Elena")
    assert (await _update(theirs, id, content=elena))["status"] == "committed"
    hits = await call_tool(
        ours,
        "memory_search",
        {"query": "billing service payments cluster", "expand_top": expand_top},
    )
    assert id in str(hits)
    assert ("Elena" in str(hits)) is expand_top

    later = await _update(ours, id, content=LONG.replace("02:00", "03:30"))
    assert later["status"] == ("committed" if expand_top else "stale")
    if not expand_top:
        assert later["body"] == f"{elena}\n"
        assert store.load_one(id).body == f"{elena}\n"


async def test_who_never_saw_it_or_changed_it_last_is_not_stopped(
    opened: Open,
) -> None:
    """There is no old read to have edited from."""
    ours, theirs, third = opened(), opened(), opened()
    id = await _saved(theirs)
    assert (await _update(third, id, content=THEIRS))["status"] == "committed"
    assert (await _update(ours, id, content=MINE))["status"] == "committed"
    assert (await _update(ours, id, content=BOTH))["status"] == "committed"


async def test_only_a_change_of_the_text_stops_only_a_change_of_the_text(
    store: Store, opened: Open
) -> None:
    ours, theirs = opened(), opened()
    id = await _saved(theirs)
    await call_tool(ours, "memory_show", {"id": id})
    changes: list[dict[str, Any]] = [
        {"scopes": ["shop", "returns"]},
        {"standing": 0.1},
        {"links": []},
    ]
    for change in changes:
        assert (await _update(theirs, id, **change))["status"] == "committed"
    assert (await _update(ours, id, content=MINE))["status"] == "committed"

    assert (await _update(theirs, id, content=THEIRS))["status"] == "stale"
    assert (await _update(theirs, id, content=BOTH))["status"] == "committed"
    # The text as it stands, and no text at all, undo nothing.
    assert (await _update(ours, id, content=BOTH))["status"] == "committed"
    assert (await _update(theirs, id, content=THEIRS))["status"] == "stale"
    assert (await _update(theirs, id, content=THEIRS))["status"] == "committed"
    both = ["shop", "returns"]
    assert (await _update(ours, id, scopes=both))["status"] == "committed"
    # An edit of the scopes shows no text, so the change still counts.
    assert (await _update(ours, id, content=MINE))["status"] == "stale"
    assert store.load_one(id).body == f"{THEIRS}\n"


async def test_a_change_while_a_refused_edit_is_mended_counts(opened: Open) -> None:
    """The edit was made before the change, though it is sent again after."""
    ours, theirs = opened(), opened()
    id = await _saved(theirs, content=THEIRS)
    cut = {"content": "Customers can return items within 45 da"}
    assert (await _update(ours, id, **cut))["status"] == "truncation_warning"
    assert (await _update(theirs, id, content=BOTH))["status"] == "committed"
    sent_again = await _update(ours, id, **cut, acknowledge_truncation=True)
    assert sent_again["status"] == "stale"


async def test_a_restarted_server_keeps_its_conversations_reads(
    opened: Open, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The harness names the conversation over two servers."""
    id = await _saved(opened())
    monkeypatch.setenv(ENV_HARNESS_SESSION, "conversation-1")
    await call_tool(opened(), "memory_show", {"id": id})
    monkeypatch.setenv(ENV_HARNESS_SESSION, "conversation-2")
    assert (await _update(opened(), id, content=THEIRS))["status"] == "committed"
    assert (await _update(opened(), id, content=BOTH))["status"] == "committed"
    monkeypatch.setenv(ENV_HARNESS_SESSION, "conversation-1")
    assert (await _update(opened(), id, content=MINE))["status"] == "stale"


def _row(kind: str, session: str, **fields: Any) -> dict[str, Any]:
    return {"kind": kind, "session": session, **fields}


THEIR_EDIT = _row("update", "theirs", id="m", fields=["content"])


@pytest.mark.parametrize(
    ("rows", "expected"),
    [
        # A pointer is enough to have edited from, and shows too little to
        # have seen a change by.
        ([_row("prompt_recall", "h", shown_ids=["m"]), THEIR_EDIT], True),
        ([_row("session_brief", "h", ids=["m"]), THEIR_EDIT], True),
        ([_row("session_brief", "other", ids=["m"]), THEIR_EDIT], False),
        (
            [
                _row("show", "ours", id="m"),
                THEIR_EDIT,
                _row("prompt_recall", "h", shown_ids=["m"]),
            ],
            True,
        ),
        # Nor does a refused update of its own: only a stale one gives the text.
        (
            [
                _row("show", "ours", id="m"),
                THEIR_EDIT,
                _row("update", "ours", id="m", status="policy_refused"),
            ],
            True,
        ),
        (
            [
                _row("show", "ours", id="m"),
                THEIR_EDIT,
                _row("update", "ours", id="m", status="stale"),
            ],
            False,
        ),
        # A hit shows a part of the text, unless it carries the body.
        (
            [
                _row("show", "ours", id="m"),
                THEIR_EDIT,
                _row("search", "ours", returned=["m"], expanded_id=None),
            ],
            True,
        ),
        (
            [
                _row("show", "ours", id="m"),
                THEIR_EDIT,
                _row("search", "ours", returned=["m"], expanded_id="m"),
            ],
            False,
        ),
        # It is enough to have edited from.
        ([_row("search", "ours", returned=["m"]), THEIR_EDIT], True),
        # Another memory's rows, and an edit that did not land.
        ([_row("show", "ours", id="n"), THEIR_EDIT], False),
        (
            [
                _row("show", "ours", id="m"),
                {**THEIR_EDIT, "status": "truncation_warning"},
                {**THEIR_EDIT, "id": "n"},
            ],
            False,
        ),
        # A write that names a memory already seen rewrote it.
        (
            [
                _row("show", "ours", id="m"),
                _row("write", "theirs", id="m", status="committed"),
            ],
            True,
        ),
        (
            [
                _row("show", "ours", id="m"),
                _row("write", "theirs", id="m", status="duplicate"),
            ],
            False,
        ),
    ],
)
def test_what_counts_as_a_sight_and_as_a_change(
    rows: list[dict[str, Any]], expected: bool
) -> None:
    assert (
        changed_since_seen(rows, "m", session="ours", harness_session="h") is expected
    )


def test_a_hit_on_a_text_that_fits_in_it_is_a_sight_of_it() -> None:
    rows = [
        _row("show", "ours", id="m"),
        THEIR_EDIT,
        _row("search", "ours", returned=["m"]),
    ]
    assert not changed_since_seen(rows, "m", session="ours", hit_is_whole=True)


@pytest.mark.parametrize("by", ["supersedes", "relation"])
async def test_a_write_that_replaces_a_changed_memory_asks_to_read_it_first(
    store: Store, opened: Open, by: str
) -> None:
    """The writer judged the text it had read. The other session's newer one
    was marked as replaced, and neither was told."""
    ours, theirs = opened(), opened()
    id = await _saved(theirs)
    await call_tool(ours, "memory_show", {"id": id})
    await _update(theirs, id, content=THEIRS)
    call: dict[str, Any] = {"content": MINE, "scopes": ["shop"]}
    if by == "supersedes":
        call["supersedes"] = [id]
    else:
        call["review"] = {"relation": {id: "update"}}
    with pytest.raises(ToolError, match=f"another session changed {id}"):
        await call_tool(ours, "memory_write", call)
    assert store.count_memories() == 1
    # The session that made the change knows it, and so does ours once it looks.
    await call_tool(ours, "memory_show", {"id": id})
    written = await call_tool(ours, "memory_write", call)
    assert written["status"] == "committed", written


async def test_a_repeat_of_a_text_another_session_changed_is_not_dropped(
    store: Store, opened: Open
) -> None:
    """``restates`` was given for the text the writer had read. The new one
    was refused as a repeat of a memory that says something else by now."""
    ours, theirs = opened(), opened()
    id = await _saved(theirs)
    await call_tool(ours, "memory_show", {"id": id})
    await _update(theirs, id, content=THEIRS)
    call = {
        "content": MINE,
        "scopes": ["shop"],
        "review": {
            "unsafe": 0,
            "secret": 0,
            "standing": 0,
            "relation": {id: "restates"},
        },
    }
    with review.tau_override(0.3):
        with pytest.raises(ToolError, match=f"another session changed {id}"):
            await call_tool(ours, "memory_write", call)
        await call_tool(ours, "memory_show", {"id": id})
        assert (await call_tool(ours, "memory_write", call))["status"] == "duplicate"


async def test_a_link_an_update_adds_to_a_changed_memory_asks_to_read_it_first(
    store: Store, opened: Open
) -> None:
    ours, theirs = opened(), opened()
    id = await _saved(theirs)
    await call_tool(ours, "memory_show", {"id": id})
    mine = await _saved(ours, content="Refund windows live in shop.toml.")
    await _update(theirs, id, content=THEIRS)
    links = [{"type": "supersedes", "target_id": id}]
    with pytest.raises(ToolError, match=f"another session changed {id}"):
        await _update(ours, mine, links=links)
    assert not store.load_one(mine).links
    await call_tool(ours, "memory_show", {"id": id})
    assert (await _update(ours, mine, links=links))["status"] == "committed"
    # A link that is there already says nothing new.
    await _update(theirs, id, content=BOTH)
    assert (await _update(ours, mine, links=links))["status"] == "committed"


@pytest.mark.parametrize("by", ["supersedes", "link"])
async def test_replacing_a_memory_another_session_replaced_names_the_new_one(
    store: Store, opened: Open, by: str
) -> None:
    """Two sessions replaced one memory, each with its own text. Both texts
    stayed in force and neither session heard of the other's."""
    ours, theirs = opened(), opened()
    id = await _saved(theirs)
    await call_tool(ours, "memory_show", {"id": id})
    mine = await _saved(ours, content="Refund windows live in shop.toml.")
    newer = await call_tool(
        theirs,
        "memory_write",
        {"content": THEIRS, "scopes": ["shop"], "supersedes": [id]},
    )

    async def replace(server: Any, target: str) -> Any:
        if by == "link":
            links = [{"type": "supersedes", "target_id": target}]
            return await _update(server, mine, links=links)
        call = {"content": MINE, "scopes": ["shop"], "supersedes": [target]}
        return await call_tool(server, "memory_write", call)

    with pytest.raises(ToolError, match=f"replaced {id}.* with {newer['id']}"):
        await replace(ours, id)
    await call_tool(ours, "memory_show", {"id": newer["id"]})
    assert (await replace(ours, newer["id"]))["status"] == "committed"


async def test_who_replaced_it_or_never_met_it_may_replace_it_again(
    opened: Open,
) -> None:
    theirs, third = opened(), opened()
    id = await _saved(theirs)
    for server, desk in ((theirs, "Ada"), (theirs, "Ben"), (third, "Cleo")):
        call = {
            "content": f"{desk} keeps the desk for parcels sent back.",
            "scopes": ["shop"],
            "supersedes": [id],
        }
        written = await call_tool(server, "memory_write", call)
        assert written["status"] == "committed", written
