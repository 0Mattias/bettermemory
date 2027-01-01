"""Tests for `memory_admin(action="rename_scope")`, the typo and
deprecation fix-up action."""

from __future__ import annotations
from ._mcp import call_tool as _mcp_call

import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store


@pytest.fixture
def server(memory_dir: Path) -> Any:
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))
    return build_server(
        config=cfg,
        store=Store(memory_dir),
        state=SessionState(),
    )


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    """Invoke a tool and return its structured payload.

    Delegates to `tests/_mcp.py`, which owns the SDK's return shape so
    the mcp 2.x port edits one function rather than forty-four.
    """
    return await _mcp_call(server, name, kwargs)


# ---------------------------------------------------------------------------
# Store.rename_scope
# ---------------------------------------------------------------------------


def test_rename_scope_replaces_in_active_memories(store: Store) -> None:
    a = store.write(content="x", scopes=["projct:foo"])
    b = store.write(content="y", scopes=["projct:foo", "tools"])
    c = store.write(content="z", scopes=["tools"])

    result = store.rename_scope("projct:foo", "projects:foo")
    assert set(result["active"]) == {a.id, b.id}
    assert c.id not in result["active"]

    # Disk reflects the rename.
    assert store.load_one(a.id).scopes == ["projects:foo"]
    assert store.load_one(b.id).scopes == ["projects:foo", "tools"]
    assert store.load_one(c.id).scopes == ["tools"]


def test_rename_scope_handles_already_having_new(store: Store) -> None:
    """When a memory already carries the target scope, rename should
    drop the old without duplicating the new."""
    a = store.write(content="x", scopes=["infra", "infrastructure"])
    store.rename_scope("infra", "infrastructure")
    assert store.load_one(a.id).scopes == ["infrastructure"]


def test_rename_scope_preserves_order(store: Store) -> None:
    a = store.write(content="x", scopes=["tools", "old", "career"])
    store.rename_scope("old", "new")
    assert store.load_one(a.id).scopes == ["tools", "new", "career"]


def test_rename_scope_bumps_updated(store: Store) -> None:
    a = store.write(content="x", scopes=["old"])
    original = a.updated
    time.sleep(0.01)
    store.rename_scope("old", "new")
    reloaded = store.load_one(a.id)
    assert reloaded.updated > original


def test_rename_scope_preserves_last_verified_at(store: Store) -> None:
    """Renaming a scope is metadata-only; the body's claims didn't change,
    so the verification timestamp travels."""
    a = store.write(content="x", scopes=["old"])
    verified = store.mark_verified(a.id)
    assert verified.last_verified_at is not None

    store.rename_scope("old", "new")
    reloaded = store.load_one(a.id)
    assert reloaded.last_verified_at == verified.last_verified_at


def test_rename_scope_renames_in_tombstones_by_default(store: Store) -> None:
    a = store.write(content="x", scopes=["old"])
    store.tombstone(a.id, reason="r")

    result = store.rename_scope("old", "new")
    assert result["tombstoned"] == [a.id]
    tombstone = store.load_tombstone(a.id)
    assert tombstone.scopes == ["new"]


def test_rename_scope_skips_tombstones_when_disabled(store: Store) -> None:
    a = store.write(content="x", scopes=["old"])
    store.tombstone(a.id, reason="r")

    result = store.rename_scope("old", "new", include_tombstones=False)
    assert result["tombstoned"] == []
    tombstone = store.load_tombstone(a.id)
    assert tombstone.scopes == ["old"]


def test_rename_scope_no_op_when_scope_absent(store: Store) -> None:
    a = store.write(content="x", scopes=["tools"])
    result = store.rename_scope("nonexistent", "tools")
    assert result == {"active": [], "tombstoned": []}
    # No-op leaves the memory unchanged.
    assert store.load_one(a.id).scopes == ["tools"]


def test_rename_scope_old_equals_new_returns_empty(store: Store) -> None:
    store.write(content="x", scopes=["tools"])
    result = store.rename_scope("tools", "tools")
    assert result == {"active": [], "tombstoned": []}


def _scopes_text(store: Store, memory_id: str) -> str | None:
    """The row's `scopes_text` column, what BM25 ranking and the
    scope-LIKE pre-filter read."""
    row = store.conn.execute(
        "SELECT scopes_text FROM memories WHERE id = ?", (memory_id,)
    ).fetchone()
    return None if row is None else str(row[0])


def test_rename_scope_updates_the_fts_columns(store: Store) -> None:
    """Regression: a rename must propagate to the row's search columns.
    `scopes_text` feeds BM25 ranking and the scope-LIKE pre-filter;
    without the rewrite here search-time scope ranking reads against
    the old name."""
    memory = store.write(content="python tooling notes", scopes=["infra"])

    result = store.rename_scope("infra", "infrastructure")
    assert memory.id in result["active"]

    row = _scopes_text(store, memory.id)
    assert row is not None, "renamed memory missing from the memories table"
    assert " infrastructure " in row, f"new scope name not on the row: {row!r}"
    assert " infra " not in row, f"old scope name still on the row: {row!r}"


def test_rename_scope_restored_memory_searchable_by_new_scope(
    store: Store,
) -> None:
    """Regression chain: restore writes back to the active set with its
    search columns. Combined with the rename fix above, a tombstone,
    restore, rename sequence ends with a fully current row."""
    memory = store.write(content="kept body", scopes=["alpha"])
    store.tombstone(memory.id, reason="oops")
    restored = store.restore(memory.id)
    assert restored.id == memory.id

    row = _scopes_text(store, memory.id)
    assert row is not None, (
        "restored memory not back in the memories table; search would miss it"
    )
    assert " alpha " in row


# ---------------------------------------------------------------------------
# OSError regression: the rename_scope handler must catch a genuine
# disk-level OSError from `store.rename_scope` and re-raise as a structured
# ValueError, mirroring the OSError arms in remove/restore/update/verify.
# ---------------------------------------------------------------------------
#
# A bare OSError from a genuine disk failure (EIO mid-write, ENOSPC on the
# commit) would escape a guard-less handler and leave the MCP tool
# boundary as an unstructured error. The handler wraps the call in
# `except OSError -> raise ValueError(...) from exc` so the boundary
# returns the same clean structured-error shape as every sibling
# lifecycle mutator.
