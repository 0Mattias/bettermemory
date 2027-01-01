"""What an upgrade from 8.x cannot follow to where it is now, and what still
waits in the 8.x files: the report of `migrate v8` and doctor's `upgrade`
check.

8.x found a memory by its folder. Version 9 needs a remote or a commit, and a
repository that had no remote gave 8.x neither, so a folder that moved before
the upgrade leaves its memories where no search finds them. That has to be
said, with the merge that brings them back, and only of a folder nothing else
leads away from.
"""

from __future__ import annotations

import os
import shutil
import sys
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from bettermemory import doctor, location
from bettermemory.backup import create_backup
from bettermemory.config import Config
from bettermemory.machine import MachineIdentity, open_machine
from bettermemory.membership import Declaration, Location, Membership
from bettermemory.membership_migrate import ensure_migrated
from bettermemory.membership_records import SYNC_NAMES
from bettermemory.migrate_v8 import MigrationReport, migrate
from bettermemory.migrate_v8_moved import Unfollowed, from_store, no_repository
from bettermemory.mirror import render_memory
from bettermemory.mirror_format import TOMBSTONE_DIR, memory_filename
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.origin import Origin
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.store_schema import holds_v8_files, is_v8_memory_name

from .test_membership_migration import git, make_repo, neutral_git

__all__ = ["neutral_git"]
pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_THEN = datetime.fromtimestamp(1_700_000_000, tz=timezone.utc)
_REMOTE = "https://example.invalid/acme/kiln.git"


class Upgrade:
    """An 8.x directory, the repository its memories were written in, and the
    folder the repository was moved to."""

    def __init__(self, tmp: Path) -> None:
        self.root = tmp / "v8"
        (self.root / TOMBSTONE_DIR).mkdir(parents=True)
        self.work = tmp / "work" / "kiln"
        self.moved = tmp / "work" / "studio"
        self.identity: MachineIdentity = open_machine(tmp / "state")
        self.file = self.root / STORE_FILENAME
        self._day = 0

    def wrote(
        self,
        repo: str | None = None,
        *,
        at: Path | None = None,
        head: str | None = None,
        attests: tuple[str, ...] = (),
        claims: tuple[str, ...] = (),
        cites: str = "",
        commits: tuple[str, ...] = (),
        verified: bool = False,
    ) -> Memory:
        self._day += 1
        when = _THEN + timedelta(days=self._day)
        folder = str(at or self.work)
        memory = Memory(
            id=generate_ulid(),
            created=when,
            updated=when,
            scopes=["tools"],
            confidence=Confidence.MEDIUM,
            source=Source.EXPLICIT,
            body=f"The kiln note number {self._day}{cites}.\n",
            origin=Origin(cwd=folder, repo=repo, worktree_root=folder),
            verified_head=head,
            verified_paths=list(attests),
            claims=list(claims),
            verified_commits=list(commits),
            last_verified_at=when if verified else None,
        )
        (self.root / memory_filename(memory)).write_bytes(render_memory(memory))
        return memory

    def migrate(self) -> MigrationReport:
        """A run, after a dry run that named the same."""
        dry = migrate(self.root, self.file, dry_run=True)
        real = migrate(self.root, self.file)
        assert dry.unfollowed == real.unfollowed
        assert dry.recheck == real.recheck
        assert dry.recheck_moved == real.recheck_moved
        return real

    def open(self) -> None:
        """What the command does next, and the first session of a store an
        earlier build filled: every record gets its project."""
        with Store.open(self.file) as store:
            ensure_migrated(store, self.identity, config=Config())

    def left(self) -> list[Unfollowed]:
        with Store.open(self.file, read_only=True) as store:
            return from_store(store)

    def check(self) -> doctor.Check:
        ctx = doctor._Context(cwd=None, directory=self.root)
        doctor.check_store(ctx)
        return doctor.check_upgrade(ctx)


@pytest.fixture
def v8(tmp_path: Path) -> Iterator[Upgrade]:
    yield Upgrade(tmp_path.resolve())


