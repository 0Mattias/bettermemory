"""`bettermemory project new` in a checkout asked about records written where
nothing could be read splits the checkout, as it says, and leaves that
question open. Its own answer, `project answer ... separate`, keeps the
records' project as it is and the checkout where it is."""

from __future__ import annotations

from dataclasses import replace

import pytest

from bettermemory import membership as mb
from bettermemory.membership import ASK, Location

from .test_membership_cli import Scene, bm, scene, typed

__all__ = ["scene"]


def test_separate_keeps_the_records_name_and_new_splits_the_checkout(
    scene: Scene, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    app = scene.repo("app")
    first = scene.see(app)
    assert first.project is not None and first.checkout is not None
    assert scene.model.project(first.project).name == "app"
    # Records written at app/x while it could not be read, by session s1.
    sub = app.path / "x"
    sub.mkdir()
    blind = Location(
        machine=scene.machine, cwd=str(sub), state=mb.UNREADABLE, session="s1"
    )
    scene.model.resolve(blind)
    home = scene.model.unresolved_home(blind, session="s1")
    rid = scene.put(home)
    unresolved = home.project
    assert unresolved != first.project
    assert scene.model.project(unresolved).name == "x"
    # Another sighting there (no session): the legacy question opens in app.
    asked = scene.see(replace(app, at=sub))
    assert asked.outcome == ASK and asked.checkout == first.checkout
    [pr] = scene.model.pending()
    assert (pr.kind, pr.reason) == (mb.LEGACY, mb.UNRESOLVED_LOCATION)
    assert pr.evidence["unresolved_project"] == unresolved
    capsys.readouterr()

    typed(monkeypatch, "app")
    bm(monkeypatch, "project", "new")
    out = capsys.readouterr().out
    model = scene.model
    own = model.checkout(first.checkout).project
    assert own not in (first.project, unresolved)
    assert f'checkout {first.checkout} is project "app" ({own})' in out
    assert "answer" not in out
    # Still asked, of the project the checkout is in now.
    [asked_still] = model.pending()
    assert (asked_still.id, asked_still.candidates) == (pr.id, (own,))

    bm(monkeypatch, "project", "answer", pr.id, "separate")

    model = scene.model
    assert model.proposal(pr.id).answer == "new"
    assert model.checkout(first.checkout).project == own
    rec = model.home(rid)
    assert rec is not None and rec.project == unresolved
    # 'separate' renames nothing: the records' project keeps its name.
    assert model.project(unresolved).name == "x"
