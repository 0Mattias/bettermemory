"""An export and an import across a boundary (D17), and of a project that
shows what another one shows: a repository in a walled workspace has no
parent that says so, and a fork or a split-off project can show the commits
and the remote of the one it left, so the document says both (``wall``,
``split``). A boundary there is not taken for a project here that is none,
nor the other way round, without the owner's word. What a
project shows changes with every commit, so the document also says what the
store's every export knows it by (``tags``)."""

from __future__ import annotations

import json
import shutil
from pathlib import Path
from typing import Any

import pytest

from bettermemory import project_file
from bettermemory.membership import (
    IMPORT,
    SEARCH_UNSCOPED,
    SESSION_BRIEF,
    Declaration,
    Proposal,
    Resolution,
    admitted,
    portable_export,
)

from .test_membership_cli import Repo, Scene, bm, file_ref, scene
from .test_membership_portable import (
    URL1,
    URL4,
    Side,
    clone_of,
    make_repo,
    put_record,
    teammate,
)

__all__ = ["scene", "teammate"]


def _workspace(path: Path, *, like: Path | None = None, boundary: bool = True) -> Path:
    """A folder with a project file, or with the file of `like`."""
    path.mkdir(parents=True)
    if like is None:
        project_file.write(path, name=path.name, boundary=boundary)
    else:
        shutil.copy(like / project_file.PROJECT_FILE_NAME, path)
    return path


def _see(side: Scene | Side, repo: Repo, *around: Path) -> Resolution:
    """What `side` makes of a session in `repo`, in the folders `around`."""
    files = tuple(ref for one in around if (ref := file_ref(one)) is not None)
    return side.model.resolve(repo.location(side.machine, files=files))


def _split_off(side: Scene | Side, repo: Repo, name: str) -> str:
    res = _see(side, repo)
    made = side.model.declare(
        Declaration(action="new", principal="os:me", checkout=res.checkout, name=name)
    )
    assert made.project is not None
    return made.project


def _answer(side: Scene | Side, asked: Proposal, action: str) -> None:
    side.model.declare(
        Declaration(
            action,
            "os:me",
            checkout=asked.checkout,
            proposal=asked.id,
            target=asked.candidates[0] if action == "join" else None,
        )
    )


def _imported(
    scene: Scene, monkeypatch: pytest.MonkeyPatch, doc: dict[str, Any]
) -> None:
    file = scene.root / "theirs.json"
    file.write_text(json.dumps(doc), encoding="utf-8")
    bm(monkeypatch, "membership", "import", str(file))


def _reaches(scene: Scene, record: str, at: Resolution) -> tuple[bool, bool]:
    """Does the record reach a session at `at`: its brief, an unscoped search?"""
    home = scene.model.home(record)
    assert home is not None
    return admitted(SESSION_BRIEF, home, at), admitted(SEARCH_UNSCOPED, home, at)


