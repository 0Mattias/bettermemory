"""What an upgrade from 8.x cannot follow to where it is now, and what still
waits in the 8.x files: the report of `migrate v8` and doctor's `upgrade`
check.

8.x found a memory by its folder. Version 9 needs a remote or a commit, and a
repository that had no remote gave 8.x neither, so a folder that moved before
the upgrade leaves its memories where no search finds them. That has to be
said, with the command that brings them back, and only of a folder nothing
else leads away from.
"""

from __future__ import annotations

import shutil
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from bettermemory import doctor, location
from bettermemory.config import Config
from bettermemory.machine import MachineIdentity, open_machine
from bettermemory.membership import Declaration, Membership
from bettermemory.membership_migrate import ensure_migrated
from bettermemory.migrate_v8 import MigrationReport, migrate
from bettermemory.migrate_v8_moved import Unfollowed, from_store
from bettermemory.mirror import render_memory
from bettermemory.mirror_format import TOMBSTONE_DIR, memory_filename
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.origin import Origin
from bettermemory.store import STORE_FILENAME, Store
from bettermemory.store_schema import holds_v8_files, is_v8_memory_name

from .test_membership_migration import make_repo, neutral_git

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
            body=f"The kiln note number {self._day}.\n",
            origin=Origin(cwd=folder, repo=repo, worktree_root=folder),
            verified_head=head,
            verified_paths=list(attests),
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
        return real

    def open(self) -> None:
        """What the first session does: every record gets its project."""
        with Store.open(self.file) as store:
            ensure_migrated(store, self.identity, config=Config())

    def left(self) -> list[Unfollowed]:
        with Store.open(self.file, read_only=True) as store:
            return from_store(store)

    def check(self) -> doctor.Check:
        ctx = doctor._Context(cwd=None, directory=self.root)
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
    assert "bettermemory project list" in text and "bettermemory project join" in text

    v8.open()
    [now] = v8.left()
    assert (now.folder, now.memories) == (str(v8.work), 2)
    assert now.project is not None
    again = v8.migrate()
    assert again.unfollowed == [now]
    assert f"bettermemory project join {now.project}" in again.render_text()
    check = v8.check()
    assert check.status == "ok"
    assert f"bettermemory project join {now.project}" in check.summary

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


@pytest.mark.parametrize("known_by", ["remote", "commit", "neighbour"])
def test_a_folder_something_leads_away_from_is_not_named(
    v8: Upgrade, known_by: str
) -> None:
    """A session in the repository's new place finds these by itself."""
    [sha] = make_repo(v8.work, commits=1, remote=None)
    if known_by == "remote":
        v8.wrote(_REMOTE)
    elif known_by == "commit":
        v8.wrote(head=sha, verified=True)
    else:
        v8.wrote()
        v8.wrote(_REMOTE)
    v8.work.rename(v8.moved)
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == []


def test_a_repository_still_in_its_place_is_not_named(v8: Upgrade) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    assert v8.migrate().unfollowed == []
    v8.open()
    assert v8.left() == []


def test_a_memory_checked_without_its_commit_is_told_to_ask_once_more(
    v8: Upgrade,
) -> None:
    """8.x kept no commit for a check in a repository without a remote, and
    version 9 will not call such a check current. The count is of the
    memories a run brings in, so a later run is silent."""
    [sha] = make_repo(v8.work, commits=1, remote=None)
    v8.wrote(attests=("README.md",), verified=True)
    v8.wrote(attests=("README.md",), head=sha, verified=True)
    v8.wrote(verified=True)
    v8.wrote()
    report = v8.migrate()
    assert report.recheck == 1
    assert "until it is verified once more" in report.render_text()
    assert v8.migrate().recheck == 0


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
    assert v8.check().status == "ok"


def test_doctor_warns_of_what_a_version_8_session_wrote_after_the_import(
    v8: Upgrade,
) -> None:
    make_repo(v8.work, commits=1, remote=None)
    v8.wrote()
    v8.migrate()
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
