"""The delivery rows under rule rs-v5 (design 8.11): what the `session_brief`
and `prompt_recall` rows carry.

From rs-v5 each row carries the caller's ``checkout`` (None where its
resolution names none) and ``membership_rule`` (the resolution's rule, or the
outcome that admitted the caller nothing). The rows are written by the
production surfaces against real repositories under ``tmp_path``.
"""

from __future__ import annotations

import os
import shutil
import threading
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory import location
from bettermemory.admission import NO_RESOLUTION
from bettermemory.membership import INDETERMINATE
from bettermemory.origin import Origin
from bettermemory.recall import RULE, RecallState, session_brief

from .test_membership_security import _git
from .test_recall_brief import _World
from .test_recall_prompt import REPO, PromptWorld

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")


def _rows(world: Any, kind: str) -> list[dict[str, Any]]:
    return [e for e in world.store.iter_events() if e["kind"] == kind]


def _linked_worktree(primary: Path, path: Path) -> Path:
    """A linked worktree of `primary` at `path`: another checkout of the
    same project (design 2.1), at another worktree root."""
    _git(primary, "worktree", "add", "-q", "-b", "side", str(path))
    return path.resolve()


def test_the_rule_is_rs_v9() -> None:
    assert RULE == "rs-v9"


# ---------------------------------------------------------------------------
# The brief's row
# ---------------------------------------------------------------------------


def test_a_brief_row_carries_the_checkout_and_the_rule(
    tmp_path: Path,
) -> None:
    world = _World(tmp_path)
    first = world.fresh("prefer short release notes in this project")
    second = world.fresh("the deploy window is tuesday mornings for this project")

    result = world.brief()

    assert result.ids == (second.id, first.id)
    (row,) = _rows(world, "session_brief")
    resolution = world.resolve(world.repo).resolution
    assert row["rule"] == "rs-v9"
    assert row["checkout"] == world.home.checkout == resolution.checkout
    assert row["membership_rule"] == resolution.rule


def test_a_brief_row_of_a_caller_nothing_was_read_for(tmp_path: Path) -> None:
    """A caller nothing could be read for is admitted nothing: its row
    names no checkout, and the outcome stands for the rule."""
    world = _World(tmp_path)
    world.fresh("prefer short release notes in this project")

    unknown = world.resolve(None).resolution
    assert unknown.outcome == INDETERMINATE
    world.brief(resolution=unknown)

    (row,) = _rows(world, "session_brief")
    assert row["ids"] == []
    assert row["checkout"] is None
    assert row["membership_rule"] == INDETERMINATE


def test_a_brief_row_of_a_resolution_that_raised(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    world = _World(tmp_path)
    world.fresh("prefer short release notes in this project")

    def raises(*_args: Any, **_kwargs: Any) -> Any:
        raise RuntimeError("the ladder failed")

    monkeypatch.setattr(location, "resolve_hook", raises)
    session_brief(
        session_id="raised",
        config=world.config,
        store=world.store,
        state=RecallState(),
        cwd=world.repo,
    )
    (row,) = _rows(world, "session_brief")
    assert row["checkout"] is None
    assert row["membership_rule"] == NO_RESOLUTION


# ---------------------------------------------------------------------------
# The prompt recall's row
# ---------------------------------------------------------------------------


def test_a_recall_row_carries_the_checkout_and_the_rule(
    tmp_path: Path,
) -> None:
    world = PromptWorld(tmp_path)
    memory = world.write()

    result = world.recall()

    assert result.ids == (memory.id,)
    (row,) = _rows(world, "prompt_recall")
    resolution = world.resolve(world.worktree).resolution
    assert row["rule"] == "rs-v9"
    assert row["checkout"] == world.home.checkout == resolution.checkout
    assert row["membership_rule"] == resolution.rule


def test_a_cross_worktree_record_is_delivered(
    tmp_path: Path,
) -> None:
    """A record written in a linked worktree of the caller's repository is
    the caller's project's (design 2.1), so the brief and the recall
    deliver it."""
    world = PromptWorld(tmp_path)
    linked = _linked_worktree(world.worktree, tmp_path / "foo-side")
    there = Origin(cwd=str(linked), repo=REPO, worktree_root=str(linked))
    side_home = world.resolve(linked).home()
    assert side_home.project == world.home.project
    assert side_home.checkout != world.home.checkout
    memory = world.write(origin=there, home=side_home)

    result = world.recall()

    assert result.ids == (memory.id,)
    (row,) = _rows(world, "prompt_recall")
    assert row["shown_ids"] == [memory.id]


def test_a_worktree_on_a_share_that_is_down_holds_no_prompt_up(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The folder a memory was written in is asked about within the bound of
    every read of a recorded path, never by a stat the hook waits on."""
    world = PromptWorld(tmp_path)
    linked = _linked_worktree(world.worktree, tmp_path / "foo-side")
    there = Origin(cwd=str(linked), repo=REPO, worktree_root=str(linked))
    memory = world.write(origin=there, home=world.resolve(linked).home())
    back = threading.Event()
    real = os.stat

    def stat(path: Any, *args: Any, **kwargs: Any) -> os.stat_result:
        if not isinstance(path, int) and os.fsdecode(path).startswith(str(linked)):
            back.wait(30)
        return real(path, *args, **kwargs)

    monkeypatch.setattr(os, "stat", stat)
    began = time.monotonic()
    try:
        result = world.recall()
        took = time.monotonic() - began
    finally:
        back.set()
    assert result.ids == (memory.id,)
    assert took < 15
