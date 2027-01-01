"""What an edit that changes no text leaves alone, and what it may not name."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory.models import Category, LinkType, generate_ulid

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau

LIKES = "The user prefers short answers."


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


async def _update(h: Harness, memory_id: str, **args: Any) -> dict[str, Any]:
    return await call_tool(h.server, "memory_update", {"id": memory_id, **args})


@pytest.mark.parametrize("kind", ["supersedes", "extends", "contradicts"])
async def test_a_link_to_no_memory_is_refused(h: Harness, kind: str) -> None:
    old, new = h.seed("The port is 8080."), h.seed("The port is 9090.")
    links = [{"type": kind, "target_id": generate_ulid()}]
    with pytest.raises(ToolError, match="not an active memory: no memory"):
        await _update(h, new, links=links)
    removed = h.seed("The port was 7070.")
    h.store.tombstone(removed, reason="wrong")
    with pytest.raises(ToolError, match="not an active memory"):
        await _update(h, new, links=[{"type": kind, "target_id": removed}])
    assert h.store.load_one(new).links == []
    # One the record has may outlive what it names.
    kept = {"type": kind, "target_id": old}
    assert (await _update(h, new, links=[kept]))["status"] == "committed"
    h.store.tombstone(old, reason="wrong")
    done = await _update(h, new, links=[kept], confidence="low")
    assert done["status"] == "committed"
    (link,) = h.store.load_one(new).links
    assert (link.type, link.target_id) == (LinkType(kind), old)


async def test_the_same_text_sent_again_keeps_what_was_checked(h: Harness) -> None:
    body = "The build reads README.md."
    memory = h.seed(body)
    h.store.mark_verified(memory, verified_paths=["README.md"])
    done = await _update(h, memory, content=f"  {body}\n", standing=0)
    assert done["status"] == "committed"
    kept = h.store.load_one(memory)
    assert kept.last_verified_at is not None and kept.verified_paths == ["README.md"]
    await _update(h, memory, content="The build reads LICENSE.", standing=0)
    changed = h.store.load_one(memory)
    assert changed.last_verified_at is None and changed.verified_paths == []


@pytest.mark.parametrize("guess", [Category.USER_INFERENCE, Category.HUNCH])
@pytest.mark.parametrize("label", ["fact", "ambient"])
async def test_a_guess_about_the_user_is_no_fact_by_its_label(
    h: Harness, guess: Category, label: str
) -> None:
    memory = h.store.write(
        content=LIKES, scopes=["tools"], home=h.home, category=guess
    ).id
    refused = await _update(h, memory, category=label)
    assert refused["status"] == "user_claim_warning"
    assert "guess about the user" in refused["hint"]
    assert h.store.load_one(memory).category == guess
    done = await _update(h, memory, category=label, acknowledge_user_claim=True)
    assert done["status"] == "committed"
    assert h.store.load_one(memory).category == Category(label)


async def test_a_repeated_link_is_kept_once(h: Harness) -> None:
    old, new = h.seed("The port is 8080."), h.seed("The port is 9090.")
    twice = [{"type": "supersedes", "target_id": old, "note": n} for n in ("a", "b")]
    twice.append({"type": "extends", "target_id": old})
    assert (await _update(h, new, links=twice))["status"] == "committed"
    links = [(x.type, x.note) for x in h.store.load_one(new).links]
    assert links == [(LinkType.SUPERSEDES, "b"), (LinkType.EXTENDS, None)]


async def test_a_repeated_scope_is_kept_once(h: Harness) -> None:
    twice = ["tools", "net", "tools"]
    done = await h.write("The proxy sits in Oslo.", scopes=twice)
    assert h.store.load_one(done["id"]).scopes == ["tools", "net"]
    await _update(h, done["id"], scopes=["ops", "tools", "ops"])
    assert h.store.load_one(done["id"]).scopes == ["ops", "tools"]
