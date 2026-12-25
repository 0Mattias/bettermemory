"""An undone merge gives each side the boundary it had.

A walled project merged into an open one makes that one a boundary, and a
merge takes the sub-projects along. Undone, the open project stayed walled
off and the sub-projects stayed on the other side: hidden from their own
folder, and shown where the boundary was to keep them out."""

from __future__ import annotations

from pathlib import Path

import pytest

from bettermemory import project_file

from .test_worktree_projects import _World


@pytest.fixture
def world(tmp_path: Path, memory_dir: Path) -> _World:
    return _World(tmp_path, memory_dir)


def _layout(world: _World, name: str, *, walled: bool) -> None:
    """A repository with a sub-project in it."""
    path = world.repository(name, world.root / name)
    if walled:
        project_file.write(path, name=name, boundary=True)
    sub = path / "sub"
    sub.mkdir()
    project_file.write(sub, name=f"{name}-sub")
    world.at[f"{name}-sub"] = sub
    world.stand(name)
    world.stand(f"{name}-sub")


def _tenants(world: _World) -> dict[str, tuple[bool, str | None]]:
    return {p.id: (p.boundary, p.tenant) for p in world.model.projects()}


def _merged_and_undone(world: _World, name: str, into: str) -> None:
    source, target = world.stand(name).project, world.stand(into).project
    assert source is not None and target is not None
    world.model.merge(source, target, evidence="declaration: a test")
    model = world.model
    with model._call():
        model._unmerge(source, "a test")


@pytest.mark.parametrize("walled", ["a", "b", "both", "none"])
def test_an_undone_merge_leaves_the_boundaries_as_they_were(
    world: _World, walled: str
) -> None:
    _layout(world, "a", walled=walled in ("a", "both"))
    _layout(world, "b", walled=walled in ("b", "both"))
    world.repository("c", world.root / "c")
    world.stand("c")
    before, shown = _tenants(world), world.shown([])
    _merged_and_undone(world, "a", "b")
    assert _tenants(world) == before
    assert world.shown([]) == shown


def test_a_boundary_that_another_merge_brought_stays(world: _World) -> None:
    for name in ("a", "b"):
        _layout(world, name, walled=True)
    _layout(world, "c", walled=False)
    c = world.stand("c").project
    a, b = world.stand("a").project, world.stand("b").project
    assert a is not None and b is not None and c is not None
    for source in (a, b):
        world.model.merge(source, c, evidence="declaration: a test")
    model = world.model
    for source, walled in ((b, True), (a, False)):
        with model._call():
            model._unmerge(source, "a test")
        assert world.model.project(c).boundary == walled


@pytest.mark.parametrize("walled", ["a", "b", "c", "ac"])
def test_a_chain_of_merges_undone_from_its_start(world: _World, walled: str) -> None:
    """`a` into `b`, `b` into `c`: undoing the first gives `b` its boundary
    back while it is merged on, and `c` with it."""
    for name in "abc":
        _layout(world, name, walled=name in walled)
    before, shown = _tenants(world), world.shown([])
    a, b, c = (world.stand(name).project for name in "abc")
    assert a is not None and b is not None and c is not None
    world.model.merge(a, b, evidence="declaration: a test")
    world.model.merge(b, c, evidence="declaration: a test")
    model = world.model
    for source in (a, b):
        with model._call():
            model._unmerge(source, "a test")
        if source == a:
            assert model.project(c).boundary == (walled != "a")
    assert _tenants(world) == before
    assert world.shown([]) == shown


def test_a_boundary_declared_since_the_merge_stays(world: _World) -> None:
    """`project init --boundary` in the project that the merge had already
    made one says that nothing crosses it; the undo must not open it."""
    _layout(world, "a", walled=True)
    world.repository("b", world.root / "b")
    a, b = world.stand("a").project, world.stand("b").project
    assert a is not None and b is not None
    world.model.merge(a, b, evidence="declaration: a test")
    model = world.model
    with model._call():
        model._bind_file("bmp_" + "B" * 26, b, evidence="declaration: a test")
        model._unmerge(a, "a test")
    assert world.model.project(b).boundary
