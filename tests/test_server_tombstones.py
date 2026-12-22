"""Server tests for the tombstone lifecycle: memory_remove stamps the
session, `memory_admin(action="tombstones")` surfaces the removed records,
`memory_admin(action="restore")` brings them back."""

from __future__ import annotations
from ._mcp import call_tool as _mcp_call

from pathlib import Path
from typing import Any

import pytest

from bettermemory.handlers.admin import TOMBSTONE_ROWS_HINT

from bettermemory.config import Config, StorageConfig
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store


@pytest.fixture
def server_with_state(memory_dir: Path) -> tuple[Any, SessionState, Store]:
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))
    state = SessionState()
    store = Store(memory_dir)
    return build_server(config=cfg, store=store, state=state), state, store


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    """Invoke a tool and return its structured payload.

    Delegates to `tests/_mcp.py`, which owns the SDK's return shape so
    the mcp 2.x port edits one function rather than forty-four.
    """
    return await _mcp_call(server, name, kwargs)


# ---------------------------------------------------------------------------
# Tool registration
# ---------------------------------------------------------------------------


async def test_tombstone_tools_registered(server_with_state: Any) -> None:
    server, _, _ = server_with_state
    tools = await server.list_tools()
    names = {t.name for t in tools}
    assert "memory_remove" in names
    assert "memory_admin" in names


# ---------------------------------------------------------------------------
# memory_remove now stamps the session
# ---------------------------------------------------------------------------


async def test_remove_writes_session_id_to_tombstone(
    server_with_state: Any,
) -> None:
    server, state, store = server_with_state
    written = await _call(server, "memory_write", content="bad fact", scopes=["tools"])
    await _call(
        server,
        "memory_remove",
        id=written["id"],
        reason="turned out wrong",
        restorable=True,
    )
    tombstone = store.load_tombstone(written["id"])
    assert tombstone.removed_session == state.session_id
    assert tombstone.removed_reason == "turned out wrong"


# ---------------------------------------------------------------------------
# memory_admin(action="tombstones")
# ---------------------------------------------------------------------------


async def test_list_tombstones_returns_removed_records(
    server_with_state: Any,
) -> None:
    server, _, _ = server_with_state
    a = await _call(server, "memory_write", content="alpha", scopes=["tools"])
    b = await _call(server, "memory_write", content="beta", scopes=["infrastructure"])
    await _call(server, "memory_remove", id=a["id"], reason="r", restorable=True)
    await _call(server, "memory_remove", id=b["id"], reason="r", restorable=True)

    counts = await _call(server, "memory_admin", action="tombstones")
    assert counts == {
        "tombstones_total": 2,
        "by_scope": {"tools": 1, "infrastructure": 1},
        "hint": TOMBSTONE_ROWS_HINT,
    }
    raw = await _call(
        server, "memory_admin", action="tombstones", scopes=["tools", "infrastructure"]
    )
    rows = raw["tombstones"]
    ids = {row["id"] for row in rows}
    assert ids == {a["id"], b["id"]}
    for row in rows:
        assert "removed" in row
        assert "removed_reason" in row
        assert "removed_session" in row
        assert "summary" in row


async def test_list_tombstones_filters_by_scope(
    server_with_state: Any,
) -> None:
    server, _, _ = server_with_state
    a = await _call(server, "memory_write", content="alpha", scopes=["tools"])
    b = await _call(server, "memory_write", content="beta", scopes=["infrastructure"])
    await _call(server, "memory_remove", id=a["id"], reason="r", restorable=True)
    await _call(server, "memory_remove", id=b["id"], reason="r", restorable=True)

    raw = await _call(server, "memory_admin", action="tombstones", scopes=["tools"])
    rows = raw["tombstones"]
    assert len(rows) == 1
    assert rows[0]["id"] == a["id"]


async def test_list_tombstones_respects_session_disabled_scope(
    server_with_state: Any,
) -> None:
    """A scope disabled via `memory_admin(action="disable_scope")` should
    be excluded from the tombstones view too: the session-disable signal
    applies broadly."""
    server, state, _ = server_with_state
    a = await _call(server, "memory_write", content="alpha", scopes=["tools"])
    await _call(server, "memory_remove", id=a["id"], reason="r", restorable=True)
    state.disable("tools")
    raw = await _call(server, "memory_admin", action="tombstones")
    assert raw == {"tombstones_total": 0, "by_scope": {}}


# ---------------------------------------------------------------------------
# memory_admin(action="restore")
# ---------------------------------------------------------------------------


async def test_restore_brings_removed_memory_back(
    server_with_state: Any,
) -> None:
    server, _, _ = server_with_state
    written = await _call(server, "memory_write", content="x", scopes=["tools"])
    await _call(
        server, "memory_remove", id=written["id"], reason="oops", restorable=True
    )
    restored = await _call(server, "memory_admin", action="restore", id=written["id"])
    assert restored["status"] == "committed"
    assert restored["id"] == written["id"]

    # memory_show now succeeds again.
    shown = await _call(server, "memory_show", id=written["id"])
    assert shown["id"] == written["id"]


async def test_restore_active_id_raises_value_error(
    server_with_state: Any,
) -> None:
    """Active memories aren't tombstones — restore should refuse, with a
    clear error message routing the caller to memory_update if they
    actually wanted to edit."""
    server, _, _ = server_with_state
    written = await _call(server, "memory_write", content="x", scopes=["tools"])
    with pytest.raises(Exception, match="active"):
        await _call(server, "memory_admin", action="restore", id=written["id"])


