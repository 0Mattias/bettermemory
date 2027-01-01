"""Which memories a scan for contradictions compares.

`bettermemory review conflicts --scan` reads the whole store, and a pair it
files marks both memories "disputed by another memory" wherever a hook shows
them. A write compares only the memories a session there is shown together;
the scan reads the same: what a newer memory replaced, what is held out of
force and another project's memory disagree with nothing.
"""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from bettermemory._handlers import ToolHandlers
from bettermemory._response import ResponseBuilder
from bettermemory.conflicts import ConflictQueue
from bettermemory.handlers.conflicts import memory_conflicts
from bettermemory.models import Category
from bettermemory.recall_admission import disputed_marks
from bettermemory.store import Store

from ._review_rows import Harness, fix_origin_and_identity, set_tau
from .test_membership_security import Lab

OLD = "The nightly report for finance runs at 4 in the morning on worker two."
NEW = "The nightly report for finance runs at 5 in the morning on worker two."


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    yield


@pytest.fixture
def h(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Harness:
    return Harness(tmp_path / "store", monkeypatch)


def _write(h: Harness, text: str, **more: Any) -> str:
    return h.store.write(content=text, scopes=["ops"], home=h.home, **more).id


def _deps(h: Harness, store: Store | None = None) -> ToolHandlers:
    return ToolHandlers(
        config=h.config,
        store=store or h.store,
        sessions=h.state,
        recorder=h.recorder,
        responses=ResponseBuilder(stale_after_days=30),
    )


async def _scan(h: Harness, store: Store | None = None) -> dict[str, Any]:
    return await memory_conflicts(_deps(h, store), scan=True)


async def test_two_values_of_one_project_are_a_pair(h: Harness) -> None:
    ids = {_write(h, OLD), _write(h, NEW)}
    (row,) = (await _scan(h))["pending"]
    assert {row["a"]["id"], row["b"]["id"]} == ids


async def test_a_value_and_the_one_it_replaced_are_none(h: Harness) -> None:
    old = _write(h, OLD)
    _write(h, NEW, links=[{"type": "supersedes", "target_id": old}])
    assert (await _scan(h))["pending"] == []


async def test_a_held_fact_is_paired_with_nothing(h: Harness) -> None:
    old = _write(h, OLD)
    newer = _write(
        h, "Finance reads mail.", links=[{"type": "supersedes", "target_id": old}]
    )
    h.store.forget([newer])
    _write(h, NEW)
    assert (await _scan(h))["pending"] == []


async def test_a_pair_that_is_settled_leaves_the_queue(h: Harness) -> None:
    old, new = _write(h, OLD), _write(h, NEW)
    assert (await _scan(h))["pending_total"] == 1
    _write(h, "It is 6 now.", links=[{"type": "supersedes", "target_id": old}])
    after = await _scan(h)
    assert after["scan"]["dropped"] == 1 and after["pending"] == []
    assert h.store.has_memory(new)


async def test_a_hunch_does_not_hold_the_clean_up_back(h: Harness) -> None:
    old = _write(h, OLD)
    _write(h, NEW)
    _write(h, "Is worker two slow?", category=Category.HUNCH)
    await _scan(h)
    h.store.tombstone(old, reason="moved")
    after = await _scan(h)
    assert after["scan"]["gc_deferred"] == 0 and after["scan"]["dropped"] == 1
    assert ConflictQueue(h.store).load() == []


@pytest.mark.parametrize(
    ("one", "other", "pairs"),
    [
        ("root", "root", 1),
        ("part", "root", 1),
        ("plain", "root", 1),
        ("other", "root", 0),
    ],
)
async def test_a_pair_is_of_memories_shown_together(
    h: Harness, tmp_path: Path, one: str, other: str, pairs: int
) -> None:
    lab = Lab(tmp_path / "lab")
    for place, text in ((one, OLD), (other, NEW)):
        lab.store.write(content=text, scopes=["ops"], home=lab.callers[place].home())
    found = await _scan(h, lab.store)
    texts = {row[s]["summary"] for row in found["pending"] for s in ("a", "b")}
    assert sum("nightly" in t or "in the morning" in t for t in texts) == 2 * pairs


async def test_a_pair_ruled_a_contradiction_stays_marked_until_one_goes(
    h: Harness,
) -> None:
    """The ruling says that one of the two is wrong, not which: a session that
    opened with both as plain facts would build on either."""
    old, new = _write(h, OLD), _write(h, NEW)
    (row,) = (await _scan(h))["pending"]
    deps = _deps(h)
    await memory_conflicts(deps, resolve=row["id"], verdict="contradiction")
    assert set(disputed_marks(h.store.open_conflict_pairs())) == {old, new}
    # Another label settles nothing, a corrected text does.
    memory = h.store.load_one(old)
    h.store.update(memory.model_copy(update={"scopes": ["ops", "finance"]}))
    assert set(disputed_marks(h.store.open_conflict_pairs())) == {old, new}
    h.store.update(h.store.load_one(old).model_copy(update={"body": NEW}))
    assert h.store.open_conflict_pairs() == []


async def test_a_contradiction_changed_to_another_is_asked_again(h: Harness) -> None:
    """The mark goes with the text that was judged, so a text that still
    disagrees has to come back for a verdict."""
    old, _new = _write(h, OLD), _write(h, NEW)
    (row,) = (await _scan(h))["pending"]
    await memory_conflicts(_deps(h), resolve=row["id"], verdict="contradiction")
    assert (await _scan(h))["pending"] == []
    other = h.store.load_one(old).model_copy(update={"body": OLD.replace("4", "6")})
    h.store.update(other)
    (again,) = (await _scan(h))["pending"]
    assert again["id"] == row["id"]


async def test_a_ruling_ends_with_the_side_that_was_removed(h: Harness) -> None:
    old = _write(h, OLD)
    _write(h, NEW)
    (row,) = (await _scan(h))["pending"]
    await memory_conflicts(_deps(h), resolve=row["id"], verdict="contradiction")
    h.store.tombstone(old, reason="wrong")
    assert h.store.open_conflict_pairs() == []
