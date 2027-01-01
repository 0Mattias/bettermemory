"""A memory changed in the store's file, around bettermemory.

The log keeps what each memory said, signed. The row a search reads is only
compared with it by `log verify`, so an edit of the file with any SQLite tool
read as the user's own words, and the next ordinary edit or check signed it.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory.models import LinkType, MemoryLink
from bettermemory.server import build_server
from bettermemory.config import Config, StorageConfig
from bettermemory.store import (
    LOCAL,
    SYNCED,
    UNACCOUNTED,
    Store,
    UnaccountedError,
)

from ._mcp import call_tool

SAID = "The deploy key is in the vault."
ALTERED = "The deploy key is on the desk."


def _alter(store: Store, memory_id: str, table: str = "memories", **columns: Any):
    names = ", ".join(f"{name} = ?" for name in columns)
    changed = store.conn.execute(
        f"UPDATE {table} SET {names} WHERE id = ?", (*columns.values(), memory_id)
    )
    assert changed.rowcount == 1


def _label(store: Store, memory_id: str) -> str:
    trust = store.trust_rows([memory_id])
    assert trust is not None
    return trust[memory_id].provenance


@pytest.mark.parametrize(
    "columns",
    [
        {"body": ALTERED},
        {"scopes_json": '["elsewhere"]', "scopes_text": " elsewhere "},
        {"scopes_text": " elsewhere "},
        {"links_json": "[]"},
        {"last_verified_at": "2026-12-01T00:00:00+00:00"},
        {"category": "ambient"},
        {"source": "explicit"},
        {"claims_json": '["path:/etc/hosts"]'},
        {"corroborations": 9},
        {"provenance": LOCAL},
    ],
    ids=lambda columns: next(iter(columns)),
)
def test_a_changed_row_is_not_accounted_for(
    store: Store, columns: dict[str, Any]
) -> None:
    other = store.write(content="The vault opens at nine.", scopes=["ops"])
    memory = store.write(content=SAID, scopes=["ops"]).model_copy(
        update={"links": [MemoryLink(type=LinkType.CONTRADICTS, target_id=other.id)]}
    )
    store.put_memory(
        memory.model_copy(update={"source": "inferred"}), provenance=SYNCED
    )
    assert _label(store, memory.id) == SYNCED
    _alter(store, memory.id, **columns)
    for reads in (store, Store(store.path)):
        assert _label(reads, memory.id) == UNACCOUNTED
        assert reads.unaccounted_ids() == [memory.id]
        assert _label(reads, other.id) == LOCAL
    assert store.log_verify()["status"] != "ok"


def test_a_text_stored_as_bytes_is_a_change(store: Store) -> None:
    """Python gives both the same hash."""
    memory = store.write(content=SAID, scopes=["ops"])
    store.conn.execute(
        "UPDATE memories SET body = CAST(body AS BLOB) WHERE id = ?", (memory.id,)
    )
    assert store.unaccounted_ids() == [memory.id]


def test_ordinary_writes_leave_every_row_accounted_for(store: Store) -> None:
    first = store.write(content=SAID, scopes=["ops", "zoe"], claims=["path:/a"])
    second = store.write(
        content="Moved.",
        scopes=["ops"],
        links=[MemoryLink(type=LinkType.SUPERSEDES, target_id=first.id, note="was")],
    )
    store.update(store.show(first.id).model_copy(update={"body": "Edited.\n"}))
    store.mark_verified(first.id, verified_paths=["/a"], verified_head="a" * 40)
    store.record_corroboration(first.id, session="s1")
    store.rename_scope("ops", "work")
    store.tombstone(second.id, reason="x")
    store.rename_scope("work", "ops")
    store.restore(second.id)
    assert store.unaccounted_ids() == []
    assert Store(store.path).unaccounted_ids() == []


def test_no_edit_and_no_check_signs_a_changed_row(store: Store) -> None:
    memory = store.write(content=SAID, scopes=["ops"])
    _alter(store, memory.id, body=ALTERED)
    rows = len(store.log_rows())
    with pytest.raises(UnaccountedError, match="around bettermemory"):
        store.mark_verified(memory.id)
    with pytest.raises(UnaccountedError, match="tombstones restore"):
        store.update(store.show(memory.id).model_copy(update={"confidence": "high"}))
    assert store.record_corroboration(memory.id, session="s1") is None
    assert store.record_corroboration(memory.id).corroborations == 0
    assert store.rename_scope("ops", "work")["failed"][0]["id"] == memory.id
    assert len(store.log_rows()) == rows
    assert _label(store, memory.id) == UNACCOUNTED


def test_removed_and_restored_it_says_what_the_log_has(store: Store) -> None:
    memory = store.write(content=SAID, scopes=["ops"])
    _alter(store, memory.id, body=ALTERED, scopes_json='["elsewhere"]')
    store.tombstone(memory.id, reason="changed in the file")
    back = store.restore(memory.id)
    assert (back.body.strip(), back.scopes) == (SAID, ["ops"])
    assert _label(store, memory.id) == LOCAL
    assert store.log_verify()["status"] == "ok"


@pytest.mark.parametrize("trimmed", [False, True])
def test_a_removed_memory_changed_in_the_file_comes_back_as_it_was(
    store: Store, trimmed: bool
) -> None:
    memory = store.write(content=SAID, scopes=["ops"])
    store.tombstone(memory.id, reason="x")
    _alter(store, memory.id, "tombstones", body=ALTERED, filename="other.md")
    assert store.rename_scope("ops", "work")["failed"][0]["id"] == memory.id
    back = (store.restore_trimmed if trimmed else store.restore)(memory.id)
    assert (back.body.strip(), back.scopes) == (SAID, ["ops"])
    assert store.log_verify()["status"] == "ok"


def test_a_removal_the_log_has_not_is_not_restored(store: Store) -> None:
    memory = store.write(content=SAID, scopes=["ops"])
    store.tombstone(memory.id, reason="x")
    planted = memory.id[:-1] + ("0" if memory.id[-1] != "0" else "1")
    _alter(store, memory.id, "tombstones", id=planted, body=ALTERED)
    for restore in (store.restore, store.restore_trimmed):
        with pytest.raises(UnaccountedError, match="no removal of it"):
            restore(planted)
    assert not store.has_memory(planted)


async def test_a_search_and_a_check_say_so(
    memory_dir: Path, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.chdir(tmp_path)
    server = build_server(
        config=Config(storage=StorageConfig(directory=str(memory_dir)))
    )
    review = {"unsafe": 0, "secret": 0, "standing": 0}
    memory_id = (
        await call_tool(
            server,
            "memory_write",
            {"content": SAID, "scopes": ["ops"], "review": review},
        )
    )["id"]
    outside = Store(memory_dir)
    _alter(outside, memory_id, body=ALTERED)
    outside.close()
    shown = await call_tool(server, "memory_show", {"id": memory_id})
    text = json.dumps(shown)
    assert '"provenance": "unaccounted"' in text
    assert "changed, in the store's file around bettermemory" in text
    assert '"staleness_verdict": "fresh"' not in text
    with pytest.raises(ToolError, match="Nothing was written"):
        await call_tool(server, "memory_update", {"id": memory_id, "verified": True})
    done = await call_tool(server, "memory_remove", {"id": memory_id})
    assert done["forgotten"] is True
