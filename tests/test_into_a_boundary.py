"""A checkout that comes into a boundary's folder with a project outside it.

Moved there, made there as a linked worktree or joined to a project outside,
its session was read as standing in the boundary: a write there answered
"committed", and nothing the project holds, that write included, was found in
the folder, while every project outside the boundary was shown it."""

from __future__ import annotations

from pathlib import Path

import pytest

from bettermemory import project_file

from .test_worktree_projects import _joined, _World


@pytest.fixture
def world(tmp_path: Path, memory_dir: Path) -> _World:
    world = _World(tmp_path, memory_dir)
    ws = world.root / "ws"
    ws.mkdir()
    project_file.write(ws, name="ws", boundary=True)
    world.at["ws"] = ws
    world.stand("ws")
    world.repository("out", world.root / "out")
    world.stand("out")
    return world


@pytest.mark.parametrize("kind", ["repository", "folder"])
def test_what_moves_into_a_boundary_goes_inside_it(world: _World, kind: str) -> None:
    path = world.root / "app"
    if kind == "repository":
        world.repository("app", path)
        world.worktree("app-tree", path, path / ".wt")
        world.stand("app-tree")
    else:
        path.mkdir()
        project_file.write(path, name="app")
        world.at["app"] = path
    project = world.stand("app").project
    moved = world.root / "ws" / "app"
    path.rename(moved)
    world.at["app"] = moved
    world.at.pop("app-tree", None)

    here = world.stand("app")
    assert here.project == project
    assert "came inside the boundary" in "\n".join(here.lines)
    assert world.stand("app").lines == ()
    # A workspace's repositories read the workspace's memories too, and the
    # workspace none of theirs.
    assert world.shown([]) == {
        "ws": {"ws"},
        "out": {"out"},
        "app": {"app", "ws"},
    }


@pytest.mark.parametrize("how", ["worktree", "joined"])
def test_a_checkout_of_a_project_outside_says_what_is_not_found(
    world: _World, how: str
) -> None:
    """The boundary holds (D17), and a line says what it hides here; the
    command the line names brings what was saved here inside."""
    at = world.root / "ws" / "in"
    if how == "worktree":
        world.worktree("in", world.at["out"], at)
    else:
        world.repository("in", at)
        world.stand("in")
        _joined(world, "in", "out")
    for _ in range(2):
        said = "\n".join(world.stand("in").lines)
        assert "is not found here" in said and "bettermemory project new" in said
    shown = world.shown([])
    assert shown == {"ws": {"ws"}, "out": {"out", "in"}, "in": {"ws"}}
    world.split("in")
    assert "came inside the boundary" in "\n".join(world.stand("in").lines)
    assert world.shown([]) == {"ws": {"ws"}, "out": {"out"}, "in": {"in", "ws"}}


def test_a_repository_moved_out_of_a_boundary_stays_in_it(world: _World) -> None:
    app = world.repository("app", world.root / "ws" / "app")
    world.stand("app")
    app.rename(world.root / "app")
    world.at["app"] = world.root / "app"
    assert world.shown([]) == {"ws": {"ws"}, "out": {"out"}, "app": {"app"}}
