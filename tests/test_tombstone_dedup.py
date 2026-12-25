"""Tests for tombstone-aware dedup.

The active-side dedup catches "you already wrote this"; the tombstone-side
catches "you already wrote this *and* removed it for a reason." Without it,
the lesson encoded in `removed_reason` is silently discarded the moment
the writer re-creates the same fact.
"""

from __future__ import annotations
from ._mcp import call_tool as _mcp_call

from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.search import (
    HIGH_SIMILARITY,
    MEDIUM_SIMILARITY,
    find_similar_tombstones,
)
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
# search_dedup.find_similar_tombstones
# ---------------------------------------------------------------------------


def test_find_similar_tombstones_flags_high_overlap(store: Store) -> None:
    body = "vendored python-frontmatter to drop the deprecated codecs.open call"
    memory = store.write(content=body, scopes=["tools"])
    store.tombstone(memory.id, reason="testing")

    hits = find_similar_tombstones(body, store.load_tombstones())
    assert len(hits) == 1
    assert hits[0].id == memory.id
    assert hits[0].relevance == "high-removed"
    assert hits[0].removed_reason == "testing"
    assert hits[0].removed_at is not None


def test_find_similar_tombstones_flags_medium_overlap(store: Store) -> None:
    """A partial overlap should land in `medium-removed` — surfaced
    advisorily, not blocking on the dedup gate."""
    memory = store.write(
        content=("vendored python-frontmatter to drop the deprecated codecs.open call"),
        scopes=["tools"],
    )
    store.tombstone(memory.id, reason="bad fact")

    # Shares the claim's subject but not its specifics. Measured Jaccard
    # 0.556, inside [MEDIUM_SIMILARITY, HIGH_SIMILARITY) = [0.40, 0.75).
    # The previous fixture scored 0.20 — below the medium threshold — so
    # `hits` was empty, the `if hits:` guard was false, and this test
    # executed ZERO assertions while passing. Unconditional now, and
    # pinned to the exact relevance rather than a set that also admits
    # `high-removed`.
    new_body = (
        "vendored python-frontmatter to drop the deprecated codecs module warning"
    )
    hits = find_similar_tombstones(new_body, store.load_tombstones())
    assert len(hits) == 1, f"expected one medium hit, got {hits}"
    assert MEDIUM_SIMILARITY <= hits[0].similarity < HIGH_SIMILARITY
    assert hits[0].relevance == "medium-removed"
    assert hits[0].id == memory.id
    assert hits[0].removed_reason == "bad fact"


def test_find_similar_tombstones_skips_unrelated(store: Store) -> None:
    memory = store.write(content="alpha topic body", scopes=["tools"])
    store.tombstone(memory.id, reason="r")

    hits = find_similar_tombstones(
        "completely unrelated content here", store.load_tombstones()
    )
    assert hits == []


def test_find_similar_tombstones_empty_input() -> None:
    assert find_similar_tombstones("body", []) == []
    assert find_similar_tombstones("", []) == []


def test_find_similar_tombstones_sort_order(store: Store) -> None:
    """Hits should sort by similarity descending."""
    a = store.write(content="alpha beta gamma delta epsilon", scopes=["tools"])
    b = store.write(content="alpha beta gamma delta", scopes=["tools"])
    store.tombstone(a.id, reason="r")
    store.tombstone(b.id, reason="r")

    hits = find_similar_tombstones("alpha beta gamma delta", store.load_tombstones())
    assert len(hits) >= 2
    # Better-overlap hit (b, an exact match) should rank first.
    assert hits[0].id == b.id


# ---------------------------------------------------------------------------
# memory_write integration: previously_removed status
# ---------------------------------------------------------------------------


