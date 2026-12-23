"""A memory saved in one worktree is recalled in another (ENG-441).

The checkouts of one repository share its memories (design D1): the main
checkout and its linked worktrees are one project by their object store
(rung S). What a session delivers must follow: the session brief, the
prompt recall and `memory_search`, after the working directory moved from
one worktree to another, in both directions and whichever was seen first.

The case that broke is the ``.claude/worktrees/<name>`` layout with a
project file at the main checkout's root. The walk from a linked worktree
inside the main working tree meets that file above the worktree's own
root, where a workspace's file would be. First seen from the worktree, it
was minted as a workspace, a project of its own that the main checkout then
resolved to, and the worktree's memories were another project's there.

`Location.main_root` and `Location.main_file` read the main working tree
off git's own pointers; the native build reads the same rows in
``membership_ladder.jsonl``, ``membership_ask.jsonl`` and
``membership_resolve.jsonl`` (the cases named for ENG-441).
"""

from __future__ import annotations

import shutil
from collections.abc import Callable
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import location, project_file
from bettermemory.config import Config, StorageConfig
from bettermemory.location import resolve_caller
from bettermemory.membership import Membership, Resolution
from bettermemory.membership_records import BARE, LINKED, PRIMARY, Location
from bettermemory.recall import RecallState, prompt_recall, session_brief
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool
from .test_membership_security import _git, stand_in_checkout

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_BODY = "The kestrel deploy always runs from the tagged release, never from main."
_ASKED = "how does the kestrel deploy run, and from which release?"
#: Where a linked worktree stands: inside the main checkout, or beside it.
_INSIDE, _BESIDE = "inside", "beside"


