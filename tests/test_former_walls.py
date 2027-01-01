"""A store and a project file from a release candidate that could wall a
project off with ``boundary = true``.

Nothing reads the word any more. The project it was said of is one like any
other: its file still names it, its memories stay its own, and the rows the
release candidate signed still verify."""

from __future__ import annotations

from pathlib import Path

import pytest

from bettermemory import location, project_file
from bettermemory.location import resolve_caller
from bettermemory.membership import SEARCH_AUTO_SCOPE, SEARCH_UNSCOPED, admitted
from bettermemory.store import Store

from .test_worktree_projects import _World


@pytest.fixture
def world(tmp_path: Path, memory_dir: Path) -> _World:
    return _World(tmp_path, memory_dir)


def _walled(world: _World) -> dict[str, str]:
    """A walled folder with a repository in it, a second clone of that one
    outside, which the wall had kept apart, and an unrelated repository: the
    project of each folder, in rows as the release candidate wrote them."""
    ws = world.root / "ws"
    ws.mkdir()
    written = project_file.write(ws, name="ws")
    with written.path.open("a", encoding="utf-8") as file:
        file.write("boundary = true\n")
    app = world.repository("app", ws / "app")
    world.clone("loose", app)
    world.repository("other", world.root / "other")
    world.at["ws"] = ws
    for name in world.at:
        world.stand(name)
    world.split("loose")
    projects = {name: str(world.stand(name).project) for name in world.at}
    for name in ("ws", "app"):
        (row,) = world.store.membership_rows("projects", where={"id": projects[name]})
        walled = {"tenant": projects["ws"], "boundary": int(name == "ws")}
        world.store.put_membership("project", dict(row) | walled)
    return projects


def _saved(world: _World) -> dict[str, str]:
    saved = {}
    for name, path in world.at.items():
        location.forget()
        home = resolve_caller(world.store, world.config, str(path)).home()
        saved[name] = world.store.write(
            content=f"Saved in {name}.", scopes=["tools"], origin=None, home=home
        ).id
    return saved


def _reached(world: _World, saved: dict[str, str], surface: str) -> dict[str, set[str]]:
    homes = world.model.homes(list(saved.values()))
    return {
        name: {
            other
            for other, record in saved.items()
            if admitted(surface, homes[record], world.stand(name))
        }
        for name in world.at
    }


def test_a_store_with_walls_opens_with_every_memory_where_it_was(
    world: _World,
) -> None:
    projects = _walled(world)
    saved = _saved(world)
    directory = world.store.path.parent
    world.store.close()
    world.store = Store(directory)
    assert {n: world.stand(n).project for n in world.at} == projects
    assert not any(world.stand(n).lines for n in world.at)
    assert world.model.pending() == []
    assert _reached(world, saved, SEARCH_AUTO_SCOPE) == {
        "app": {"app", "ws"},
        "ws": {"ws"},
        "loose": {"loose"},
        "other": {"other"},
    }
    # Asked for every project, a search has them like any other's.
    assert _reached(world, saved, SEARCH_UNSCOPED)["other"] == set(saved)
    assert world.store.log_verify()["status"] == "ok"


def test_a_walled_project_can_be_merged_and_taken_out_again(world: _World) -> None:
    projects = _walled(world)
    model = world.model
    model.merge(projects["app"], projects["other"], evidence="a test")
    assert world.stand("app").project == projects["other"]
    with model._call():
        model._unmerge(projects["app"], "a test")
    assert {n: world.stand(n).project for n in world.at} == projects
    assert world.store.log_verify()["status"] == "ok"


def test_a_new_clone_binds_to_the_project_its_file_names(world: _World) -> None:
    app = world.repository("app", world.root / "app")
    file = project_file.write(app, name="app").path
    project = world.stand("app").project
    file.write_text(file.read_text() + "boundary = true\n")
    assert world.stand("app").project == project
    world.clone("again", app)
    (world.at["again"] / file.name).write_bytes(file.read_bytes())
    assert world.stand("again").project == project
