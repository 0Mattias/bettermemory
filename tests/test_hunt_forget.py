"""What a forget has to reach beyond the rows that name the memory.

The probe is a made-up word, as in `test_forget`: the store's files are
searched for its bytes, before the forget (it is there) and after it.
"""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from bettermemory.models import LinkType, MemoryLink
from bettermemory.recall import WORDS

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_forget import WORD, _bytes_with

RULE = "Always sign commits in the ledger repository."
OPPOSITE = "Never sign commits in the ledger repository."


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    WORDS.clear()
    yield
    WORDS.clear()


@pytest.fixture
def h(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Harness:
    return Harness(tmp_path / "store", monkeypatch)


async def _remove(h: Harness, memory_id: str, **args: Any) -> dict[str, Any]:
    done = await call_tool(h.server, "memory_remove", {"id": memory_id, **args})
    assert done["removed"] == memory_id, done
    return done


@pytest.mark.parametrize("door", ["memory_write", "memory_update"])
async def test_the_words_a_rule_was_changed_with_go_with_the_new_rule(
    h: Harness, door: str
) -> None:
    """The user's words for a change usually say the new rule. The guard's
    row names the rule they replaced, and the one they made too."""
    said = f"stop signing in the ledger repository, says {WORD}"
    old = h.seed_rule(RULE)
    if door == "memory_write":
        done = await h.write(OPPOSITE, review={"standing": 0.9, "said": said})
    else:
        plain = h.seed(OPPOSITE)
        args = {"id": plain, "category": "ambient", "said": said}
        done = await call_tool(h.server, door, args)
    assert done["status"] == "committed", done
    (row,) = h.events("standing_guard")
    assert (row["standing"], row["by"], row["said"]) == ([old], done["id"], said)
    assert _bytes_with(h.root)

    await _remove(h, done["id"], said="forget that rule about the ledger")
    assert _bytes_with(h.root) == {}
    assert h.store.log_verify()["status"] == "ok"
    left = h.events("standing_guard")[0]
    assert left["standing"] == [old] and "said" not in left


async def test_the_words_a_restore_took_go_with_the_restored_memory(
    h: Harness,
) -> None:
    old = h.seed_rule(RULE)
    new = h.store.write(
        content=OPPOSITE,
        scopes=["tools"],
        links=[MemoryLink(type=LinkType.SUPERSEDES, target_id=old)],
        home=h.home,
    ).id
    h.store.tombstone(new, reason="undone")
    args = {"action": "restore", "id": new, "said": f"bring back what {WORD} said"}
    await call_tool(h.server, "memory_admin", args)
    assert _bytes_with(h.root)
    await _remove(h, new)
    assert _bytes_with(h.root) == {}