async def test_write_blocks_when_high_tombstone_match(server: Any) -> None:
    body = "vendored python-frontmatter to drop the deprecated codecs.open call"
    written = await _call(server, "memory_write", content=body, scopes=["tools"])
    await _call(
        server, "memory_remove", id=written["id"], reason="bad fact", restorable=True
    )

    duplicate = await _call(server, "memory_write", content=body, scopes=["tools"])
    assert duplicate["status"] == "previously_removed"
    assert duplicate["removed_matches"][0]["id"] == written["id"]
    assert duplicate["removed_matches"][0]["removed_reason"] == "bad fact"
    assert "hint" in duplicate
    assert "bettermemory tombstones restore" in duplicate["hint"]


async def test_write_succeeds_when_only_medium_tombstone_match(
    server: Any,
) -> None:
    """Medium-overlap tombstones are advisory — the write should commit
    and surface them as `removed_related`, not block."""
    written = await _call(
        server,
        "memory_write",
        content=("vendored python-frontmatter to drop the deprecated codecs.open call"),
        scopes=["tools"],
    )
    await _call(
        server, "memory_remove", id=written["id"], reason="bad fact", restorable=True
    )

    new_body = (
        "vendored python-frontmatter to drop the deprecated codecs module warning"
    )
    new_write = await _call(server, "memory_write", content=new_body, scopes=["tools"])
    # The old fixture scored 0.20 and matched nothing, so `!=
    # previously_removed` was trivially true against an empty match set —
    # it would have held with the whole tombstone gate deleted. This body
    # scores 0.556, so the medium path is genuinely exercised: the write
    # commits AND carries the advisory.
    assert new_write["status"] == "committed"
    assert new_write["status"] != "previously_removed"
    assert new_write["removed_related"][0]["id"] == written["id"]
    assert new_write["removed_related"][0]["relevance"] == "medium-removed"


async def test_committed_response_surfaces_removed_related(server: Any) -> None:
    """When a successful write has medium-overlap tombstone matches, they
    should land under `removed_related` so the writer can consult them."""
    a_body = "alpha beta gamma delta epsilon zeta eta theta iota"
    a = await _call(server, "memory_write", content=a_body, scopes=["tools"])
    await _call(server, "memory_remove", id=a["id"], reason="archived", restorable=True)

    # Overlaps on five of nine tokens — measured Jaccard 0.575, inside
    # the medium band. The previous fixture scored 0.214, so
    # `removed_related` was never present, the two-clause guard was
    # false, and this test asserted nothing at all. Mutation-checked:
    # forcing `removed_related = []` in the write gate now fails here.
    b_body = "alpha beta gamma delta epsilon kappa lambda mu"
    b = await _call(server, "memory_write", content=b_body, scopes=["tools"])
    assert b["status"] == "committed", b
    assert "removed_related" in b, f"the advisory never reached the response: {b}"
    match = b["removed_related"][0]
    assert match["id"] == a["id"]
    assert match["relevance"] == "medium-removed"
    assert match["removed_reason"] == "archived"


async def test_force_bypasses_tombstone_dedup(server: Any) -> None:
    body = "vendored python-frontmatter to drop the deprecated codecs.open call"
    first = await _call(server, "memory_write", content=body, scopes=["tools"])
    await _call(server, "memory_remove", id=first["id"], reason="r", restorable=True)

    forced = await _call(
        server, "memory_write", content=body, scopes=["tools"], force=True
    )
    assert forced["status"] == "committed"


async def test_write_after_restore_uses_active_dedup(server: Any) -> None:
    """If a memory is removed then restored, dedup should treat it as
    active again (status=duplicate), not as a tombstone match."""
    body = "vendored python-frontmatter to drop the deprecated codecs.open call"
    written = await _call(server, "memory_write", content=body, scopes=["tools"])
    await _call(server, "memory_remove", id=written["id"], reason="r", restorable=True)
    await _call(server, "memory_admin", action="restore", id=written["id"])

    duplicate = await _call(server, "memory_write", content=body, scopes=["tools"])
    assert duplicate["status"] == "duplicate"
    assert duplicate["matches"][0]["id"] == written["id"]
