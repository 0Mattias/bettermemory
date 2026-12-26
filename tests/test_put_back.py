"""What a restore, a removal and a capture's undo leave in force, and say so."""

from __future__ import annotations

import sys
from concurrent.futures import ThreadPoolExecutor
from datetime import timedelta
from pathlib import Path
from typing import Any

import pytest

from bettermemory import capture_review, cli, lifetimes, standing
from bettermemory.models import utcnow
from bettermemory.store import Store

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
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    return Harness(tmp_path / "store", monkeypatch)


async def _tool(h: Harness, tool: str, **args: Any) -> dict[str, Any]:
    return await call_tool(h.server, tool, args)


def _cli(*argv: str) -> None:
    with pytest.MonkeyPatch.context() as patch, ThreadPoolExecutor(1) as pool:
        patch.setattr(sys, "argv", ["bettermemory", *argv])
        pool.submit(cli.main).result()


async def test_the_tombstones_command_names_what_is_out_of_force(
    h: Harness, capsys: pytest.CaptureFixture[str]
) -> None:
    old = (await h.write("The API listens on port 8443."))["id"]
    new = await h.write("The API listens on 9443.", supersedes=[old])
    await _tool(h, "memory_remove", id=new["id"])
    _cli("tombstones", "list")
    out = capsys.readouterr().out
    assert old in out and "the memory that replaced them was removed" in out
    _cli("tombstones", "restore", old)
    assert "replaced it" not in capsys.readouterr().out
    _cli("tombstones", "list")
    assert old not in capsys.readouterr().out


async def test_a_restore_of_a_replaced_memory_names_what_replaced_it(
    h: Harness, capsys: pytest.CaptureFixture[str]
) -> None:
    old = (await h.write("The API listens on port 8443."))["id"]
    new = (await h.write("The API listens on 9443.", supersedes=[old]))["id"]
    await _tool(h, "memory_remove", id=old, reason="old", restorable=True)
    _cli("tombstones", "restore", old)
    assert f"{new} replaced it and still does" in capsys.readouterr().out


async def test_a_restored_fact_comes_up_again(h: Harness) -> None:
    old = (await h.write("The API listens on port 8443."))["id"]
    new = (await h.write("The API listens on 9443.", supersedes=[old]))["id"]
    await _tool(h, "memory_remove", id=new)
    memory = h.store.load_one(old)
    later = utcnow() + timedelta(days=100)
    assert lifetimes.lapsed_ids(h.store, [memory], now=later) == {old}
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr("bettermemory.log._utcnow_iso", lambda: later.isoformat())
        h.recorder.record("restore", id=old, scopes=memory.scopes)
    assert lifetimes.lapsed_ids(h.store, [memory], now=later) == set()


async def test_an_undo_stopped_after_its_commit_leaves_nothing_out(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    """All of it is one transaction: a stop leaves the whole undo or none."""
    old = h.store.write(content="The API listens on port 8443.", scopes=["api"]).id
    batch: list[bool] = []
    real = standing.bring_back_undone

    def seen(store: Store, removed: Any) -> None:
        batch.append(store.in_batch)
        real(store, removed)

    monkeypatch.setattr(capture_review, "bring_back_undone", seen)
    new = h.store.write(
        content="The API listens on 9443.",
        scopes=["api"],
        links=[{"type": "supersedes", "target_id": old}],
    )
    report = capture_review.UndoReport(batch="b")
    monkeypatch.setattr(
        capture_review,
        "plan_undo",
        lambda *_a, **_k: capture_review.UndoReport(batch="b", to_undo=[new.id]),
    )
    monkeypatch.setattr(capture_review.cap, "record_undo", lambda *_a: None)
    capture_review.apply_undo(h.store, report)
    assert batch == [True]
    assert not standing.uncovered_ids(h.store, [old])
