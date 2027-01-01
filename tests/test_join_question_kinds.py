"""`bettermemory project join`, `new` and `init --new` in a checkout with a
question open, for each kind of question: a declaration answers a question it
decides, and leaves any other open. An answer the question never offered
closed it for good, with what it asked about left undone or moved to a
project nobody named."""

from __future__ import annotations

import dataclasses

import pytest

from bettermemory import membership as mb
from bettermemory import project_file
from bettermemory.membership import (
    FILE_CONTRADICTION,
    FIRST_SIGHT,
    IMPORT,
    LEGACY,
    OPEN,
    REMOTE_DIVERGED,
    SUBPROJECT_CONTRADICTION,
    Declaration,
    Location,
    Membership,
)
from bettermemory.membership_records import DUPLICATE_CHECKOUT

from .test_membership_cli import URL, Repo, Scene, bm, scene

__all__ = ["scene"]

#: The questions that ask which project the checkout is in, and the others.
_ITS_OWN = (FIRST_SIGHT, FILE_CONTRADICTION, REMOTE_DIVERGED, DUPLICATE_CHECKOUT)
_OF_OTHERS = (LEGACY, IMPORT, SUBPROJECT_CONTRADICTION)


@dataclasses.dataclass
class Asked:
    """A checkout with one question open, and what the question is about."""

    repo: Repo
    checkout: str
    project: str
    question: str
    #: A record of the project the question is about, and that project, where
    #: it is about another's records.
    record: str = ""
    subject: str = ""

    def now(self, model: Membership) -> str:
        return str(model.canonical(model.checkout(self.checkout).project))

    def held_by(self, model: Membership) -> str:
        home = model.home(self.record)
        assert home is not None
        return str(home.project)


def _asked(scene: Scene, kind: str) -> Asked:
    """The project "app" in two checkouts, and a question of `kind` open at
    the first (a fork of it for a first sight)."""
    other = scene.repo("other", remote="example.invalid/acme/other")
    project_file.write(other.path, name="other")
    scene.see(other)
    others_file = (other.path / project_file.PROJECT_FILE_NAME).read_bytes()
    app = scene.repo("app", remote=URL)
    seen = scene.see(app)
    scene.see(scene.clone(app, "twin"))
    record = subject = ""
    if kind == FIRST_SIGHT:
        app = scene.clone(app, "fork", remote="example.invalid/me/app")
    elif kind == FILE_CONTRADICTION:
        (app.path / project_file.PROJECT_FILE_NAME).write_bytes(others_file)
    elif kind == REMOTE_DIVERGED:
        app.remotes = {"example.invalid/new/home"}
    elif kind == SUBPROJECT_CONTRADICTION:
        app.at = app.path / "part"
        app.at.mkdir()
        (app.at / project_file.PROJECT_FILE_NAME).write_bytes(others_file)
        scene.see(app)
        app.at = None
    elif kind == LEGACY:
        # Written in a folder that could not be read, by another session.
        app.at = app.path / "x"
        app.at.mkdir()
        blind = Location(
            machine=scene.machine,
            cwd=str(app.at),
            state=mb.UNREADABLE,
            session="s1",
        )
        scene.model.resolve(blind)
        home = scene.model.unresolved_home(blind, session="s1")
        record, subject = scene.put(home), home.project
        scene.see(app)
        app.at = None
    else:
        old = scene.see(scene.repo("old", remote="example.invalid/acme/old"))
        record, subject = scene.write(old), str(old.project)
        imported = kind == IMPORT
        scene.model.open_proposal(
            checkout=seen.checkout,
            kind=kind,
            candidates=[str(seen.project)]
            if imported
            else [subject, str(seen.project)],
            evidence={
                "imported_project": subject,
                "source": "export.json",
                "codes": {str(seen.project): ["R"]},
            }
            if imported
            else {"first": old.checkout},
            reason=mb.IMPORT_ONE_WITNESS if imported else kind,
            line=lambda q: f"question {q}",
        )
    here = scene.see(app)
    [pr] = scene.model.pending()
    assert (pr.kind, pr.checkout) == (kind, here.checkout)
    project = scene.model.checkout(str(here.checkout)).project
    return Asked(app, str(here.checkout), project, pr.id, record, subject)


