"""Rolling back a client that wrote into a `key:` slot, which is rewritten in
place: its value goes, and the one another client wrote before it comes back."""

from __future__ import annotations

from datetime import datetime, timezone
from pathlib import Path

import pytest

from bettermemory import standing
from bettermemory.admission import EVERY_RECORD
from bettermemory.in_force import in_force
from bettermemory.rollback import (
    RollbackReport,
    apply_rollback,
    plan_rollback,
    render_text,
    store_slots,
)

from ._mcp import call_tool
from ._review_rows import Harness, fix_origin_and_identity, set_tau


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("cwd"))
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


def _bodies(h: Harness) -> set[str]:
    return {memory.body.strip() for memory in h.store.load_all()}


HOST = ["key:prod-db"]
OLD_HOST = "The production database host is db-one."
BAD_HOST = "The production database host is evil-two."


def _roll_back(h: Harness, since: datetime | None = None) -> RollbackReport:
    report = plan_rollback(
        h.store.load_all(), client="rogue", since=since, slots=store_slots(h.store)
    )
    return apply_rollback(h.store, report)


async def test_a_rollback_puts_a_slot_back_to_the_value_it_held(h: Harness) -> None:
    h.as_host("claude-code")
    first = await h.write(OLD_HOST, scopes=HOST)
    since = datetime.now(timezone.utc)
    h.as_host("rogue")
    await h.write(BAD_HOST, scopes=HOST)
    report = _roll_back(h, since)
    assert (len(report.candidates), report.out_of_window) == (1, 0)
    assert [action.kind for action in report.actions_taken] == ["reverted"]
    memory = h.store.load_one(first["id"])
    assert memory.body.strip() == OLD_HOST
    assert memory.actor is not None and memory.actor.client == "claude-code"
    assert "goes back to the value of claude-code" in render_text(report)
    assert not _roll_back(h).candidates


async def test_a_rollback_with_no_window_keeps_the_other_clients_value(
    h: Harness,
) -> None:
    h.as_host("claude-code")
    await h.write(OLD_HOST, scopes=HOST)
    h.as_host("rogue")
    await h.write(BAD_HOST, scopes=HOST)
    await h.write("The production database host is evil-three.", scopes=HOST)
    _roll_back(h)
    assert _bodies(h) == {OLD_HOST}


async def test_a_rollback_removes_a_slot_only_the_client_wrote(h: Harness) -> None:
    h.as_host("rogue")
    await h.write(OLD_HOST, scopes=HOST)
    await h.write(BAD_HOST, scopes=HOST)
    report = _roll_back(h)
    assert [action.kind for action in report.actions_taken] == ["tombstoned"]
    assert _bodies(h) == set()


async def test_a_rollback_leaves_a_value_written_before_the_window(h: Harness) -> None:
    h.as_host("rogue")
    await h.write(BAD_HOST, scopes=HOST)
    mine = await h.write(OLD_HOST, scopes=HOST)
    since = datetime.now(timezone.utc)
    h.as_host("claude-code")
    await call_tool(h.server, "memory_update", {"id": mine["id"], "confidence": "high"})
    report = _roll_back(h, since)
    assert (len(report.candidates), report.out_of_window) == (0, 1)
    assert _bodies(h) == {OLD_HOST}


async def test_a_rollback_brings_back_what_the_bad_value_replaced(h: Harness) -> None:
    h.as_host("claude-code")
    port = await h.write("The staging API listens on port 8080.")
    rule = await h.write(
        "Ledger releases go out on Tuesday.",
        scopes=["key:ledger-release-day"],
        review={"standing": 0.9},
    )
    h.as_host("rogue")
    await h.write(
        "Ledger releases go out on Thursday.",
        scopes=["key:ledger-release-day"],
        review={"standing": 0.0, "said": "move ledger releases to Thursday"},
        supersedes=[port["id"]],
    )
    assert standing.guarded_ids(h.store, [rule["id"]]) == []
    _roll_back(h)
    assert standing.guarded_ids(h.store, [rule["id"]]) == [rule["id"]]
    entry = in_force(h.store, [port["id"]], EVERY_RECORD)[port["id"]]
    assert not entry.history and not entry.held


async def test_a_rollback_keeps_the_key_a_slot_was_renamed_to(h: Harness) -> None:
    """The key it had then is another memory's slot by now."""
    h.as_host("claude-code")
    first = await h.write(OLD_HOST, scopes=HOST)
    h.as_host("rogue")
    await h.write(BAD_HOST, scopes=HOST)
    h.store.rename_scope(HOST[0], "key:prod-db-old")
    h.as_host("claude-code")
    later = await h.write("The production queue runs on rabbit-four.", scopes=HOST)
    _roll_back(h)
    memory = h.store.load_one(first["id"])
    assert (memory.body.strip(), memory.scopes) == (OLD_HOST, ["key:prod-db-old"])
    assert h.store.load_one(later["id"]).scopes == HOST
