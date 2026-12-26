"""An export and an import of a project that shows what another one shows. A
fork or a split-off project can show the commits and the remote of the one it
left, so the document says so (``split``). What a project shows changes with
every commit, so the document also says what the store's every export knows it
by (``tags``)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from bettermemory.membership import (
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


def test_a_document_of_an_earlier_build_is_read_as_before(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch
) -> None:
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    record = put_record(teammate.store, None, teammate.see(first).home)
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    put_record(scene.store, record, None)
    doc = portable_export(teammate.store)
    for project in doc["projects"]:
        del project["split"], project["tags"]
    _imported(scene, monkeypatch, doc)
    home = scene.model.home(record)
    assert home is not None
    assert (home.project, home.rule) == (mine.project, "import:H+R")


@pytest.mark.parametrize(
    ("said", "why"),
    [
        ({"parent": 7}, "names a parent that is not in the document"),
        ({"parent": 0}, "names itself as its parent"),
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
            '{"projects": [{"name": "a", "parent": 1}, '
            '{"name": "b", "parent": 9}], "homes": {}}',
            "project 1 names a parent that is not in the document",
        ),
    ],
    ids=["home", "id", "deep", "chain", "later"],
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


@pytest.mark.parametrize("said", [{"wall": 0}, {"boundary": True}])
def test_a_project_a_release_candidate_walled_off_is_asked_about(
    scene: Scene, teammate: Side, monkeypatch: pytest.MonkeyPatch, said: dict[str, Any]
) -> None:
    """Its document says of neither clone that another shows the same, as a
    wall stood between the two. Taken at its word it would put the memories of
    both in one project here."""
    first = make_repo(scene.root / "a" / "kettle", remote=URL1)
    open_ = _sent(scene, teammate, teammate.see(first))
    twin = clone_of(first, scene.root / "a" / "work" / "kettle", remote=URL1)
    _split_off(teammate, twin, "walled")
    walled = _sent(scene, teammate, teammate.see(twin))
    mine = scene.see(clone_of(first, scene.root / "b" / "kettle", remote=URL1))
    doc = portable_export(teammate.store)
    for project in doc["projects"]:
        project |= {"split": False, "wall": None, "boundary": False}
        if project["name"] == "walled":
            project |= said
    _imported(scene, monkeypatch, doc)
    assert _home(scene, open_) == mine.project != _home(scene, walled)
    assert _reaches(scene, walled, mine)[0] is False
    (asked,) = scene.model.pending()
    _answer(scene, asked, "join")
    assert _home(scene, walled) == mine.project