def _third(scene: Scene, asked: Asked) -> str:
    """A project no question names; the caller stands in the asked checkout."""
    third = scene.see(scene.repo("third", remote="example.invalid/acme/third"))
    scene.see(asked.repo)
    return str(third.project)


@pytest.mark.parametrize("kind", _ITS_OWN)
def test_a_join_answers_a_question_about_the_checkouts_own_project(
    scene: Scene, monkeypatch: pytest.MonkeyPatch, kind: str
) -> None:
    asked = _asked(scene, kind)
    third = _third(scene, asked)
    bm(monkeypatch, "project", "join", third)
    model = scene.model
    assert asked.now(model) == third
    assert model.proposal(asked.question).answer == f"join:{third}"


@pytest.mark.parametrize("kind", _OF_OTHERS)
def test_a_join_of_a_project_nobody_offered_moves_the_checkout_and_no_more(
    scene: Scene,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    kind: str,
) -> None:
    asked = _asked(scene, kind)
    third = _third(scene, asked)
    capsys.readouterr()
    bm(monkeypatch, "project", "join", third)
    out = capsys.readouterr().out
    model = scene.model
    assert f'checkout {asked.checkout} is project "third" ({third})\n' in out
    assert asked.now(model) == third
    assert model.proposal(asked.question).state == OPEN
    if asked.record:
        assert asked.held_by(model) == asked.subject