def test_a_repository_with_no_remote_that_moved_is_named_until_it_is_joined(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.wrote()
    v8.work.rename(v8.moved)

    first = v8.migrate()
    assert first.unfollowed == [Unfollowed(str(v8.work), 2)]
    text = first.render_text()
    assert f"{v8.work}: 2 memories" in text
    assert "bettermemory project list" in text and "bettermemory project merge" in text

    v8.open()
    [now] = v8.left()
    assert (now.folder, now.memories) == (str(v8.work), 2)
    assert now.project is not None
    again = v8.migrate()
    assert again.unfollowed == [now]
    assert f"merge project {now.project} into its own" in again.render_text()
    check = v8.check()
    assert check.status == "ok"
    assert f"merge project {now.project} into its own" in check.summary

    with Store.open(v8.file) as store:
        capture = location.capture(str(v8.moved), write_token=False, use_cache=False)
        history = location.RepositoryHistory(str(v8.moved / ".git"))
        here = location.to_location(capture, machine=v8.identity.id, history=history)
        model = Membership(store, v8.identity.id)
        found = model.resolve(here)
        assert found.checkout is not None and found.project != now.project
        model.declare(
            Declaration("join", "test", checkout=found.checkout, target=now.project)
        )
    assert v8.left() == []
    assert v8.migrate().unfollowed == []
    assert v8.check().summary.startswith("no memory waits")


@pytest.mark.parametrize("known_by", ["commit", "neighbour"])
def test_a_folder_a_commit_leads_away_from_is_not_named(
    v8: Upgrade, known_by: str
) -> None:
    """A session in the repository's new place finds these."""
    [sha] = make_repo(v8.work, commits=1, remote=None)
    if known_by == "neighbour":
        v8.wrote()
    v8.wrote(head=sha, verified=True)
    v8.work.rename(v8.moved)
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == []


def test_a_repository_that_moved_with_its_address_has_its_memories_at_once(
    v8: Upgrade,
) -> None:
    """Named until a session opens there; 8.x found them so."""
    make_repo(v8.work, commits=1, remote=_REMOTE)
    memory = v8.wrote(_REMOTE)
    v8.work.rename(v8.moved)
    assert v8.migrate().unfollowed == [Unfollowed(str(v8.work), 1)]
    v8.open()
    [item] = v8.left()
    assert (item.folder, item.memories) == (str(v8.work), 1)
    assert item.project is not None
    assert memory.id in _seen_from(v8, v8.moved)
    assert v8.left() == []


def test_a_fork_does_not_take_them_and_they_are_named_until_merged(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=_REMOTE)
    memory = v8.wrote(_REMOTE)
    v8.work.rename(v8.moved)
    git(v8.moved, "remote", "rename", "origin", "upstream")
    git(v8.moved, "remote", "add", "origin", "https://example.invalid/me/kiln.git")
    v8.migrate()
    v8.open()
    [item] = v8.left()
    assert item.project is not None
    _seen_from(v8, v8.moved)  # asked, not given
    assert v8.left() == [item]
    _merge(v8, v8.moved, item.project)
    assert v8.left() == []
    assert memory.id in _seen_from(v8, v8.moved)


@pytest.mark.parametrize(
    ("now", "then"),
    [
        (_REMOTE, _REMOTE),
        (
            "git@ssh.dev.azure.com:v3/acme/Works/kiln",
            "https://acme@dev.azure.com/acme/Works/_git/kiln",
        ),
        (
            "https://dev.azure.com/acme/Works/_git/kiln",
            "https://acme.visualstudio.com/DefaultCollection/Works/_git/kiln",
        ),
        (
            "ssh://git@bitbucket.example.invalid:7999/acme/kiln.git",
            "https://bitbucket.example.invalid/scm/acme/kiln.git",
        ),
    ],
)
def test_a_removed_worktree_goes_with_the_repository_that_has_its_remote(
    v8: Upgrade, now: str, then: str
) -> None:
    """And is not named, before the first session and after it, whichever of
    the two the store lists last, and by whichever of its host's addresses."""
    make_repo(v8.work, commits=1, remote=now)
    gone = [v8.work.with_name(name) for name in ("a-gone", "z-gone")]
    ids = {v8.wrote(then, at=at).id for at in (gone[0], v8.work, gone[1])}
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == []
    assert _seen_from(v8, v8.work) == ids


def test_a_worktree_whose_branch_is_gone_goes_with_its_remote(v8: Upgrade) -> None:
    """A branch squashed on merge and deleted takes the commit its worktree's
    memories were checked at along, in time. 8.x found them by the remote."""
    make_repo(v8.work, commits=1, remote=_REMOTE)
    ids = {
        v8.wrote(_REMOTE).id,
        v8.wrote(
            _REMOTE, at=v8.work.with_name("gone"), head="d" * 40, verified=True
        ).id,
    }
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == []
    assert _seen_from(v8, v8.work) == ids


def test_a_commit_another_repository_holds_counts_against_a_remote(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=_REMOTE)
    other = v8.work.with_name("other")
    [sha, *_] = make_repo(other, commits=2, remote=None)
    v8.wrote(_REMOTE)
    v8.wrote(at=other)
    gone = v8.wrote(_REMOTE, at=v8.work.with_name("gone"), commits=(sha,))
    v8.migrate()
    v8.open()
    assert gone.id not in _seen_from(v8, v8.work) | _seen_from(v8, other)
    assert [item.memories for item in v8.left()] == [1]


def test_a_later_import_knows_the_repositories_the_store_has(v8: Upgrade) -> None:
    """The live repository's own memories have their project by then, and are
    not among the ones the report reads for the first time."""
    make_repo(v8.work, commits=1, remote=_REMOTE)
    ids = {v8.wrote(_REMOTE).id}
    v8.migrate()
    v8.open()
    ids.add(v8.wrote(_REMOTE, at=v8.work.with_name("gone")).id)
    assert v8.migrate().unfollowed == []
    assert v8.check().details["unfollowed"] == []
    v8.open()
    assert v8.left() == [] and _seen_from(v8, v8.work) == ids


@pytest.mark.parametrize("now", [None, "https://example.invalid/new/kiln.git"])
def test_the_remote_a_repository_has_now_is_the_one_that_counts(
    v8: Upgrade, now: str | None
) -> None:
    """Not the one its memories were written under."""
    make_repo(v8.work, commits=1, remote=now)
    v8.wrote(_REMOTE)
    gone = v8.work.with_name("gone")
    v8.wrote(_REMOTE, at=gone)
    assert [item.folder for item in v8.migrate().unfollowed] == [str(gone)]
    v8.open()
    assert [item.folder for item in v8.left()] == [str(gone)]


def test_a_remote_a_repository_was_given_later_counts(v8: Upgrade) -> None:
    make_repo(v8.work, commits=1, remote=_REMOTE)
    ids = {v8.wrote().id, v8.wrote(_REMOTE, at=v8.work.with_name("gone")).id}
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == [] and _seen_from(v8, v8.work) == ids


def test_a_commit_the_open_repository_does_not_hold_leads_nowhere(
    v8: Upgrade,
) -> None:
    """A store an earlier candidate gave its projects kept such a worktree
    apart by its commit, which no session will ever hold."""
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    gone = v8.work.with_name("gone")
    v8.wrote(_REMOTE, at=gone, head="d" * 40, verified=True)
    v8.migrate()
    v8.open()
    assert v8.left() == []
    git(v8.work, "remote", "add", "origin", _REMOTE)
    _seen_from(v8, v8.work)
    assert [item.folder for item in v8.left()] == [str(gone)]


def test_doctor_names_a_folder_before_any_session_has_run(v8: Upgrade) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.work.rename(v8.moved)
    named = v8.migrate().unfollowed
    assert v8.check().details["unfollowed"] == [item.to_dict() for item in named]
    v8.open()
    [now] = v8.check().details["unfollowed"]
    assert now["project"] is not None
    # A later import from the folder goes where the store keeps it.
    v8.wrote()
    v8.migrate()
    assert v8.check().details["unfollowed"] == [now]


def test_a_repository_still_in_its_place_is_not_named(v8: Upgrade) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == []


def _join(v8: Upgrade, folder: Path, target: str) -> None:
    """`bettermemory project join TARGET` in `folder`."""
    with Store.open(v8.file) as store:
        model = Membership(store, v8.identity.id)
        found = model.resolve(_place(v8, folder))
        assert found.checkout is not None
        model.declare(
            Declaration("join", "test", checkout=found.checkout, target=target)
        )


def _merge(v8: Upgrade, folder: Path, target: str) -> None:
    """The merge of TARGET into the project of `folder`, in a session there."""
    with Store.open(v8.file) as store:
        model = Membership(store, v8.identity.id)
        found = model.resolve(_place(v8, folder))
        assert found.checkout is not None
        model.declare(
            Declaration("absorb", "test", checkout=found.checkout, target=target)
        )


def _place(v8: Upgrade, folder: Path) -> Location:
    capture = location.capture(str(folder), write_token=False, use_cache=False)
    history = location.RepositoryHistory(str(folder / ".git"))
    return location.to_location(capture, machine=v8.identity.id, history=history)


def _seen_from(v8: Upgrade, folder: Path) -> set[str]:
    """The memories a session in `folder` is shown, or asked about."""
    with Store.open(v8.file) as store:
        model = Membership(store, v8.identity.id)
        found = model.resolve(_place(v8, folder))
        shown = {found.project, *found.chain, *found.candidates}
        ids = [str(r) for (r,) in store.conn.execute("SELECT record_id FROM homes")]
        homes = model.homes(ids)
        return {i for i in ids if (home := homes.get(i)) and home.project in shown}


@pytest.mark.parametrize("known_by", ["remote", "commit", "nothing"])
def test_only_what_leads_away_from_a_folder_leads_a_session_to_its_memories(
    v8: Upgrade, known_by: str
) -> None:
    """The silence above is earned: the session is shown them, or asks
    whether it is the project that holds the commit."""
    [sha] = make_repo(v8.work, commits=1, remote=None)
    kept = {v8.wrote().id}
    if known_by == "remote":
        git(v8.work, "remote", "add", "origin", _REMOTE)
        kept.add(v8.wrote(_REMOTE).id)
    elif known_by == "commit":
        kept.add(v8.wrote(head=sha, verified=True).id)
    v8.work.rename(v8.moved)
    v8.migrate()
    v8.open()
    assert _seen_from(v8, v8.moved) == (set() if known_by == "nothing" else kept)


def test_joining_one_folder_leaves_the_next_one_named(v8: Upgrade) -> None:
    """Two removed worktrees of one repository are two projects. The first
    `project join` leaves the second named; the next one takes the first
    project along, since no folder of it is left, and none is named."""
    make_repo(v8.work, commits=1, remote=None)
    first, second = v8.work.with_name("first"), v8.work.with_name("second")
    ids = {v8.wrote(at=first).id, v8.wrote(at=second).id}
    main = v8.wrote()
    assert [item.memories for item in v8.migrate().unfollowed] == [1, 1]
    v8.open()
    one, two = v8.left()
    assert one.project is not None and two.project is not None
    _join(v8, v8.work, one.project)
    assert main.id in _seen_from(v8, v8.work)
    assert v8.left() == [two]
    _join(v8, v8.work, two.project)
    assert v8.left() == []
    assert {main.id, *ids} <= _seen_from(v8, v8.work)


def test_the_merge_the_report_asks_for_takes_every_folder_and_leaves_none(
    v8: Upgrade,
) -> None:
    """Of a repository with a live worktree and two removed ones: `project
    join` in the main checkout would take it away from the live one."""
    make_repo(v8.work, commits=1, remote=None)
    live = v8.work.with_name("live")
    git(v8.work, "worktree", "add", "-q", str(live))
    ids = {v8.wrote().id, v8.wrote(at=live).id}
    for name in ("first", "second"):
        ids.add(v8.wrote(at=v8.work.with_name(name)).id)
    v8.migrate()
    v8.open()
    named = v8.left()
    assert [item.memories for item in named] == [1, 1]
    text = v8.migrate().render_text()
    assert "merge the project named beside the folder into its own" in text
    assert "project join" not in text
    for item in named:
        assert item.project is not None
        _merge(v8, v8.work, item.project)
    assert v8.left() == []
    assert _seen_from(v8, v8.work) == ids == _seen_from(v8, live)


def test_a_worktree_whose_repository_was_renamed_is_named_too(v8: Upgrade) -> None:
    """Its ``.git`` file names a directory that is gone, so no session there
    finds a repository, and its memories were found nowhere and named
    nowhere."""
    make_repo(v8.work, commits=1, remote=None)
    linked = v8.work.with_name("linked")
    git(v8.work, "worktree", "add", "-q", str(linked))
    ids = {v8.wrote().id, v8.wrote(at=linked).id}
    assert v8.migrate().unfollowed == []
    v8.work.rename(v8.moved)
    v8.file.unlink()
    assert {item.folder for item in v8.migrate().unfollowed} == {
        str(v8.work),
        str(linked),
    }
    v8.open()
    for item in v8.left():
        assert item.project is not None
        _merge(v8, v8.moved, item.project)
    assert v8.left() == []
    assert _seen_from(v8, v8.moved) == ids


@pytest.mark.parametrize(
    ("text", "gone"),
    [
        ("gitdir: ../kept\n", False),
        ("gitdir: ../none\n", True),
        ("gitdir: \n", False),
        ("something else\n", False),
    ],
)
def test_a_git_file_is_read_for_the_directory_it_names(
    tmp_path: Path, text: str, gone: bool
) -> None:
    """A submodule's names one from its own folder; one that names none is
    not known to be gone."""
    (tmp_path / "kept").mkdir()
    (tmp_path / "work").mkdir()
    (tmp_path / "work" / ".git").write_text(text, encoding="utf-8")
    assert no_repository(str(tmp_path / "work")) is gone


def test_a_name_another_device_synced_leads_no_session_here(v8: Upgrade) -> None:
    """A sync gives a project ids of its own in ``project_files``, which say
    nothing of where a folder went; the id its own file carries does."""
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.work.rename(v8.moved)
    v8.migrate()
    v8.open()
    named = v8.left()
    assert len(named) == 1
    for file_id, left in (
        *((name + "a", named) for name in SYNC_NAMES),
        ("P7:mine", []),
    ):
        with Store.open(v8.file) as store:
            store.conn.execute(
                "INSERT INTO project_files (file_id, project, evidence)"
                " VALUES (?, ?, 'test')",
                (file_id, named[0].project),
            )
        assert v8.left() == left


@pytest.mark.parametrize("since", ["commit", "remote"])
def test_what_a_checkout_learned_does_not_keep_a_project_behind(
    v8: Upgrade, since: str
) -> None:
    """The first folder's project learned a commit or a remote while the
    repository was in it. Both go on with the repository, and so do the
    memories of a project no folder of which is left."""
    make_repo(v8.work, commits=1, remote=None)
    ids = {v8.wrote(at=v8.work.with_name(name)).id for name in ("first", "second")}
    v8.migrate()
    v8.open()
    one, two = v8.left()
    assert one.project is not None and two.project is not None
    _join(v8, v8.work, one.project)
    if since == "commit":
        git(v8.work, "commit", "-q", "--allow-empty", "-m", "later")
    else:
        git(v8.work, "remote", "add", "origin", _REMOTE)
    _seen_from(v8, v8.work)
    assert v8.left() == [two]
    _join(v8, v8.work, two.project)
    assert ids <= _seen_from(v8, v8.work)
    assert v8.left() == []


def test_a_late_memory_is_named_when_its_folders_others_are_gone(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=None)
    first = v8.wrote()
    v8.work.rename(v8.moved)
    v8.migrate()
    v8.open()
    with Store.open(v8.file) as store:
        store.tombstone(first.id, reason="gone")
    assert v8.migrate().unfollowed == []
    v8.wrote()
    [item] = v8.migrate().unfollowed
    assert item.memories == 1 and item.project is not None


def test_a_folder_counts_the_memories_that_are_active_here(v8: Upgrade) -> None:
    """What was removed or forgotten here leaves the count, what a run adds
    joins it, and a folder with none left is not named."""
    make_repo(v8.work, commits=1, remote=None)
    removed, forgotten = v8.wrote(), v8.wrote()
    v8.work.rename(v8.moved)
    assert [item.memories for item in v8.migrate().unfollowed] == [2]
    v8.open()
    with Store.open(v8.file) as store:
        store.tombstone(removed.id, reason="gone")
        store.forget([forgotten.id])
    assert v8.migrate().unfollowed == []
    v8.wrote()
    v8.migrate()
    v8.open()
    v8.wrote()
    [item] = v8.migrate().unfollowed
    assert item.memories == 2 and item.project is not None


def test_what_was_removed_or_forgotten_before_any_session_is_not_counted(
    v8: Upgrade,
) -> None:
    """No record has a project yet, so the files are all that is asked."""
    make_repo(v8.work, commits=1, remote=None)
    removed, forgotten = v8.wrote(), v8.wrote()
    v8.work.rename(v8.moved)
    v8.migrate()
    with Store.open(v8.file) as store:
        store.tombstone(removed.id, reason="gone")
        store.forget([forgotten.id])
    assert v8.migrate().unfollowed == []


def test_a_commit_only_a_forgotten_memory_names_leads_nowhere(v8: Upgrade) -> None:
    [sha] = make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    known = v8.wrote(head=sha, verified=True)
    v8.work.rename(v8.moved)
    assert v8.migrate().unfollowed == []
    with Store.open(v8.file) as store:
        store.forget([known.id])
    assert v8.migrate().unfollowed == [Unfollowed(str(v8.work), 1)]
    v8.open()
    assert [item.memories for item in v8.left()] == [1]


def test_a_folder_that_holds_another_repository_now_is_still_named(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.work.rename(v8.moved)
    v8.migrate()
    v8.open()
    named = v8.left()
    assert len(named) == 1
    make_repo(v8.work, commits=1, remote=None)
    assert _seen_from(v8, v8.work) == set()
    assert v8.left() == named


def test_a_folder_version_9_knew_is_not_the_upgrades_to_name(v8: Upgrade) -> None:
    """A repository with no commit yet, joined and then deleted."""
    make_repo(v8.work, commits=0, remote=None)
    v8.wrote()
    v8.work.rename(v8.moved)
    v8.migrate()
    v8.open()
    [item] = v8.left()
    assert item.project is not None
    _join(v8, v8.moved, item.project)
    shutil.rmtree(v8.moved)
    assert v8.left() == []


def test_a_late_memory_of_a_joined_folder_is_not_named(v8: Upgrade) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.work.rename(v8.moved)
    v8.migrate()
    v8.open()
    [item] = v8.left()
    assert item.project is not None
    _join(v8, v8.moved, item.project)
    late = v8.wrote()
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == []
    assert late.id in _seen_from(v8, v8.moved)


def test_a_folder_whose_repository_came_back_is_not_named(v8: Upgrade) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.work.rename(v8.moved)
    v8.migrate()
    v8.open()
    assert len(v8.left()) == 1
    v8.moved.rename(v8.work)
    assert v8.left() == []


def test_a_memory_the_store_cannot_hold_is_in_no_count(v8: Upgrade) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    _too_large(v8, v8.wrote(attests=("README.md",), verified=True))
    v8.work.rename(v8.moved)
    report = v8.migrate()
    assert len(report.skipped) == 1
    assert [item.memories for item in report.unfollowed] == [1]
    assert report.recheck == 0


def _too_large(v8: Upgrade, memory: Memory) -> Path:
    """Its file with a number no store can hold, which 8.x read well."""
    path = v8.root / memory_filename(memory)
    text = path.read_text(encoding="utf-8")
    said = text.replace(
        "schema_version: 1", f"schema_version: 1\ncorroborations: {10**22}"
    )
    assert said != text
    path.write_bytes(said.encode("utf-8"))
    return path


def test_a_memory_checked_without_its_commit_is_told_to_ask_once_more(
    v8: Upgrade,
) -> None:
    """8.x kept no commit for a check in a repository without a remote, and
    version 9 will not call such a check current. The count is of the
    memories a run brings in, so a later run is silent."""
    [sha] = make_repo(v8.work, commits=1, remote=None)
    v8.wrote(attests=("README.md",), verified=True)
    v8.wrote(attests=("README.md",), head=sha, verified=True)
    v8.wrote(claims=("path-present:README.md",), verified=True)
    v8.wrote(cites=", see `README.md`", verified=True)
    v8.wrote(cites=", see `docs/none.md`", verified=True)
    v8.wrote(attests=("/etc/hosts",), verified=True)
    link = v8.work.with_name("link")
    if sys.platform == "win32":  # links need a privilege there
        link = v8.work
    else:
        link.symlink_to(v8.work)
    v8.wrote(attests=(str(link / "README.md"),), verified=True)
    v8.wrote(attests=("README.md",))
    v8.wrote(verified=True)
    v8.wrote()
    report = v8.migrate()
    assert (report.recheck, report.recheck_moved) == (4, 0)
    text = report.render_text()
    assert "until it is verified once more" in text and "go on asking" not in text
    assert v8.migrate().recheck == 0


def test_a_check_from_a_folder_that_is_gone_is_not_promised_to_settle(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote(attests=("README.md",), verified=True)
    v8.wrote(cites=", see `README.md`", verified=True)
    v8.wrote(attests=("/etc/hosts",), verified=True)
    v8.wrote(verified=True)
    v8.work.rename(v8.moved)
    report = v8.migrate()
    assert (report.recheck, report.recheck_moved) == (3, 3)
    assert "3 of them from a folder that is no repository now" in report.render_text()
    assert report.to_dict()["recheck_moved"] == 3


# ---------------------------------------------------------------------------
# What still waits in the 8.x files
# ---------------------------------------------------------------------------


def test_doctor_warns_of_memories_an_unfinished_import_left_behind(v8: Upgrade) -> None:
    """An earlier candidate stopped in its import left an empty store, and a
    session wrote to it: the store holds a record, so it is served."""
    waiting = [v8.wrote(), v8.wrote()]
    with Store.create(v8.file) as store:
        store.put_memory(waiting[0].model_copy(update={"id": generate_ulid()}))
    check = v8.check()
    assert check.status == "warn"
    assert check.summary.startswith("2 memories")
    assert "never imported" in check.summary
    assert "bettermemory migrate v8" in (check.remedy or "")
    assert check.details["waiting"] == sorted(memory_filename(m) for m in waiting)
    v8.migrate()
    v8.open()
    assert v8.check().status == "ok"


def test_doctor_warns_of_what_a_version_8_session_wrote_after_the_import(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.migrate()
    v8.open()
    assert v8.check().status == "ok"
    late = v8.wrote()
    check = v8.check()
    assert check.status == "warn" and "after the import" in check.summary
    assert check.details["waiting"] == [memory_filename(late)]


def test_doctor_counts_no_memory_the_store_removed_forgot_or_cannot_read(
    v8: Upgrade,
) -> None:
    removed, forgotten = v8.wrote(), v8.wrote()
    v8.migrate()
    with Store.open(v8.file) as store:
        store.tombstone(removed.id, reason="gone")
        store.forget([forgotten.id])
    (v8.root / f"torn-{generate_ulid().lower()}.md").write_bytes(b"---\nid: \xff")
    (v8.root / "README.md").write_text("A page of somebody's.\n", encoding="utf-8")
    assert v8.check().status == "ok"


def test_doctor_asks_for_no_import_of_what_an_earlier_candidate_pruned(
    v8: Upgrade,
) -> None:
    """Its log still holds the record and no table does. The import doctor
    asked for brought it back."""
    pruned = v8.wrote()
    v8.wrote()
    v8.migrate()
    v8.open()
    with Store.open(v8.file) as store:
        store.tombstone(pruned.id, reason="wrong")
        store.delete_tombstone(pruned.id)
    assert v8.check().status == "ok"
    v8.migrate()
    with Store.open(v8.file) as store:
        assert not store.has_memory(pruned.id)


def test_doctor_tries_the_files_until_one_can_be_stored(
    v8: Upgrade, monkeypatch: pytest.MonkeyPatch
) -> None:
    v8.wrote()
    v8.migrate()
    v8.open()
    monkeypatch.setattr("bettermemory.doctor_upgrade._TRIED", 2)
    for _ in range(5):
        _too_large(v8, v8.wrote())
    check = v8.check()
    assert check.status == "ok" and len(check.details["left_out"]) == 5
    v8.wrote()
    assert v8.check().status == "warn"


def test_doctor_does_not_warn_for_ever_of_what_the_import_refused(
    v8: Upgrade,
) -> None:
    v8.wrote()
    refused = _too_large(v8, v8.wrote())
    v8.migrate()
    v8.open()
    check = v8.check()
    assert check.status == "ok"
    assert check.details["left_out"] == [refused.name] and not check.details["waiting"]
    assert "`bettermemory migrate v8` says why" in check.summary
    late = v8.wrote()
    later = _too_large(v8, v8.wrote())
    os.chmod(refused, 0o600)
    check = v8.check()
    assert check.status == "warn"
    assert check.details["waiting"] == [memory_filename(late)]
    assert check.details["left_out"] == sorted([refused.name, later.name])
    v8.migrate()
    v8.open()
    assert v8.check().status == "ok"


def test_doctor_warns_of_every_file_when_there_is_no_room_to_try_one(
    v8: Upgrade, monkeypatch: pytest.MonkeyPatch
) -> None:
    v8.wrote()
    v8.migrate()
    late = v8.wrote()

    def full(*_args: object, **_kwargs: object) -> None:
        raise OSError(28, "No space left on device")

    monkeypatch.setattr("bettermemory.migrate_v8.refused", full)
    assert v8.check().details["waiting"] == [memory_filename(late)]


def test_doctor_warns_of_an_old_file_put_there_after_the_import(v8: Upgrade) -> None:
    """A file copied in with its times kept is as new to the store as any."""
    v8.wrote()
    v8.migrate()
    path = v8.root / memory_filename(v8.wrote())
    os.utime(path, (1_600_000_000, 1_600_000_000))
    assert v8.check().details["waiting"] == [path.name]


def test_doctor_knows_the_import_of_another_folder_from_one_of_these_files(
    v8: Upgrade, tmp_path: Path
) -> None:
    memory = v8.wrote()
    other = tmp_path / "other"
    other.mkdir()
    twin = memory.model_copy(update={"id": generate_ulid()})
    (other / memory_filename(twin)).write_bytes(render_memory(twin))
    migrate(other, v8.file)
    check = v8.check()
    assert check.details["waiting"] == [memory_filename(memory)]
    assert "never imported" in check.summary


def test_doctor_leaves_a_bundles_store_alone(v8: Upgrade) -> None:
    v8.wrote()
    v8.migrate()
    bundle = Path(create_backup(v8.file)["bundle"])
    ctx = doctor._Context(cwd=None, directory=bundle)
    doctor.check_store(ctx)
    assert doctor.check_upgrade(ctx).summary.startswith("not checked")


def test_doctor_leaves_a_store_that_does_not_open_to_its_own_check(
    v8: Upgrade,
) -> None:
    assert v8.check().status == "ok"
    v8.file.write_bytes(b"not a database, but long enough to be read as one" * 40)
    assert v8.check().summary.startswith("not checked")


def test_a_copy_without_the_hidden_files_is_an_8x_store_all_the_same(
    v8: Upgrade,
) -> None:
    """`cp dir/*` leaves the event log and the removed records behind, and the
    memories' names are all that tells: 8.x writes the id in lower case."""
    memory = v8.wrote()
    (v8.root / TOMBSTONE_DIR).rmdir()
    name = memory_filename(memory)
    assert memory.id.lower() in name
    assert is_v8_memory_name(name) and holds_v8_files(v8.root)


@pytest.mark.parametrize(
    "name",
    ["notes.md", "-.md", ".md", "a-01m3dkqk58cthcc16kv6s5w7a.md", "a-" + "ſ" * 26],
)
def test_a_page_of_someone_elses_is_none(name: str) -> None:
    assert not is_v8_memory_name(name)