async def test_restore_unknown_id_raises_value_error(
    server_with_state: Any,
) -> None:
    """An id that's neither active nor tombstoned is a not-found, not a
    silent no-op."""
    from bettermemory.models import generate_ulid

    server, _, _ = server_with_state
    with pytest.raises(Exception, match="no tombstone|not found"):
        await _call(server, "memory_admin", action="restore", id=generate_ulid())


async def test_restore_emits_event(server_with_state: Any) -> None:
    server, _, store = server_with_state
    written = await _call(server, "memory_write", content="x", scopes=["tools"])
    await _call(server, "memory_remove", id=written["id"], reason="r", restorable=True)
    await _call(server, "memory_admin", action="restore", id=written["id"])

    events = list(store.iter_events())
    kinds = [e["kind"] for e in events]
    assert "restore" in kinds
    restore_events = [e for e in events if e["kind"] == "restore"]
    assert restore_events[-1]["id"] == written["id"]


# ---------------------------------------------------------------------------
# W5 regression — memory_remove handler must catch OSError from
# `store.tombstone` and re-raise as a structured ValueError
# ---------------------------------------------------------------------------
#
# Pre-W5 the handler caught only `TombstonedError` / `MemoryNotFoundError`.
# A bare OSError from a genuine disk-level failure (EIO mid-write, ENOSPC
# during the atomic rename, EACCES on the unlink, …) would escape the
# handler and surface as a 500-shaped MCP error rather than the clean
# structured ValueError shape every other failure mode uses. W1 closes
# the most common race path (FileNotFoundError under concurrent
# tombstone) by raising `TombstonedError` inside `Store.tombstone`, but
# the broader gap remains. The fix adds an `except OSError` clause that
# converts the bare error to ValueError with a descriptive message.


async def test_remove_handler_converts_oserror_to_value_error(
    server_with_state: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    """W5 regression at the handler boundary. Mock `Store.tombstone`
    to raise an OSError that simulates a genuine disk failure (e.g.
    ENOSPC during the atomic rename). The handler must convert it to
    a ValueError — NOT leak the bare OSError.

    We exercise the handler via the MCP `call_tool` boundary (which
    wraps the handler exception in `ToolError`) and assert two
    invariants:

      1. The error reaches the caller — i.e. no swallowing.
      2. Walking the `__cause__` chain, the handler's own exception
         is a `ValueError` whose cause is the original `OSError`.
         If W5 regresses (handler doesn't catch `OSError`), the
         direct cause of the wrapped ToolError would be an `OSError`
         with no intermediate `ValueError` — the assertion fails.
    """
    server, _, store = server_with_state
    written = await _call(server, "memory_write", content="x", scopes=["tools"])

    def raising_tombstone(*args: Any, **kwargs: Any) -> Any:
        # Simulate a genuine disk-level failure (not a race — those are
        # converted to TombstonedError inside Store.tombstone by W1).
        raise OSError(28, "No space left on device")

    monkeypatch.setattr(store, "tombstone", raising_tombstone)

    with pytest.raises(Exception) as excinfo:
        await _call(
            server, "memory_remove", id=written["id"], reason="r", restorable=True
        )
    # Walk the cause chain: handler-emitted ValueError(failed to
    # tombstone ...) → cause = OSError(ENOSPC).
    chain: list[BaseException] = []
    cur: BaseException | None = excinfo.value
    while cur is not None and cur not in chain:
        chain.append(cur)
        cur = cur.__cause__ or cur.__context__
    handler_value_errors = [
        e
        for e in chain
        if isinstance(e, ValueError) and "failed to tombstone" in str(e)
    ]
    assert handler_value_errors, (
        f"W5 regression: handler did not wrap OSError into ValueError. "
        f"Cause chain: {[type(e).__name__ + ': ' + str(e) for e in chain]}"
    )
    underlying = [e for e in chain if isinstance(e, OSError) and e.errno == 28]
    assert underlying, (
        f"Original OSError must be preserved via `from exc` cause chain "
        f"for diagnostics. Cause chain: "
        f"{[type(e).__name__ + ': ' + str(e) for e in chain]}"
    )


def test_the_tombstone_counts_name_every_scope_up_to_the_cap() -> None:
    from bettermemory.handlers.admin import TOMBSTONE_SCOPES_NAMED, _tombstone_counts

    rows = [{"scopes": [f"s{i}"]} for i in range(TOMBSTONE_SCOPES_NAMED + 3)]
    rows.append({"scopes": ["s0"]})
    out = _tombstone_counts(rows)
    assert out["tombstones_total"] == TOMBSTONE_SCOPES_NAMED + 4
    assert len(out["by_scope"]) == TOMBSTONE_SCOPES_NAMED
    assert next(iter(out["by_scope"])) == "s0"
    assert out["other_scopes"] == 3
    assert "query=" in out["hint"]


async def test_query_finds_a_tombstone_without_its_scope(
    server_with_state: Any,
) -> None:
    server, _, _ = server_with_state
    a = await _call(server, "memory_write", content="alpha note", scopes=["tools"])
    await _call(server, "memory_remove", id=a["id"], reason="r", restorable=True)
    raw = await _call(server, "memory_admin", action="tombstones", query="ALPHA")
    assert [row["id"] for row in raw["tombstones"]] == [a["id"]]
    with pytest.raises(Exception, match="`query` is tombstones'"):
        await _call(server, "memory_admin", action="health", query="alpha")
    with pytest.raises(Exception, match="`section` is health's"):
        await _call(server, "memory_admin", action="tombstones", section="x")
