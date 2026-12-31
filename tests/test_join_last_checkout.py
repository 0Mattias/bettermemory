"""`project join` in the last folder a project has.

What was written in its removed worktrees, in a deleted clone or in the one
that stood at its path before stayed in the project it left, which had no
folder any more: no session found it, though the command says that what was
written there goes along."""

from __future__ import annotations

import shutil
import sys
from pathlib import Path

import pytest

from bettermemory._printable import quoted
from bettermemory.cli import main

from .test_membership_security import _git
from .test_worktree_projects import _World, _cloned_in_place, _joined, _saved


@pytest.fixture
def world(tmp_path: Path, memory_dir: Path) -> _World:
    world = _World(tmp_path, memory_dir)
    world.repository("other", world.root / "other")
    world.stand("other")
    world.repository("app", world.root / "app")
    world.stand("app")
    return world


def _deleted(folder: Path) -> None:
    """Windows removes no read-only file, and git writes its objects so."""
    for path in folder.rglob("*"):
        if path.is_file():
            path.chmod(0o600)
    shutil.rmtree(folder)


def _home(world: _World, record: str) -> str | None:
    model = world.model
    return model.canonical(model.homes([record])[record].project)


@pytest.mark.parametrize("gone", ["worktree", "clone", "cloned again"])
def test_what_was_written_in_a_folder_that_is_gone_goes_along(
    world: _World, gone: str
) -> None:
    app = world.at["app"]
    url = "https://e.invalid/a/app.git"
    _git(app, "remote", "add", "origin", url)
    world.stand("app")
    if gone == "worktree":
        world.worktree("old", app, app / ".wt")
        record = _saved(world, "old")
        _git(app, "worktree", "remove", "--force", str(app / ".wt"))
    elif gone == "clone":
        old = world.clone("old", app)
        _git(old, "remote", "set-url", "origin", url)
        record = _saved(world, "old")
        _deleted(old)
    else:
        record = _saved(world, "app")
        aside = world.root / "aside"
        app.rename(aside)
        _cloned_in_place(world, app, aside, url)
        _deleted(aside)
    here = world.stand("app").project
    assert _home(world, record) == here
    _joined(world, "app", "other")
    there = world.stand("app").project
    assert there == world.stand("other").project != here
    assert _home(world, record) == there


def test_a_worktree_that_is_there_stays(world: _World) -> None:
    app = world.at["app"]
    world.worktree("tree", app, app / ".wt")
    record = _saved(world, "tree")
    here = world.stand("tree").project
    _joined(world, "app", "other")
    assert world.stand("tree").project == here == _home(world, record)
    assert world.stand("app").project == world.stand("other").project != here


@pytest.mark.parametrize("gone", [False, True])
def test_the_command_says_what_becomes_of_a_worktree(
    world: _World,
    memory_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    gone: bool,
) -> None:
    app, tree = world.at["app"], world.at["app"] / ".wt"
    world.worktree("tree", app, tree)
    world.stand("tree")
    if gone:
        _git(app, "worktree", "remove", "--force", str(tree))
    other = str(world.stand("other").project)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(memory_dir))
    monkeypatch.chdir(app)
    monkeypatch.setattr(sys, "argv", ["bettermemory", "project", "join", other])
    capsys.readouterr()
    main()
    said = capsys.readouterr().out
    assert ("in the project's folders that are gone: " in said) == gone
    assert ("its worktrees stay in " in said) == (not gone)
    assert said.count(quoted(str(tree))) == 1
