"""Integration tests: each tool call emits the expected event.

These tests pin the contract between the server handlers and the event log.
If you change a handler's recorder.record(...) call, this is the file that
should fail loudly.
"""

from __future__ import annotations
from ._mcp import call_tool as _mcp_call

from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store


@pytest.fixture
def server_with_events(memory_dir: Path) -> tuple[Any, Store, SessionState]:
    """A live server whose recorder writes into the store's log."""
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))
    state = SessionState()
    store = Store(memory_dir)
    rec = Recorder(store=store, session_id=state.session_id, enabled=True)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=rec,
    )
    return server, store, state


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    """Invoke a tool and return its structured payload.

    Delegates to `tests/_mcp.py`, which owns the SDK's return shape so
    the mcp 2.x port edits one function rather than forty-four.
    """
    return await _mcp_call(server, name, kwargs)


def _events(store: Store) -> list[dict[str, Any]]:
    return list(store.iter_events())


# ---------------------------------------------------------------------------
# Per-handler events
# ---------------------------------------------------------------------------


async def test_write_emits_committed_event(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    written = await _call(
        server, "memory_write", content="durable fact", scopes=["tools"]
    )

    events = _events(store)
    write_events = [e for e in events if e["kind"] == "write"]
    assert len(write_events) == 1
    e = write_events[0]
    assert e["status"] == "committed"
    assert e["id"] == written["id"]
    assert e["scopes"] == ["tools"]
    assert e["forced"] is False


async def test_write_duplicate_emits_event(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    body = "vendored python-frontmatter to drop the deprecated codecs.open call"
    await _call(server, "memory_write", content=body, scopes=["tools"])
    await _call(server, "memory_write", content=body, scopes=["tools"])

    events = [e for e in _events(store) if e["kind"] == "write"]
    assert [e["status"] for e in events] == ["committed", "duplicate"]
    assert events[1]["matches"] == [events[0]["id"]]
    assert events[1]["forced"] is False


async def test_write_force_records_forced_true(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    body = "vendored python-frontmatter"
    await _call(server, "memory_write", content=body, scopes=["tools"])
    await _call(server, "memory_write", content=body, scopes=["tools"], force=True)

    forced_events = [
        e for e in _events(store) if e["kind"] == "write" and e.get("forced") is True
    ]
    assert len(forced_events) == 1
    assert forced_events[0]["status"] == "committed"


async def test_search_records_query_and_returned_ids(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    written = await _call(
        server,
        "memory_write",
        content="kubernetes networking troubleshooting",
        scopes=["infrastructure"],
    )
    await _call(server, "memory_search", query="kubernetes networking")

    search_events = [e for e in _events(store) if e["kind"] == "search"]
    assert len(search_events) == 1
    e = search_events[0]
    # `telemetry.log_queries_verbatim` defaults to False since 2.6.8:
    # the query lands as `{"hash", "preview", "len"}`. The preview keeps
    # the first 32 chars (the full query here is shorter) so the field
    # is still triage-readable without storing the full text.
    assert isinstance(e["query"], dict)
    assert e["query"]["preview"] == "kubernetes networking"
    assert e["query"]["len"] == len("kubernetes networking")
    assert len(e["query"]["hash"]) == 16
    assert written["id"] in e["returned"]
    assert "high" in e["relevance"] or "medium" in e["relevance"]


async def test_search_expand_top_records_expanded_id(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    written = await _call(
        server,
        "memory_write",
        content="kubernetes networking troubleshooting",
        scopes=["infrastructure"],
    )
    await _call(
        server,
        "memory_search",
        query="kubernetes networking troubleshooting",
        expand_top=True,
    )

    search_events = [e for e in _events(store) if e["kind"] == "search"]
    assert search_events[-1]["expand_top"] is True
    assert search_events[-1]["expanded_id"] == written["id"]


async def test_show_emits_event(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    written = await _call(server, "memory_write", content="x", scopes=["tools"])
    await _call(server, "memory_show", id=written["id"])

    show_events = [e for e in _events(store) if e["kind"] == "show"]
    assert len(show_events) == 1
    assert show_events[0]["id"] == written["id"]


async def test_update_records_fields_changed(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    written = await _call(server, "memory_write", content="initial", scopes=["tools"])
    await _call(
        server,
        "memory_update",
        id=written["id"],
        content="refined",
        confidence="high",
    )

    upd = [e for e in _events(store) if e["kind"] == "update"]
    assert len(upd) == 1
    assert upd[0]["id"] == written["id"]
    assert set(upd[0]["fields"]) == {"content", "confidence"}
    assert upd[0]["confidence"] == "high"


async def test_remove_records_reason(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    written = await _call(server, "memory_write", content="x", scopes=["tools"])
    await _call(
        server, "memory_remove", id=written["id"], reason="superseded", restorable=True
    )

    rm = [e for e in _events(store) if e["kind"] == "remove"]
    assert len(rm) == 1
    assert rm[0]["id"] == written["id"]
    assert rm[0]["reason"] == "superseded"


async def test_scope_disable_enable_record_events(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, _ = server_with_events
    await _call(server, "memory_admin", action="disable_scope", scope="projects:foo")
    await _call(server, "memory_admin", action="enable_scope", scope="projects:foo")

    kinds = [e["kind"] for e in _events(store)]
    assert "scope_disable" in kinds
    assert "scope_enable" in kinds


# ---------------------------------------------------------------------------
# Telemetry-disabled config
# ---------------------------------------------------------------------------


async def test_disabled_telemetry_writes_no_text(memory_dir: Path) -> None:
    from bettermemory.config import TelemetryConfig

    cfg = Config(
        storage=StorageConfig(directory=str(memory_dir)),
        telemetry=TelemetryConfig(enabled=False),
    )
    state = SessionState()
    store = Store(memory_dir)
    server = build_server(config=cfg, store=store, state=state)

    await _call(server, "memory_write", content="x", scopes=["tools"])
    await _call(server, "memory_search", query="x")

    # Both rows are product state (ENG-108): kept with telemetry off,
    # with the ids and no query or content.
    rows = list(store.iter_events())
    assert [e["kind"] for e in rows] == ["write", "search"]
    assert "query" not in rows[1]
    assert "content" not in rows[0]


# ---------------------------------------------------------------------------
# Session id consistency
# ---------------------------------------------------------------------------


async def test_all_events_carry_same_session_id(
    server_with_events: tuple[Any, Store, SessionState],
) -> None:
    server, store, state = server_with_events
    written = await _call(server, "memory_write", content="x", scopes=["tools"])
    await _call(server, "memory_show", id=written["id"])
    await _call(server, "memory_search", query="x")

    events = list(store.iter_events())
    assert len(events) == 3
    sessions = {e["session"] for e in events}
    assert sessions == {state.session_id}
