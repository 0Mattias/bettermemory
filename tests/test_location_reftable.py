"""A repository whose refs live in reftables (``git init
--ref-format=reftable``, git 2.45 and later) reads as what it is: its files
hold a HEAD that names a branch no repository has, and its refs are git's
to answer. Read as files, it had no commit, so no memory of it kept one, a
clone was taken for another project without a word, and its whole tree was
listed as a folder's is.
"""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _git as git_runner
from bettermemory import gitfile_rule, location
from bettermemory.config import Config
from bettermemory.store import Store

from .test_membership_security import _git, checkout, neutral_git

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

REMOTE = "https://example.invalid/acme/app.git"


@pytest.fixture(autouse=True)
def git_set_neutral(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    neutral_git(tmp_path, monkeypatch)


class Reftable:
    """A repository laid out as git lays out one with reftables, its answers
    given by a twin that keeps the same refs in files, so that a git which
    knows no reftable can stand in for one that does."""

    def __init__(self, repo: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        self.repo = repo
        self.git = repo / ".git"
        self.twin = repo.parent / f"{repo.name}.twin"
        shutil.copytree(self.git, self.twin)
        self.asked: list[str] = []
        self.answers = True
        (self.git / "HEAD").write_text("ref: refs/heads/.invalid\n")
        shutil.rmtree(self.git / "refs")
        (self.git / "refs").mkdir()
        (self.git / "refs" / "heads").write_text(
            "this repository uses the reftable format\n"
        )
        (self.git / "packed-refs").unlink(missing_ok=True)
        (self.git / "reftable").mkdir()
        self._tables = 0
        self.moved()
        config = (self.git / "config").read_text()
        config = config.replace("formatversion = 0", "formatversion = 1")
        (self.git / "config").write_text(
            config + "[extensions]\n\trefstorage = reftable\n"
        )
        real = git_runner.run_git

        def run_git(args: Any, **kwargs: Any) -> Any:
            if kwargs.get("git_dir") != str(self.git):
                return real(args, **kwargs)
            self.asked.append(args[0])
            if not self.answers:
                return None
            return real(args, **{**kwargs, "git_dir": str(self.twin), "timeout": 30})

        monkeypatch.setattr(git_runner, "run_git", run_git)
        monkeypatch.setattr(gitfile_rule, "_git_is_at_least", lambda _release: True)

    def moved(self) -> None:
        """What git leaves of a change of a ref: a new list of tables."""
        self._tables += 1
        fresh = self.git / "reftable" / "tables.list.lock"
        fresh.write_text(f"0x{self._tables:012x}.ref\n" * self._tables)
        fresh.replace(self.git / "reftable" / "tables.list")


def _see(where: Path) -> location.Capture:
    return location.capture(str(where), write_token=False, manifest=True)


def test_its_head_branch_and_tips_are_gits(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    app = checkout(tmp_path / "app", remote=REMOTE)
    head = _git(app, "rev-parse", "HEAD").strip()
    files = _see(app)
    assert (files.head, files.branch, files.ref_tips) == (head, "main", (head,))
    table = Reftable(app, monkeypatch)

    seen = _see(app)
    assert (seen.state, seen.detail) == ("repo", "")
    assert (seen.head, seen.branch, seen.ref_tips) == (head, "main", (head,))
    assert seen.born and seen.manifest is None

    # Kept, and no git run, until git writes the list of tables anew.
    table.asked.clear()
    assert _see(app).head == head and table.asked == []
    _git(table.twin, "update-ref", "--no-deref", "HEAD", head)
    _git(table.twin, "symbolic-ref", "HEAD", "refs/heads/next")
    table.moved()
    fresh = _see(app)
    assert (fresh.head, fresh.branch, fresh.ref_tips) == (None, "next", (head,))
    _git(table.twin, "update-ref", "--no-deref", "HEAD", head)
    table.moved()


def test_one_with_no_commit_has_none(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    app = tmp_path / "app"
    app.mkdir()
    _git(app, "init", "-q", "-b", "main")
    (app / "notes.txt").write_text("one\n")
    Reftable(app, monkeypatch)
    seen = _see(app)
    assert (seen.state, seen.head, seen.branch) == ("repo", None, "main")
    assert not seen.born and seen.manifest is not None


def test_nothing_is_read_into_a_git_that_does_not_answer(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    table = Reftable(checkout(tmp_path / "app", remote=REMOTE), monkeypatch)
    table.answers = False
    seen = _see(table.repo)
    assert seen.state == location.INDETERMINATE
    assert "refs" in seen.detail
    table.answers = True
    assert _see(table.repo).state == "repo"


def test_a_clone_under_another_remote_is_asked_about(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    app = checkout(tmp_path / "app", remote=REMOTE)
    fork = tmp_path / "fork"
    _git(tmp_path, "clone", "-q", str(app), str(fork))
    _git(fork, "remote", "set-url", "origin", "https://example.invalid/me/app.git")
    Reftable(app, monkeypatch)
    with Store(tmp_path / "store") as store:
        first = location.resolve_here(store, Config(), str(app))
        second = location.resolve_here(store, Config(), str(fork))
    assert first.project is not None
    assert (second.outcome, second.rule) == ("ask", "ask:one_witness")


def test_a_git_that_makes_one_reads_as_the_layout_here(tmp_path: Path) -> None:
    app = tmp_path / "app"
    made = subprocess.run(
        ["git", "init", "-q", "-b", "main", "--ref-format=reftable", str(app)],
        capture_output=True,
    )
    if made.returncode:
        pytest.skip("this git makes no reftable")
    unborn = _see(app)
    assert (unborn.state, unborn.head, unborn.branch) == ("repo", None, "main")
    (app / "notes.txt").write_text("one\n")
    _git(app, "add", "-A")
    _git(app, "commit", "-q", "-m", "one")
    head = _git(app, "rev-parse", "HEAD").strip()
    seen = _see(app)
    assert (seen.head, seen.branch, seen.ref_tips) == (head, "main", (head,))
    _git(app, "worktree", "add", "-q", "-b", "side", str(tmp_path / "side"))
    side = _see(tmp_path / "side")
    assert (side.head, side.branch, side.ref_tips) == (head, "side", (head,))