def test_a_memory_of_a_walled_repository_stays_behind_its_wall(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    there = _workspace(scene.root / "a" / "work")
    here = _workspace(scene.root / "b" / "work", like=there)
    theirs = make_repo(there / "kettle", remote=URL1)
    record = put_record(teammate.store, None, _see(teammate, theirs, there).home)
    mine = _see(scene, clone_of(theirs, here / "kettle", remote=URL1), here)
    other = scene.see(scene.repo("unrelated", remote=URL4))
    put_record(scene.store, record, None)
    doc = portable_export(teammate.store)
    walled = next(p for p in doc["projects"] if p["name"] == "kettle")
    assert (walled["parent"], walled["wall"], walled["split"]) == (None, 0, False)
    assert doc["projects"][0]["boundary"] and doc["projects"][0]["wall"] is None

    _imported(scene, monkeypatch, doc)

    home = scene.model.home(record)
    assert home is not None
    assert (home.project, home.rule) == (mine.project, "import:H+R")
    assert _reaches(scene, record, mine) == (True, True)
    assert _reaches(scene, record, other) == (False, False)


def test_a_walled_repository_no_checkout_here_shows_waits_behind_its_wall(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The same clone outside the workspace is not the one in it, whichever
    of them the other store sends."""
    there = _workspace(scene.root / "a" / "work")
    theirs = make_repo(there / "kettle", remote=URL1)
    walled = put_record(teammate.store, None, _see(teammate, theirs, there).home)
    loose = clone_of(theirs, scene.root / "a" / "kettle", remote=URL1)
    open_ = put_record(teammate.store, None, _see(teammate, loose).home)
    other = scene.see(scene.repo("unrelated", remote=URL4))
    for record in (walled, open_):
        put_record(scene.store, record, None)
    doc = portable_export(teammate.store)

    _imported(scene, monkeypatch, doc)

    assert _home(scene, walled) != _home(scene, open_)
    assert _reaches(scene, walled, other) == (False, False)
    outside = _see(scene, clone_of(theirs, scene.root / "b" / "kettle", remote=URL1))
    assert _reaches(scene, walled, outside) == (False, False)
    assert _reaches(scene, open_, outside) == (True, True)
    here = _workspace(scene.root / "b" / "work", like=there)
    inside = _see(scene, clone_of(theirs, here / "kettle", remote=URL1), here)
    assert _reaches(scene, walled, inside) == (True, True)
    assert _reaches(scene, open_, inside) == (False, False)
    # A later import finds the two it made.
    more = put_record(teammate.store, None, _see(teammate, theirs, there).home)
    put_record(scene.store, more, None)
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _reaches(scene, more, inside) == (True, True)


def test_a_wall_that_is_none_here_asks(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    there = _workspace(scene.root / "a" / "work")
    here = _workspace(scene.root / "b" / "work", like=there)
    file = here / project_file.PROJECT_FILE_NAME
    file.write_text(file.read_text().replace("boundary = true", "boundary = false"))
    theirs = make_repo(there / "kettle", remote=URL1)
    record = put_record(teammate.store, None, _see(teammate, theirs, there).home)
    repo = clone_of(theirs, here / "kettle", remote=URL1)
    mine = _see(scene, repo, here)
    folder = scene.see(here)
    put_record(scene.store, record, None)

    _imported(scene, monkeypatch, portable_export(teammate.store))

    # The memory waits behind the wall, and the owner is asked in the folder.
    assert _home(scene, record) != mine.project
    other = scene.see(scene.repo("unrelated", remote=URL4))
    assert _reaches(scene, record, mine) == (False, False)
    assert _reaches(scene, record, other) == (False, False)
    asked = [pr for pr in scene.model.pending() if pr.kind == IMPORT]
    assert [pr.checkout for pr in asked] == [folder.checkout]
    _answer(scene, asked[0], "join")
    mine = _see(scene, repo, here)
    assert _reaches(scene, record, mine)[1] is True
    assert _reaches(scene, record, other) == (False, False)


def test_a_split_off_project_is_not_taken_for_the_one_it_left(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    left = put_record(teammate.store, None, teammate.see(first).home)
    fork = clone_of(first, scene.root / "a" / "fork", remote=URL1)
    _split_off(teammate, fork, "kettle")
    split = put_record(teammate.store, None, teammate.see(fork).home)
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    for record in (left, split):
        put_record(scene.store, record, None)
    doc = portable_export(teammate.store)
    assert [p["split"] for p in doc["projects"]] == [True, True]

    _imported(scene, monkeypatch, doc)

    # The clone here can be of either, so the owner says which.
    for record in (left, split):
        home = scene.model.home(record)
        assert home is not None and home.project != mine.project
        assert home.rule == "import:ask:import_one_witness"
        assert _reaches(scene, record, mine)[0] is False
    asked = scene.model.pending()
    assert len(asked) == 2
    kettle = next(
        pr for pr in asked if pr.evidence["imported_project"] == _home(scene, left)
    )
    _answer(scene, kettle, "join")
    assert _home(scene, left) == mine.project != _home(scene, split)


def test_a_fork_that_was_told_apart_by_an_answer_is_too(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The usual fork: a remote of its own, asked about for its commits and
    answered, and the remote of the first added after that."""
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    teammate.see(first)
    fork = clone_of(first, scene.root / "a" / "fork", remote=URL4)
    teammate.see(fork)
    _answer(teammate, teammate.model.pending()[0], "new")
    fork.remotes = {URL1, URL4}
    record = _sent(scene, teammate, teammate.see(fork))
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, record) != mine.project
    assert _reaches(scene, record, mine)[0] is False
    assert [pr.checkout for pr in scene.model.pending()] == [mine.checkout]


def test_a_clone_of_a_fork_is_not_taken_for_what_it_was_forked_from(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    _sent(scene, teammate, teammate.see(first))
    fork = clone_of(first, scene.root / "a" / "fork", remote=URL1)
    fork.remotes = {URL1, URL4}
    _split_off(teammate, fork, "fork")
    fork.commit()
    record = _sent(scene, teammate, teammate.see(fork))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    twin = clone_of(fork, scene.root / "b" / "fork", remote=URL1)
    twin.remotes = {URL1, URL4}
    scene.see(twin)
    asked = scene.model.pending()
    assert len(asked) == 1 and _home(scene, record) in asked[0].candidates


def test_two_that_show_the_same_stay_two_where_neither_was_seen(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    left = put_record(teammate.store, None, teammate.see(first).home)
    fork = clone_of(first, scene.root / "a" / "fork", remote=URL1)
    _split_off(teammate, fork, "kettle")
    split = put_record(teammate.store, None, teammate.see(fork).home)
    for record in (left, split):
        put_record(scene.store, record, None)
    for _ in range(2):
        _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, left) != _home(scene, split)
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    for record in (left, split):
        assert _reaches(scene, record, mine)[0] is False
    asked = scene.model.pending()
    assert [pr.checkout for pr in asked] == [mine.checkout]
    assert set(asked[0].candidates) == {_home(scene, left), _home(scene, split)}


def _sent(scene: Scene, teammate: Side, at: Resolution) -> str:
    """A record the teammate writes at `at`, which is here with no home."""
    record = put_record(teammate.store, None, at.home)
    put_record(scene.store, record, None)
    return record


def _home(scene: Scene, record: str) -> str:
    home = scene.model.home(record)
    assert home is not None
    return home.project


def test_a_split_off_project_is_known_again_after_a_commit(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """What it shows changes with every commit: it is asked about once, and
    the owner's answer stands."""
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    teammate.see(first)
    fork = clone_of(first, scene.root / "a" / "fork", remote=URL1)
    _split_off(teammate, fork, "fork")
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    homes = []
    for _ in range(3):
        fork.commit()
        record = _sent(scene, teammate, teammate.see(fork))
        _imported(scene, monkeypatch, portable_export(teammate.store))
        homes.append(_home(scene, record))
        assert len(scene.model.pending()) == 1
    assert len(set(homes)) == 1 and mine.project not in homes
    asked = scene.model.pending()[0]
    scene.model.declare(
        Declaration(
            "join",
            "os:me",
            checkout=asked.checkout,
            proposal=asked.id,
            target=mine.project,
        )
    )
    fork.commit()
    record = _sent(scene, teammate, teammate.see(fork))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, record) == mine.project
    assert scene.model.pending() == []


def test_two_walls_that_are_none_here_keep_two_projects(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    kettle = make_repo(scene.root / "a" / "kettle", remote=URL1)
    records = [_sent(scene, teammate, teammate.see(kettle))]
    for name in ("acme", "beta"):
        there = _workspace(scene.root / "a" / name)
        here = _workspace(scene.root / "b" / name, like=there)
        file = here / project_file.PROJECT_FILE_NAME
        file.write_text(file.read_text().replace("boundary = true", ""))
        scene.see(here)
        twin = clone_of(kettle, there / "kettle", remote=URL1)
        records.append(_sent(scene, teammate, _see(teammate, twin, there)))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert len({_home(scene, record) for record in records}) == 3


def test_a_project_split_off_here_is_still_found_by_what_only_it_shows(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A template's clone with a remote of its own, `project new` answered."""
    template = make_repo(scene.root / "b" / "template", remote=URL1)
    scene.see(template)
    app = clone_of(template, scene.root / "b" / "app", remote=URL1)
    scene.see(app)
    app.remotes = {URL4}
    mine = _split_off(scene, app, "app")
    app.commit()
    assert scene.see(app).project == mine
    theirs = clone_of(app, scene.root / "a" / "app", remote=URL4)
    record = _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, record) == mine
    # And nothing says there that the split-off one is another than it shows.
    doc = portable_export(scene.store)
    assert [p["split"] for p in doc["projects"]] == [False, False]


def test_an_answer_stands_where_the_project_came_behind_a_wall(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    theirs = make_repo(scene.root / "a" / "kettle")
    here = _workspace(scene.root / "b" / "work", boundary=False)
    repo = clone_of(theirs, here / "kettle")
    mine = _see(scene, repo, here)
    _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    asked = scene.model.pending()[0]
    scene.model.declare(
        Declaration(
            "join",
            "os:me",
            checkout=asked.checkout,
            proposal=asked.id,
            target=mine.project,
        )
    )
    file = here / project_file.PROJECT_FILE_NAME
    file.write_text(file.read_text() + "\nboundary = true\n")
    assert scene.see(here).project
    assert _see(scene, repo, here).tenant is not None
    theirs.commit()
    record = _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, record) == mine.project


def test_a_repository_that_comes_behind_a_wall_there_does_so_here(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The wall is the later of the two there, and still told before."""
    there = scene.root / "a" / "work"
    theirs = make_repo(there / "kettle", remote=URL1)
    _sent(scene, teammate, teammate.see(theirs))
    other = scene.see(scene.repo("unrelated", remote=URL4))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    project_file.write(there, name="work", boundary=True)
    teammate.see(Repo(there, theirs.history))
    record = _sent(scene, teammate, _see(teammate, theirs, there))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _reaches(scene, record, other) == (False, False)


def test_a_repository_with_no_commit_yet_shows_its_first_one_later(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    theirs = make_repo(scene.root / "a" / "new", commits=0)
    before = _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    theirs.commit()
    theirs.remotes = {URL1}
    after = _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, before) == _home(scene, after)
    mine = scene.see(clone_of(theirs, scene.root / "b" / "new", remote=URL1))
    assert mine.project == _home(scene, after)


def test_a_merged_project_is_still_known_by_what_it_was(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    old = teammate.see(make_repo(scene.root / "a" / "old", remote=URL1))
    new = teammate.see(make_repo(scene.root / "a" / "new", remote=URL4))
    first = _sent(scene, teammate, old)
    _imported(scene, monkeypatch, portable_export(teammate.store, [first]))
    assert old.project is not None and new.project is not None
    teammate.model.merge(old.project, new.project, evidence="test")
    second = _sent(scene, teammate, new)
    doc = portable_export(teammate.store)
    assert [len(p["tags"]) for p in doc["projects"]] == [2]
    _imported(scene, monkeypatch, doc)
    assert _home(scene, first) == _home(scene, second)


def test_what_was_merged_into_a_project_does_not_decide_for_it(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The fork was kept apart here and is one with the other there again:
    the clone here is still the clone of that one."""
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    kettle = teammate.see(first).project
    fork = clone_of(first, scene.root / "a" / "fork", remote=URL1)
    split = _split_off(teammate, fork, "fork")
    _sent(scene, teammate, teammate.see(fork))
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert kettle is not None
    teammate.model.merge(split, kettle, evidence="test")
    record = _sent(scene, teammate, teammate.see(first))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, record) == mine.project


def test_a_repository_that_is_a_boundary_is_not_a_clone_that_is_none(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    theirs = make_repo(scene.root / "a" / "kettle", remote=URL1)
    loose = clone_of(theirs, scene.root / "a" / "loose", remote=URL1)
    project_file.write(theirs.path, name="kettle", boundary=True)
    walled = _sent(scene, teammate, teammate.see(theirs))
    open_ = _sent(scene, teammate, teammate.see(loose))
    mine = scene.see(clone_of(theirs, scene.root / "b" / "kettle", remote=URL1))
    other = scene.see(scene.repo("unrelated", remote=URL4))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _reaches(scene, walled, other) == (False, False)
    assert [pr.checkout for pr in scene.model.pending()] == [mine.checkout]
    assert _home(scene, open_) == mine.project


def test_a_clone_that_is_a_boundary_here_is_asked_about(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """What was written outside goes behind no wall by itself."""
    theirs = make_repo(scene.root / "a" / "kettle", remote=URL1)
    record = _sent(scene, teammate, teammate.see(theirs))
    repo = clone_of(theirs, scene.root / "b" / "kettle", remote=URL1)
    project_file.write(repo.path, name="kettle", boundary=True)
    mine = scene.see(repo)
    other = scene.see(scene.repo("unrelated", remote=URL4))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _reaches(scene, record, mine) == (False, False)
    assert _reaches(scene, record, other)[1] is True
    assert [pr.checkout for pr in scene.model.pending()] == [mine.checkout]


@pytest.mark.parametrize("answer", [None, "new"])
def test_the_file_of_a_boundary_that_comes_later_is_the_clones(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch, answer: str | None
) -> None:
    """The import leaves the id in it to the clone here, which the file makes
    a boundary; what comes after it did is in the clone, unless the owner said
    that the two are not one."""
    theirs = make_repo(scene.root / "a" / "kettle", remote=URL1)
    repo = clone_of(theirs, scene.root / "b" / "kettle", remote=URL1)
    own = put_record(scene.store, None, scene.see(repo).home)
    other = scene.see(scene.repo("unrelated", remote=URL4))
    project_file.write(theirs.path, name="kettle", boundary=True)
    _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    asked = scene.model.pending()
    assert len(asked) == 1
    if answer is not None:
        _answer(scene, asked[0], answer)
    shutil.copy(theirs.path / project_file.PROJECT_FILE_NAME, repo.path)
    mine = scene.see(repo)
    assert _reaches(scene, own, mine) == (True, True)
    assert _reaches(scene, own, other) == (False, False)
    record = _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert (_home(scene, record) == mine.project) is (answer is None)
    assert _reaches(scene, record, other) == (False, False)


def test_what_is_here_goes_behind_a_wall_that_an_import_brought(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The folder's file comes after the import: the repositories that were
    used in it before go inside, seen again or not, and no other does."""
    there = _workspace(scene.root / "a" / "work")
    theirs = make_repo(there / "kettle", remote=URL1)
    here = scene.root / "b" / "work"
    repo = clone_of(theirs, here / "kettle", remote=URL1)
    beside = make_repo(here / "beside")
    own = put_record(scene.store, None, scene.see(repo).home)
    second = put_record(scene.store, None, scene.see(beside).home)
    outside = scene.repo("unrelated", remote=URL4)
    apart = put_record(scene.store, None, scene.see(outside).home)
    record = _sent(scene, teammate, _see(teammate, theirs, there))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    shutil.copy(there / project_file.PROJECT_FILE_NAME, here)
    for _ in range(2):
        mine = _see(scene, repo, here)
        other = scene.see(outside)
        assert _reaches(scene, own, mine) == (True, True)
        assert _reaches(scene, record, mine)[1] is True
        for one in (own, second, record):
            assert _reaches(scene, one, other) == (False, False)
        assert _reaches(scene, apart, other) == (True, True)
    # The folder is the one the import told of, with no question.
    assert scene.see(here).project == _see(scene, repo, here).tenant
    assert scene.model.pending() == []
    assert _reaches(scene, second, _see(scene, beside, here)) == (True, True)


@pytest.mark.parametrize("seen", [True, False])
def test_what_is_here_goes_inside_when_the_owner_says_it_is_that_wall(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch, seen: bool
) -> None:
    """Answered before the folder's file says so, or after."""
    there = _workspace(scene.root / "a" / "work")
    here = _workspace(scene.root / "b" / "work", like=there)
    file = here / project_file.PROJECT_FILE_NAME
    file.write_text(file.read_text().replace("boundary = true", "boundary = false"))
    theirs = make_repo(there / "kettle", remote=URL1)
    repo = clone_of(theirs, here / "kettle", remote=URL1)
    beside = make_repo(here / "beside")
    own = [
        put_record(scene.store, None, _see(scene, r, here).home) for r in (repo, beside)
    ]
    scene.see(here)
    outside = scene.repo("unrelated", remote=URL4)
    apart = put_record(scene.store, None, scene.see(outside).home)
    record = _sent(scene, teammate, _see(teammate, theirs, there))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    if seen:
        shutil.copy(there / project_file.PROJECT_FILE_NAME, here)
        _see(scene, repo, here)
    (asked,) = scene.model.pending()
    _answer(scene, asked, "join")
    if not seen:
        shutil.copy(there / project_file.PROJECT_FILE_NAME, here)
    for one, r in zip(own, (repo, beside), strict=True):
        assert _reaches(scene, one, _see(scene, r, here)) == (True, True)
    assert _reaches(scene, record, _see(scene, repo, here))[1] is True
    other = scene.see(outside)
    for one in (*own, record):
        assert _reaches(scene, one, other) == (False, False)
    assert _reaches(scene, apart, other) == (True, True)


def test_what_waits_behind_a_wall_is_made_once(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Also where the folder's file comes and nobody answers yet."""
    there = _workspace(scene.root / "a" / "work")
    here = _workspace(scene.root / "b" / "work", like=there)
    file = here / project_file.PROJECT_FILE_NAME
    file.write_text(file.read_text().replace("boundary = true", "boundary = false"))
    theirs = make_repo(there / "kettle", remote=URL1)
    scene.see(here)
    repo = make_repo(here / "mine")
    records = []
    for at in range(3):
        records.append(_sent(scene, teammate, _see(teammate, theirs, there)))
        _imported(scene, monkeypatch, portable_export(teammate.store))
        if at == 0:
            shutil.copy(there / project_file.PROJECT_FILE_NAME, here)
            _see(scene, repo, here)
        if at == 1:
            (asked,) = scene.model.pending()
            _answer(scene, asked, "join")
    assert len({_home(scene, record) for record in records}) == 1
    mine = _see(scene, repo, here)
    for record in records:
        assert _reaches(scene, record, mine) == (False, True)


def test_a_nested_repository_goes_behind_the_wall_of_the_one_around_it(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The first session after the file comes is in the nested one."""
    theirs = make_repo(scene.root / "a" / "mono", remote=URL1)
    repo = clone_of(theirs, scene.root / "b" / "mono", remote=URL1)
    inner = make_repo(repo.path / "vendor" / "inner")
    scene.see(repo)
    own = put_record(scene.store, None, scene.see(inner).home)
    project_file.write(theirs.path, name="mono", boundary=True)
    _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    (asked,) = scene.model.pending()
    _answer(scene, asked, "join")
    shutil.copy(theirs.path / project_file.PROJECT_FILE_NAME, repo.path)
    assert _reaches(scene, own, _see(scene, inner, repo.path)) == (True, True)
    assert _reaches(scene, own, scene.see(repo))[1] is True
    assert scene.model.pending() == []


def test_a_boundary_in_another_is_found_where_its_file_came(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The inner one was made behind the outer, where nobody is asked."""
    there = _workspace(scene.root / "a" / "work")
    client = _workspace(there / "client")
    theirs = make_repo(client / "deep", remote=URL1)
    here = scene.root / "b" / "work"
    repo = clone_of(theirs, here / "client" / "deep", remote=URL1)
    for one, like in ((here, there), (here / "client", client)):
        text = (like / project_file.PROJECT_FILE_NAME).read_text()
        file = one / project_file.PROJECT_FILE_NAME
        file.write_text(text.replace("boundary = true", "boundary = false"))
    _see(scene, repo, here / "client", here)
    scene.see(here)
    _sent(scene, teammate, _see(teammate, theirs, client, there))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    (asked,) = scene.model.pending()
    _answer(scene, asked, "join")
    for one, like in ((here, there), (here / "client", client)):
        shutil.copy(like / project_file.PROJECT_FILE_NAME, one)
    mine = _see(scene, repo, here / "client", here)
    record = _sent(scene, teammate, _see(teammate, theirs, client, there))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _reaches(scene, record, mine) == (True, True)


def test_a_boundary_is_not_another_that_shows_the_same(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    theirs = make_repo(scene.root / "a" / "acme", remote=URL1)
    project_file.write(theirs.path, name="acme", boundary=True)
    record = _sent(scene, teammate, teammate.see(theirs))
    beta = clone_of(theirs, scene.root / "b" / "beta", remote=URL1)
    project_file.write(beta.path, name="beta", boundary=True)
    mine = scene.see(beta)
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _home(scene, record) != mine.project
    assert _reaches(scene, record, mine) == (False, False)
    assert [pr.checkout for pr in scene.model.pending()] == [mine.checkout]


@pytest.mark.parametrize("commits", [0, 1])
def test_a_repository_that_becomes_a_boundary_there_is_one_here(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch, commits: int
) -> None:
    """What was written before stays where it was, outside."""
    theirs = make_repo(scene.root / "a" / "kettle", commits=commits)
    other = scene.see(scene.repo("unrelated", remote=URL4))
    before = _sent(scene, teammate, teammate.see(theirs))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    theirs.commit()
    project_file.write(theirs.path, name="kettle", boundary=True)
    homes = []
    for _ in range(2):
        record = _sent(scene, teammate, teammate.see(theirs))
        _imported(scene, monkeypatch, portable_export(teammate.store))
        assert _reaches(scene, record, other) == (False, False)
        homes.append(_home(scene, record))
    assert homes[0] == homes[1] != _home(scene, before)


def test_what_was_merged_into_a_boundary_does_not_decide_for_it(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    lib = make_repo(scene.root / "a" / "lib")
    old = teammate.see(lib).project
    _sent(scene, teammate, teammate.see(lib))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    secret = make_repo(scene.root / "a" / "secret", remote=URL1)
    project_file.write(secret.path, name="secret", boundary=True)
    new = teammate.see(secret).project
    assert old is not None and new is not None
    teammate.model.merge(old, new, evidence="test")
    record = _sent(scene, teammate, teammate.see(secret))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    other = scene.see(scene.repo("unrelated", remote=URL4))
    assert _reaches(scene, record, other) == (False, False)


def test_a_folder_that_becomes_a_boundary_there_leaves_what_is_here(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The copy of the folder here says for itself that it is none."""
    there = _workspace(scene.root / "a" / "work", boundary=False)
    folder = Repo(there, make_repo(scene.root / "a" / "any").history)
    _sent(scene, teammate, teammate.see(folder))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    here = _workspace(scene.root / "b" / "work", like=there)
    repo = make_repo(here / "mine", remote=URL1)
    own = put_record(scene.store, None, _see(scene, repo, here).home)
    file = there / project_file.PROJECT_FILE_NAME
    file.write_text(file.read_text() + "\nboundary = true\n")
    _sent(scene, teammate, teammate.see(folder))
    _imported(scene, monkeypatch, portable_export(teammate.store))
    assert _reaches(scene, own, _see(scene, repo, here)) == (True, True)


def test_a_document_of_an_earlier_build_is_read_as_before(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    record = put_record(teammate.store, None, teammate.see(first).home)
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    put_record(scene.store, record, None)
    doc = portable_export(teammate.store)
    for project in doc["projects"]:
        del project["wall"], project["split"], project["tags"]
    _imported(scene, monkeypatch, doc)
    home = scene.model.home(record)
    assert home is not None
    assert (home.project, home.rule) == (mine.project, "import:H+R")


@pytest.mark.parametrize(
    ("said", "why"),
    [
        ({"wall": 7}, "names a wall that is not in the document"),
        ({"wall": -1}, "names a wall that is not in the document"),
        ({"wall": 0}, "names itself as its wall"),
        ({"wall": "0"}, "'wall' is a position or null"),
        ({"wall": True}, "'wall' is a position or null"),
        ({"split": 1}, "'split' is true or false"),
        ({"tags": "a" * 32}, "'tags' are 32 hex digits each"),
        ({"tags": ["a" * 31]}, "'tags' are 32 hex digits each"),
        ({"tags": [3]}, "'tags' are 32 hex digits each"),
    ],
)
def test_what_a_malformed_document_says_of_a_project_is_refused(
    scene: Scene,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    said: dict[str, Any],
    why: str,
) -> None:
    doc = {"store_id": "s", "projects": [{"name": "a"} | said], "homes": {}}
    with pytest.raises(SystemExit) as refused:
        _imported(scene, monkeypatch, doc)
    assert refused.value.code == 2
    assert why in capsys.readouterr().err


@pytest.mark.parametrize(
    ("text", "why"),
    [
        ('{"projects": [], "homes": {"r": {"kind": "memory"}}}', "is malformed"),
        (
            '{"projects": [], "homes": {"\\ud800": {"kind": "memory", '
            '"project": null}}}',
            "is malformed",
        ),
        # Python 3.14 measures the C stack, which holds 100,000 of these.
        ('{"projects": ' + "[" * 2_000_000 + "]" * 2_000_000 + "}", "nested too deep"),
        (
            json.dumps(
                {
                    "projects": [
                        {"name": "a", "parent": at - 1 if at else None}
                        for at in range(1_000)
                    ],
                    "homes": {"r": {"kind": "memory", "project": 999}},
                }
            ),
            "a project is in more than 200 others",
        ),
        (
            '{"projects": [{"name": "a"}, {"name": "b", "wall": 0}], "homes": {}}',
            "names a wall that is no boundary",
        ),
        (
            '{"projects": [{"name": "a", "wall": 1}, '
            '{"name": "b", "parent": 0, "boundary": true}], "homes": {}}',
            "is around its own wall",
        ),
        (
            '{"projects": [{"name": "a", "parent": 1}, '
            '{"name": "b", "parent": 9}], "homes": {}}',
            "project 1 names a parent that is not in the document",
        ),
    ],
    ids=["home", "id", "deep", "chain", "open", "circle", "later"],
)
def test_a_malformed_document_is_refused(
    scene: Scene,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    text: str,
    why: str,
) -> None:
    file = scene.root / "theirs.json"
    file.write_text(text, encoding="utf-8")
    with pytest.raises(SystemExit) as refused:
        bm(monkeypatch, "membership", "import", str(file))
    assert refused.value.code == 2
    assert why in capsys.readouterr().err


def test_a_fork_that_was_split_off_shows_what_it_is_at_once(scene: Scene) -> None:
    """Nobody has to work in it first: a sync right after `project new` tells
    it from the original by what it shows."""
    kettle = make_repo(scene.root / "kettle", remote=URL1)
    scene.see(kettle)
    # A second clone shows nothing that the first does not. Until somebody
    # works in it a new clone is still one of the project it was in.
    twin = clone_of(kettle, scene.root / "twin", remote=URL1)
    scene.see(twin)
    other = _split_off(scene, twin, "twin")
    assert scene.model._remotes_of(other) == set()
    assert scene.model.witness_commits(other) == []
    fork = clone_of(kettle, scene.root / "fork", remote=URL1)
    scene.see(fork)
    fork.remotes = {URL1, URL4}
    mine = _split_off(scene, fork, "fork")
    assert scene.model._remotes_of(mine) == {URL1, URL4}
    assert scene.model.witness_commits(mine)


def test_a_store_brought_over_as_files_keeps_its_walls(
    scene: Scene,
    teammate: Side,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """The whole way: `export --mirror`, `migrate v8 --from` it, `membership
    import`. The second step gives no projects, or the third finds nothing
    left to do, and every other project reads what was behind the wall."""
    walled = _workspace(teammate.path.parent / "walled")
    repo = make_repo(walled / "kiln", remote=URL1)
    record = put_record(teammate.store, None, _see(teammate, repo, walled).home)
    mirror, doc = scene.root / "mirror", scene.root / "theirs.json"
    with monkeypatch.context() as theirs:
        theirs.setenv("BETTERMEMORY_DIR", str(teammate.path))
        bm(theirs, "export", "--mirror", str(mirror))
        bm(theirs, "membership", "export", "-o", str(doc))
    capsys.readouterr()
    into = str(scene.root / "store")
    bm(monkeypatch, "migrate", "v8", "--from", str(mirror), "--to", into)
    assert "membership import FILE" in capsys.readouterr().err
    assert scene.model.home(record) is None
    bm(monkeypatch, "membership", "import", str(doc))
    elsewhere = scene.see(make_repo(scene.root / "src" / "other", remote=URL4))
    assert _reaches(scene, record, elsewhere) == (False, False)