def test_records_of_a_gone_folder_are_offered_to_the_project_the_checkout_is_in(
    scene: Scene, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The question outlives a move of its checkout and offers what it says:
    the project here. The records had gone to the one the checkout left."""
    asked = _asked(scene, LEGACY)
    third = _third(scene, asked)
    bm(monkeypatch, "project", "join", third)
    [line] = scene.see(asked.repo).lines
    assert f'"third" ({third}) here' in line
    assert f"answer {asked.question} join {third} " in line
    bm(monkeypatch, "project", "answer", asked.question, "join")
    assert asked.held_by(scene.model) == third


def test_records_of_a_gone_folder_name_the_project_a_fork_was_joined_to(
    scene: Scene, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A yes to the fork's own question merges its placeholder, which the
    question about the records still named as the project here."""
    asked = _asked(scene, FIRST_SIGHT)
    at = asked.repo.path / "x"
    at.mkdir()
    blind = Location(
        machine=scene.machine, cwd=str(at), state=mb.UNREADABLE, session="s1"
    )
    scene.model.resolve(blind)
    scene.put(scene.model.unresolved_home(blind, session="s1"))
    asked.repo.at = at
    scene.see(asked.repo)
    asked.repo.at = None
    [app] = scene.model.proposal(asked.question).candidates
    bm(monkeypatch, "project", "join", app)
    [line] = scene.see(asked.repo).lines
    assert f'may belong to project "app" ({app}) here' in line
    assert f" join {app} " in line


@pytest.mark.parametrize("named", ["the records' project", "the checkout's"])
@pytest.mark.parametrize("kind", [LEGACY, IMPORT])
def test_a_join_naming_either_side_brings_the_records_over(
    scene: Scene,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    kind: str,
    named: str,
) -> None:
    """`project list` shows the old project's id, so an agent names that one
    as readily. It closed a gone folder's question and joined nothing."""
    asked = _asked(scene, kind)
    capsys.readouterr()
    target = asked.subject if named == "the records' project" else asked.project
    bm(monkeypatch, "project", "join", target)
    out = capsys.readouterr().out
    model = scene.model
    assert f'with: the same project as "app" ({asked.project})' in out
    assert asked.held_by(model) == asked.now(model) == asked.project
    assert model.proposal(asked.question).answer == f"join:{asked.project}"


@pytest.mark.parametrize("kind", [FIRST_SIGHT, FILE_CONTRADICTION])
def test_a_join_of_the_checkouts_own_project_leaves_its_question_open(
    scene: Scene,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    kind: str,
) -> None:
    """It decides nothing: a fork kept its placeholder with nothing left to
    ask, and a project file's question came back at the next prompt."""
    asked = _asked(scene, kind)
    capsys.readouterr()
    bm(monkeypatch, "project", "join", asked.project)
    assert f"checkout {asked.checkout} is already project" in capsys.readouterr().out
    assert scene.model.proposal(asked.question).state == OPEN


@pytest.mark.parametrize("command", ["new", "init"])
@pytest.mark.parametrize("kind", _OF_OTHERS)
def test_a_split_leaves_a_question_about_other_records_open(
    scene: Scene, monkeypatch: pytest.MonkeyPatch, kind: str, command: str
) -> None:
    """`init --new` wrote a file it said was bound and was not, and gave the
    gone folder's project the checkout's name."""
    asked = _asked(scene, kind)
    name = scene.model.project(asked.subject).name if asked.subject else ""
    bm(monkeypatch, "project", *([command, "--new"] if command == "init" else ["new"]))
    model = scene.model
    own = asked.now(model)
    assert own not in (asked.project, asked.subject)
    assert model.proposal(asked.question).state == OPEN
    if asked.subject:
        assert asked.held_by(model) == asked.subject
        assert model.project(asked.subject).name == name
    if command == "init":
        written = project_file.parse(asked.repo.path / project_file.PROJECT_FILE_NAME)
        assert isinstance(written, project_file.ProjectFile)
        assert model.file_binding(written.id) == own


@pytest.mark.parametrize("kind", [LEGACY, IMPORT])
def test_a_question_about_records_joined_elsewhere_is_closed(
    scene: Scene, kind: str
) -> None:
    """Left open, its yes merged the whole project that took them into the
    asking one."""
    asked = _asked(scene, kind)
    third = scene.see(scene.repo("third", remote="example.invalid/acme/third"))
    # `project merge` in the third checkout.
    scene.model.declare(
        Declaration(
            "absorb", "os:tester", checkout=third.checkout, target=asked.subject
        )
    )
    assert asked.held_by(scene.model) == third.project
    assert scene.model.pending() == []


def test_an_answer_writes_no_row_for_a_checkout_it_does_not_change(
    scene: Scene, monkeypatch: pytest.MonkeyPatch
) -> None:
    app = scene.see(scene.repo("app", remote=URL))
    old = scene.see(scene.repo("old", remote="example.invalid/acme/old"))
    model = scene.model
    with model._call():
        gone = model.checkout(str(old.checkout))
        model._put_checkout(dataclasses.replace(gone, legacy=True))
    pr = scene.model.open_proposal(
        checkout=app.checkout,
        kind=LEGACY,
        candidates=[str(app.project)],
        evidence={
            "unresolved_project": old.project,
            "unresolved_checkout": old.checkout,
            "rule": "none",
            "apart": True,
        },
        reason=mb.LEGACY_NO_LIVE_CHECKOUT,
        line=lambda q: f"question {q}",
    )
    before = len(scene.rows("checkout_put"))
    bm(monkeypatch, "project", "answer", pr.id, "join", str(app.project))
    assert scene.model.canonical(old.project) == app.project
    assert len(scene.rows("checkout_put")) == before


@pytest.mark.parametrize("kind", [*_OF_OTHERS, FIRST_SIGHT])
def test_an_answered_join_keeps_the_words_and_says_where_the_checkout_stands(
    scene: Scene,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    kind: str,
) -> None:
    asked = _asked(scene, kind)
    [pr] = scene.model.pending()
    words = "yes, those two are the same"
    capsys.readouterr()
    bm(
        monkeypatch,
        *("project", "answer", pr.id, "join", pr.candidates[0], "--said", words),
    )
    out = capsys.readouterr().out
    assert scene.rows("proposal_answered")[-1]["said"] == words
    now = asked.now(scene.model)
    assert f"checkout {asked.checkout} is project" in out and f"({now})" in out
    assert out.split(f"checkout {asked.checkout} is project ")[1].startswith(
        f'"{scene.model.project(now).name}" ({now})'
    )
