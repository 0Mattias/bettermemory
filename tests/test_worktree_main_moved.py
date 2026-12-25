"""A linked worktree whose repository was moved or renamed.

Its ``.git`` file names a git directory that is gone: git dies there until
``git worktree repair``. Read as a folder outside any repository, what a
session saved there was global, found in every project, also where the
repository is behind a boundary."""

from __future__ import annotations

import os
from pathlib import Path

import pytest

from bettermemory import location, project_file
from bettermemory.location import capture, resolve_caller

from .test_membership_security import _git
from .test_worktree_projects import _World


@pytest.fixture
def world(tmp_path: Path, memory_dir: Path) -> _World:
    return _World(tmp_path, memory_dir)


@pytest.mark.parametrize("walled", [False, True])
def test_what_is_saved_in_a_worktree_whose_repository_moved_is_not_global(
    world: _World, walled: bool
) -> None:
    app = world.repository("app", world.root / "app")
    if walled:
        project_file.write(app, name="app", boundary=True)
    other = world.repository("other", world.root / "other")
    project = world.stand("app").project
    tree = world.worktree("tree", app, world.root / "tree")
    assert world.stand("tree").project == project

    moved = world.root / "renamed"
    app.rename(moved)
    world.at["app"] = moved
    (tree / "sub").mkdir()
    world.at["sub"] = tree / "sub"
    for name in ("tree", "sub"):
        here = world.stand(name)
        assert here.project is None
        assert "git worktree repair" in "\n".join(here.lines)
    location.forget()
    caller = resolve_caller(world.store, world.config, str(tree), session="s1")
    record = world.store.write(
        content="A plan.", scopes=["tools"], origin=None, home=caller.home()
    ).id
    assert world.model.homes([record])[record].project != "global"
    assert world.stand("other").project != project and other.is_dir()

    _git(moved, "worktree", "repair", str(tree))
    location.forget()
    resolve_caller(world.store, world.config, str(tree), session="s1")
    assert world.stand("tree").project == project
    assert world.model.homes([record])[record].project == project


@pytest.mark.skipif(
    os.name == "nt" or os.geteuid() == 0, reason="needs a folder nobody may read"
)
def test_a_worktree_whose_repository_cannot_be_read_is_not_outside(
    world: _World,
) -> None:
    mount = world.root / "mount"
    mount.mkdir()
    app = world.repository("app", mount / "app")
    tree = world.worktree("tree", app, world.root / "tree")
    mount.chmod(0)
    try:
        here = capture(str(tree), write_token=False)
    finally:
        mount.chmod(0o755)
    assert here.state == location.INDETERMINATE
    assert "cannot be read" in str(here.detail)


def test_a_git_file_naming_a_repository_that_is_there_is_read_as_before(
    world: _World,
) -> None:
    app = world.repository("app", world.root / "app")
    plant = world.root / "plant"
    plant.mkdir()
    (plant / ".git").write_text(f"gitdir: {app / '.git'}\n", encoding="utf-8")
    assert capture(str(plant), write_token=False).state == location.OUTSIDE
    (plant / ".git").write_text("no git file\n", encoding="utf-8")
    assert capture(str(plant), write_token=False).state == location.OUTSIDE


def test_a_worktree_inside_the_repository_that_moved_is_in_that_repository(
    world: _World,
) -> None:
    app = world.repository("app", world.root / "app")
    project = world.stand("app").project
    world.worktree("tree", app, app / ".claude" / "worktrees" / "tree")
    moved = world.root / "renamed"
    app.rename(moved)
    world.at["tree"] = moved / ".claude" / "worktrees" / "tree"
    assert world.stand("tree").project == project
