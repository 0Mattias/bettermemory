"""An export and an import across a boundary (D17), and of a project that
`project new` split off: a repository in a walled workspace has no parent
that says so, and a split-off project can show the commits and the remote
of the one it left, so the document says both (``wall``, ``split``). What a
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

    homes = {r: scene.model.home(r) for r in (walled, open_)}
    assert homes[walled] is not None and homes[open_] is not None
    assert homes[walled].project != homes[open_].project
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
    put_record(scene.store, record, None)

    _imported(scene, monkeypatch, portable_export(teammate.store))

    home = scene.model.home(record)
    assert home is not None and home.rule == "import:ask:import_one_witness"
    assert home.project != mine.project
    assert [pr.checkout for pr in scene.model.pending() if pr.kind == IMPORT] == [
        mine.checkout
    ]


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
    assert sorted(p["split"] for p in doc["projects"]) == [False, True]

    _imported(scene, monkeypatch, doc)

    home = {r: scene.model.home(r) for r in (left, split)}
    assert home[left] is not None and home[left].project == mine.project
    assert home[split] is not None and home[split].project != mine.project
    assert home[split].rule == "import:ask:import_one_witness"
    assert _reaches(scene, split, mine)[0] is False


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
    home = {r: scene.model.home(r) for r in (left, split)}
    assert home[left] is not None and home[split] is not None
    assert home[left].project != home[split].project
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    assert _reaches(scene, left, mine) == (True, True)
    assert _reaches(scene, split, mine)[0] is False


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
        scene.see(Repo(here, kettle.history))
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
    assert scene.see(Repo(here, theirs.history)).project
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
