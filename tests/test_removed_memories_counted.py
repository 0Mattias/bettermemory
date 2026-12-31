"""A removed memory keeps its home and is not one of its project's memories
any more: no question offers it and `project show` does not count it."""

from __future__ import annotations

import pytest

from .test_membership_cli import Scene, bm, scene
from .test_membership_main_address import _forked, _model
from .test_membership_migrate_apart import World, world
from .test_membership_migration import neutral_git

__all__ = ["neutral_git", "scene", "world"]


def test_removed_memories_are_not_offered(world: World) -> None:
    fork, gone, _question = _forked(world)
    model = _model(world)
    left = str(world.home(gone[0]))
    assert model._record_counts(left) == (3, 0)
    for rid in gone[:2]:
        model._store.tombstone(rid, reason="done with")
    assert _model(world)._record_counts(left) == (1, 0)


def test_project_show_counts_what_is_there(
    scene: Scene, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    app = scene.see(scene.repo("app"))
    scene.write(app)
    scene.store.tombstone(scene.write(app), reason="done with")
    bm(monkeypatch, "project", "show", str(app.project))
    assert "records: 1 memories, 0 episodes" in capsys.readouterr().out