class _Repository:
    """One store, a main checkout and a linked worktree of it."""

    def __init__(
        self, tmp_path: Path, store_dir: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        self.monkeypatch = monkeypatch
        self.main = stand_in_checkout(tmp_path, monkeypatch, files={"src/a.txt": "a\n"})
        self.beside = tmp_path / "beside"
        self.store = Store(store_dir)
        self.config = Config(storage=StorageConfig(directory=str(store_dir)))

    def worktree(self, where: str = _INSIDE) -> Path:
        path = self.beside
        if where == _INSIDE:
            path = self.main / ".claude" / "worktrees" / "side"
            path.parent.mkdir(parents=True)
        _git(self.main, "worktree", "add", "-q", "-b", "side", str(path))
        return path

    def commit_file(self, *, boundary: bool = False) -> None:
        project_file.write(self.main, name="app", boundary=boundary)
        _git(self.main, "add", "bettermemory.toml")
        _git(self.main, "commit", "-q", "-m", "project file")

    def stand(self, where: Path) -> Resolution:
        """A session's resolution at `where`, nothing kept from before."""
        location.forget()
        return resolve_caller(self.store, self.config, str(where)).resolution

    async def save(self, where: Path) -> str:
        """`_BODY` written by a server standing at `where`; its id."""
        location.forget()
        with self.monkeypatch.context() as patch:
            patch.chdir(where)
            patch.setenv("CLAUDE_CODE_SESSION_ID", "saving")
            written = await call_tool(
                self._server(),
                "memory_write",
                {"content": _BODY, "scopes": ["tools"]},
            )
        # The saving conversation is still open beside the one that recalls.
        self._prompt("an unrelated zebra", "saving", where)
        return str(written["id"])

    async def recalled(self, where: Path) -> dict[str, bool]:
        """Which surface delivers the record to a new session at `where`."""
        location.forget()
        (record,) = (memory.id for memory in self.store.load_all())
        brief = session_brief(
            session_id="briefed",
            cwd=where,
            config=self.config,
            store=self.store,
            state=RecallState(),
        )
        # Before the search: a server whose conversation has no hook row is
        # read as the asking one's own, and what it found as already seen.
        prompt = self._prompt(_ASKED, "asking", where)
        with self.monkeypatch.context() as patch:
            patch.chdir(where)
            patch.setenv("CLAUDE_CODE_SESSION_ID", "searching")
            found = await call_tool(
                self._server(), "memory_search", {"query": "kestrel deploy"}
            )
        return {
            "brief": record in brief.ids,
            "prompt": record in prompt,
            "search": record in str(found),
        }

    def _server(self) -> Any:
        return build_server(config=self.config, store=self.store, state=SessionState())

    def _prompt(self, prompt: str, session: str, where: Path) -> tuple[str, ...]:
        # Past the creation shield, which holds a record back for a minute.
        later = datetime.now(timezone.utc) + timedelta(minutes=5)
        return prompt_recall(
            prompt=prompt,
            session_id=session,
            cwd=where,
            config=self.config,
            store=self.store,
            state=RecallState(),
            now=later,
        ).ids


@pytest.fixture
def repository(
    tmp_path: Path, memory_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> _Repository:
    return _Repository(tmp_path, memory_dir, monkeypatch)


def _no_file(_repository: _Repository) -> None:
    return None


def _committed(repository: _Repository) -> None:
    repository.commit_file()


def _untracked(repository: _Repository) -> None:
    project_file.write(repository.main, name="app")


def _boundary(repository: _Repository) -> None:
    repository.commit_file(boundary=True)


@pytest.mark.parametrize("placed", [_INSIDE, _BESIDE])
@pytest.mark.parametrize("name_it", [_no_file, _committed, _untracked, _boundary])
@pytest.mark.parametrize("saved_in", ["main", "worktree"])
@pytest.mark.parametrize("first", ["main", "worktree"])
async def test_a_memory_saved_in_one_worktree_is_recalled_in_the_other(
    repository: _Repository,
    placed: str,
    name_it: Callable[[_Repository], None],
    saved_in: str,
    first: str,
) -> None:
    """Saved in one checkout, then recalled from the other, with either the
    first a session ever stood in."""
    name_it(repository)
    at = {"main": repository.main, "worktree": repository.worktree(placed)}
    other = {"main": "worktree", "worktree": "main"}[saved_in]
    repository.stand(at[first])
    await repository.save(at[saved_in])
    assert await repository.recalled(at[other]) == {
        "brief": True,
        "prompt": True,
        "search": True,
    }


def test_the_main_checkouts_file_names_the_worktrees_project(
    repository: _Repository,
) -> None:
    """Seen from the worktree first, the main root's file is the
    repository's own: one project takes its name, and nothing is asked."""
    _untracked(repository)
    linked = repository.stand(repository.worktree())
    main = repository.stand(repository.main)
    model = Membership(repository.store, location.process_machine().id)
    assert linked.project == main.project
    assert [p.name for p in model.projects()] == ["app"]
    assert model.pending() == []


def test_a_file_added_to_a_known_repository_opens_no_question(
    repository: _Repository,
) -> None:
    """Both checkouts known, then a file at the main root met from the
    worktree first: it was bound to a new project, and the main checkout
    asked which of the two it is."""
    linked = repository.worktree()
    known = repository.stand(repository.main).project
    assert repository.stand(linked).project == known
    _untracked(repository)
    assert repository.stand(linked).project == known
    assert repository.stand(repository.main).project == known
    model = Membership(repository.store, location.process_machine().id)
    assert model.pending() == []


def test_a_boundary_at_the_main_root_holds_from_the_worktree(
    repository: _Repository,
) -> None:
    """``boundary = true`` in the main root's file makes the project a tenant
    when the worktree is seen first, its branch without the file."""
    linked = repository.worktree()
    project_file.write(repository.main, name="app", boundary=True)
    here = repository.stand(linked)
    assert here.tenant == here.project
    assert repository.stand(repository.main).tenant == here.project


def test_a_sub_projects_file_above_a_worktree_keeps_its_parent(
    repository: _Repository,
) -> None:
    """A worktree inside a sub-project's folder: that file is left to the
    main checkout, which makes it a sub-project of the repository."""
    _untracked(repository)
    sub = repository.main / "src"
    project_file.write(sub, name="part")
    linked = sub / "side"
    _git(repository.main, "worktree", "add", "-q", "-b", "side", str(linked))
    here = repository.stand(linked)
    part = repository.stand(sub)
    model = Membership(repository.store, location.process_machine().id)
    assert part.project != here.project
    assert model.chain_of(part.project) == [part.project, here.project]


def test_a_workspace_around_the_main_checkout_is_still_a_workspace(
    repository: _Repository,
) -> None:
    """A file above the main checkout is a folder project around both."""
    outer = repository.main.parent
    project_file.write(outer, name="workspace")
    linked = repository.stand(repository.worktree())
    main = repository.stand(repository.main)
    model = Membership(repository.store, location.process_machine().id)
    (folder,) = [p.id for p in model.projects() if p.folder]
    assert linked.project == main.project != folder
    assert folder in linked.chain and folder in main.chain


@pytest.mark.parametrize(
    ("kind", "git_dir", "main_tree", "root"),
    [
        (LINKED, "/w/app/.git/worktrees/side", True, "/w/app"),
        (LINKED, "/w/app/.git/worktrees/side", False, None),
        (LINKED, "/w/app.git/worktrees/side", True, None),
        (LINKED, "/w/app/.git/modules/side", True, None),
        (LINKED, None, True, None),
        (PRIMARY, "/w/app/.git", True, None),
        (BARE, "/w/app/.git", True, None),
    ],
)
def test_the_main_working_tree_is_read_off_gits_pointers(
    kind: str, git_dir: str | None, main_tree: bool, root: str | None
) -> None:
    """Only a linked worktree of a repository whose git directory is a
    ``.git`` with a working tree beside it names a main working tree."""
    seen = Location(
        machine="M",
        cwd="/w",
        state="repo",
        kind=kind,
        git_dir=git_dir,
        main_tree=main_tree,
    )
    assert seen.main_root == root
