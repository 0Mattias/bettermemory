"""Odd files inside a repository: what a clone never holds and an unpacked
archive can. A pipe or a device in the place of one of git's files is read
as no such file, and nothing waits on it.
"""

from __future__ import annotations

import os
import shutil
import sys
import threading
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from bettermemory import gitfile_rule, githead, location, location_git, origin_history

from .test_membership_security import _git, checkout, neutral_git

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")
posix_only = pytest.mark.skipif(sys.platform == "win32", reason="FIFOs are POSIX only")


def _mkfifo(path: Path) -> None:
    if sys.platform == "win32":
        raise AssertionError("FIFOs are POSIX only")
    path.unlink(missing_ok=True)
    path.parent.mkdir(parents=True, exist_ok=True)
    os.mkfifo(path)


def _answers(read: Callable[[], Any]) -> Any:
    """What `read` answers, asked on a thread of its own: the test fails
    where it does not answer, and the suite goes on."""
    got: list[Any] = []
    asked = threading.Thread(target=lambda: got.append(read()), daemon=True)
    asked.start()
    asked.join(10)
    assert not asked.is_alive(), "still waiting on the pipe"
    return got[0]


@pytest.fixture
def tree(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A linked worktree of a repository with one commit."""
    neutral_git(tmp_path, monkeypatch)
    main = checkout(tmp_path / "main", files={"a.txt": "one"})
    _git(main, "worktree", "add", "-q", str(tmp_path / "side"))
    return tmp_path / "side"


def _reads(folder: Path) -> None:
    text = str(folder)
    _answers(lambda: gitfile_rule.reading_at(text))
    _answers(lambda: githead.locate(folder))
    _answers(lambda: githead.signature(folder))
    _answers(lambda: location.capture(text, write_token=False))
    _answers(lambda: location.signature(text))


@posix_only
@pytest.mark.parametrize("name", ["gitdir", "commondir", "HEAD"])
def test_a_pipe_among_a_worktrees_files_holds_nothing(tree: Path, name: str) -> None:
    _mkfifo(tree.parent / "main" / ".git" / "worktrees" / "side" / name)
    _reads(tree)


@posix_only
@pytest.mark.parametrize(
    "name", ["HEAD", "config", "packed-refs", "refs/heads/odd", "refs/remotes/odd"]
)
def test_a_pipe_among_a_repositorys_files_holds_nothing(tree: Path, name: str) -> None:
    main = tree.parent / "main"
    _mkfifo(main / ".git" / name)
    _reads(main)
    _reads(tree)


@posix_only
def test_a_pipe_as_the_shallow_file_reads_as_unknown(tree: Path) -> None:
    path = tree.parent / "main" / ".git" / "shallow"
    _mkfifo(path)
    assert _answers(lambda: origin_history.cuts_in(path)) is None


@posix_only
def test_a_link_to_a_device_is_no_branch_and_no_end(tree: Path) -> None:
    git_dir = tree.parent / "main" / ".git"
    (git_dir / "refs" / "heads" / "odd").symlink_to("/dev/zero")
    (git_dir / "packed-refs").symlink_to("/dev/zero")
    _reads(tree.parent / "main")


def _tips(folder: Path) -> tuple[str, ...]:
    git = location_git._discover(str(folder))
    assert git is not None
    return location_git._ref_tips(git)


def test_the_packed_branches_are_found_between_other_lines(tree: Path) -> None:
    main = tree.parent / "main"
    git_dir = main / ".git"
    loose = _git(main, "rev-parse", "HEAD").strip()
    a, b, c = ("a" * 40, "b" * 40, "c" * 40)
    (git_dir / "packed-refs").write_text(
        "# pack-refs with: peeled fully-peeled sorted \n"
        f"{a} refs/heads/a\n{'d' * 40} refs/heads/with space\n"
        f"not-a-hash refs/heads/refs/remotes/x\n{'e' * 40} refs/pull/1/head\n"
        f"{b} refs/remotes/origin/b\n{'f' * 40} refs/tags/refs/heads/t\n^{'0' * 40}\n"
        f"{c} refs/remotes/origin/c",
        encoding="ascii",
    )
    assert _tips(main) == tuple(sorted({loose, a, b, c}))


def test_packed_refs_past_the_limit_are_read_up_to_it(
    tree: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    main = tree.parent / "main"
    a, b = f"{'a' * 40} refs/heads/a\n", f"{'b' * 40} refs/heads/b\n"
    (main / ".git" / "packed-refs").write_text(a + b, encoding="ascii")
    monkeypatch.setattr(githead, "_PACKED_LIMIT", len(a + b) - 1)
    assert "a" * 40 in _tips(main)
    assert "b" * 40 not in _tips(main)


def test_the_folder_around_a_bare_repository_is_that_repository(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """``git clone --bare URL .bare``, a ``.git`` file naming it and the
    worktrees beside it: git works in that folder, and so does membership.
    Read as outside a repository, it found none of the project's memories
    and what was saved there came up in every project."""
    neutral_git(tmp_path, monkeypatch)
    source = checkout(tmp_path / "source", files={"a.txt": "one"})
    site = tmp_path / "site"
    site.mkdir()
    _git(site, "clone", "-q", "--bare", str(source), ".bare")
    (site / ".git").write_text("gitdir: ./.bare\n")
    _git(site, "worktree", "add", "-q", "main")
    (site / "notes").mkdir()

    inside = location.capture(str(site / ".bare"), write_token=False)
    assert inside.kind == location.BARE
    for folder in (site, site / "notes"):
        seen = location.capture(str(folder), write_token=False)
        assert (seen.state, seen.kind) == ("repo", location.BARE)
        assert (seen.root, seen.common_dir) == (inside.root, inside.common_dir)
    tree = location.capture(str(site / "main"), write_token=False)
    assert (tree.kind, tree.common_dir) == (location.LINKED, inside.common_dir)

    # One that names a bare repository elsewhere is refused as before.
    other = tmp_path / "other"
    other.mkdir()
    (other / ".git").write_text(f"gitdir: {site / '.bare'}\n")
    assert location.capture(str(other), write_token=False).state == "outside"


async def test_what_is_saved_around_a_bare_repository_stays_in_its_project(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from ._mcp import call_tool
    from ._review_rows import Harness, set_tau

    neutral_git(tmp_path, monkeypatch)
    set_tau(monkeypatch)
    source = checkout(tmp_path / "source", files={"a.txt": "one"})
    blog = checkout(tmp_path / "blog", files={"b.txt": "two"})
    site = tmp_path / "site"
    site.mkdir()
    _git(site, "clone", "-q", "--bare", str(source), ".bare")
    (site / ".git").write_text("gitdir: ./.bare\n")
    _git(site, "worktree", "add", "-q", "main")

    async def found(folder: Path) -> list[str]:
        monkeypatch.chdir(folder)
        hits = await call_tool(h.server, "memory_search", {"query": "gateway marlin"})
        return [hit["id"] for hit in hits["result"]]

    monkeypatch.chdir(site)
    h = Harness(tmp_path / "store", monkeypatch)
    saved = await h.write("The gateway is called marlin.")
    assert saved["status"] == "committed", saved
    assert await found(site) == await found(site / "main") == [saved["id"]]
    assert await found(blog) == []


def test_a_git_directory_set_to_nothing_is_no_repository_read(
    tree: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """``GIT_DIR`` set to nothing: git dies on it in every folder. The walk
    read the folder's own repository, which git would not have used."""
    monkeypatch.setenv("GIT_DIR", "")
    seen = location.capture(str(tree), write_token=False)
    assert seen.state == location.INDETERMINATE
    assert "GIT_DIR is set to nothing" in seen.detail
