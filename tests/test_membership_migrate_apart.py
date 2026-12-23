"""The migration of design 8.6 where another repository stood at a live root:
its records are never homed in the one there now.

Each store holds records as 8.x recorded them, their root one path. The
repository they were written in is moved away and another one made in its
place, or stays and changes its remote. What decides is what the records name,
their remote and the commits their verifications recorded, and whether the git
directory there now was there when they were written.
"""

from __future__ import annotations

import dataclasses
import os
import shutil
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import location
from bettermemory import membership_migrate as mm
from bettermemory.machine import MachineIdentity, open_machine
from bettermemory.membership import Membership
from bettermemory.membership_migrate import MigrationReport, migrate
from bettermemory.membership_migrate_leaves import (
    _by_repository,
    _made_at,
    _Record,
    _same_name,
    _told_apart,
)
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.origin import Origin
from bettermemory.store import Store

from .test_membership_migration import git, make_repo, neutral_git

__all__ = ["neutral_git"]
pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_NOW = datetime.fromtimestamp(1_800_000_000, tz=timezone.utc)
_THEN = datetime.fromtimestamp(1_700_000_000, tz=timezone.utc)
_OLD = "https://example.invalid/acme/old.git"
_NEW = "https://example.invalid/other/new.git"


class World:
    def __init__(self, tmp: Path) -> None:
        self.tmp = tmp
        self.root = tmp / "work" / "client"
        self.moved = tmp / "work" / "archive-old"
        self.identity: MachineIdentity = open_machine(tmp / "state")
        self.store = Store.create(tmp / "store" / "memory.sqlite")
        self._day = 0

    def memory(
        self,
        repo: str | None = None,
        *,
        head: str | None = None,
        cited: tuple[str, ...] = (),
        root: Path | None = None,
        day: int | None = None,
    ) -> str:
        """A memory written at the root, each a day after the last, or on the
        `day` given."""
        when = self._next_day() if day is None else _THEN + timedelta(days=day)
        at = str(root or self.root)
        memory = Memory(
            id=generate_ulid(),
            created=when,
            updated=when,
            scopes=["tools"],
            confidence=Confidence.MEDIUM,
            source=Source.EXPLICIT,
            body=f"memory {self._day}\n",
            origin=Origin(cwd=at, repo=repo, worktree_root=at),
            verified_head=head,
            verified_commits=list(cited),
        )
        self.store.put_memory(memory)
        return memory.id

    def migrate(self) -> MigrationReport:
        report = migrate(self.store, self.identity, now=lambda: _NOW)
        assert self.store.log_verify()["status"] == "ok"
        return report

    def home(self, record: str) -> str:
        [row] = self.store.membership_rows("homes", where={"record_id": record})
        return str(row["project"])

    def opened(self, path: Path) -> tuple[str | None, str]:
        """The project a session opened at `path` joins, and its line."""
        capture = location.capture(str(path), write_token=False, use_cache=False)
        history = location.RepositoryHistory(str(path / ".git"))
        here = location.to_location(capture, machine=self.identity.id, history=history)
        found = Membership(self.store, self.identity.id).resolve(here)
        return found.project, "\n".join(map(str, found.lines))

    def _next_day(self) -> datetime:
        self._day += 1
        return _THEN + timedelta(days=self._day)

    def dated(self, repo: Path) -> None:
        """Date a repository to the day it is now here, by the files git
        init wrote: its records are written on the days after."""
        at = self._next_day().timestamp()
        for name, *_rest in location._init_stamps(str(repo / ".git")):
            os.utime(repo / ".git" / name, (at, at))

    def replaced(self, *, old: str | None = _OLD, new: str | None = _NEW) -> list[str]:
        """The old repository made, its commits returned."""
        self.renew = new
        shas = make_repo(self.root, commits=2, remote=old)
        self.dated(self.root)
        return shas

    def replace(self) -> list[str]:
        self.root.rename(self.moved)
        shas = make_repo(self.root, commits=2, remote=self.renew)
        self.dated(self.root)
        return shas


@pytest.fixture
def world(tmp_path: Path) -> Iterator[World]:
    made = World(tmp_path.resolve())
    yield made
    made.store.close()


@pytest.mark.parametrize("new", [_NEW, None])
@pytest.mark.parametrize("verified", [True, False])
def test_an_old_projects_memories_do_not_enter_the_repository_in_its_place(
    world: World, new: str | None, verified: bool
) -> None:
    shas = world.replaced(new=new)
    memories = [
        world.memory(_OLD, head=shas[-1] if verified else None),
        world.memory(_OLD),
    ]
    world.replace()
    report = world.migrate()
    [root] = report.roots
    assert (root.state, root.rule) == (mm.REPLACED, "migration:none")
    assert root.memories == 2 and not report.proposals
    [project] = {world.home(m) for m in memories}
    here, line = world.opened(world.root)
    assert here not in (None, project)
    # The new repository's first sight says what was here, and the way back.
    assert f"bettermemory project join {project}" in line
    # Opened where it is now, the old project has them; by its remote alone,
    # which a copy names too, the session is asked.
    there, line = world.opened(world.moved)
    assert there == project if verified else f"({project}): names its remote" in line


def test_the_old_project_live_elsewhere_takes_them(world: World) -> None:
    """The moved repository has records of its own in the same store."""
    shas = world.replaced()
    old = world.memory(_OLD, head=shas[0])
    world.replace()
    there = world.memory(_OLD, root=world.moved)
    report = world.migrate()
    assert sorted(r.rule for r in report.roots) == [
        "migration:lineage",
        "migration:live:new",
    ]
    assert world.home(old) == world.home(there) == world.opened(world.moved)[0]
    assert world.opened(world.root)[0] != world.home(old)


def test_a_folder_both_projects_wrote_in_keeps_each_ones_apart(world: World) -> None:
    shas = world.replaced()
    old = [world.memory(_OLD, head=shas[-1]), world.memory(None), world.memory(_OLD)]
    fresh = world.replace()
    new = [world.memory(_NEW), world.memory(None), world.memory(None, head=fresh[0])]
    report = world.migrate()
    assert sorted((r.state, r.memories) for r in report.roots) == [
        (mm.LIVE, 3),
        (mm.REPLACED, 3),
    ]
    [theirs], [ours] = {world.home(m) for m in old}, {world.home(m) for m in new}
    assert theirs != ours
    assert world.opened(world.root)[0] == ours
    assert world.opened(world.moved)[0] == theirs


def test_later_records_go_where_the_first_run_put_theirs(world: World) -> None:
    """Files 8.x wrote earlier turned up, a version 8 session wrote on, and
    the migration ran again. Then the folder is gone, and what was there last
    keeps its records."""
    shas = world.replaced()
    old = world.memory(_OLD, head=shas[-1])
    world.replace()
    new = world.memory(_NEW)
    world.migrate()
    more_old, more_new = world.memory(_OLD, day=2), world.memory(_NEW)
    projects = world.store.membership_rows("projects")
    world.migrate()
    assert world.home(more_old) == world.home(old)
    assert world.home(more_new) == world.home(new) != world.home(old)
    world.root.rename(world.tmp / "elsewhere")
    last = world.memory(_NEW)
    world.migrate()
    assert world.home(last) == world.home(new)
    assert world.store.membership_rows("projects") == projects


def test_a_project_version_9_already_knew_there_takes_them(world: World) -> None:
    """A version 9 session registered the old repository, and one the new;
    the 8.x records come in after."""
    world.replaced()
    old_project = world.opened(world.root)[0]
    world.replace()
    new_project = world.opened(world.root)[0]
    assert new_project != old_project
    old = world.memory(_OLD, day=1)
    [root] = world.migrate().roots
    assert (world.home(old), root.rule) == (old_project, "migration:view")
    assert world.opened(world.root)[0] == new_project


def test_a_repository_renamed_since_keeps_its_memories(world: World) -> None:
    """Its remote changed; one memory's commit says it is the same one, and
    speaks for the others that name the old remote."""
    shas = world.replaced()
    memories = [world.memory(_OLD), world.memory(_OLD, cited=(shas[0][:10],))]
    git(world.root, "remote", "set-url", "origin", _NEW)
    memories.append(world.memory(_NEW))
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    assert {world.home(m) for m in memories} == {world.opened(world.root)[0]}


def test_a_renamed_repository_keeps_records_that_name_no_commit(world: World) -> None:
    """8.x wrote a commit on a verified memory alone: without one, that the
    git directory was there first says the repository was renamed."""
    world.replaced()
    memories = [world.memory(_OLD), world.memory(None), world.memory(_OLD)]
    git(world.root, "remote", "set-url", "origin", _NEW)
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    git(world.root, "remote", "remove", "origin")
    memories.append(world.memory(_OLD))
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    assert {world.home(m) for m in memories} == {world.opened(world.root)[0]}


def test_a_repository_that_rewrote_its_own_commits_keeps_its_records(
    world: World,
) -> None:
    """The HEAD a memory was verified at was amended away and collected."""
    world.replaced(old=None)
    memory = world.memory(None, head="a" * 40)
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    assert world.home(memory) == world.opened(world.root)[0]


def test_a_clone_made_again_from_another_host_keeps_its_records(world: World) -> None:
    """The folder was cloned anew, after its records, from where the project
    moved to: the same owner and name."""
    world.replaced(old=_OLD, new="git@gitlab.invalid:Acme/old.git")
    memory = world.memory(_OLD)
    world.replace()
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    assert world.home(memory) == world.opened(world.root)[0]


def test_a_renamed_repository_keeps_what_was_verified_on_a_lost_branch(
    world: World,
) -> None:
    """Squash-merged, deleted and collected, then the repository was renamed:
    the commit is gone, and no record that names the old remote is older than
    the repository."""
    world.replaced()
    memories = [world.memory(_OLD), world.memory(_OLD, head="a" * 40)]
    git(world.root, "remote", "set-url", "origin", _NEW)
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    assert {world.home(m) for m in memories} == {world.opened(world.root)[0]}


def test_an_older_repository_moved_onto_the_path_takes_no_ones_records(
    world: World,
) -> None:
    """Made while the first one was still in use elsewhere: the first one's
    records from before it was made speak for the later ones."""
    world.replaced()
    memories = [world.memory(_OLD)]
    other = world.tmp / "work" / "client-2"
    make_repo(other, commits=1, remote=_NEW)
    world.dated(other)
    memories += [world.memory(_OLD), world.memory(_OLD, head="a" * 40)]
    world.root.rename(world.moved)
    other.rename(world.root)
    [root] = world.migrate().roots
    assert (root.state, root.memories) == (mm.REPLACED, 3)
    assert world.opened(world.root)[0] not in {world.home(m) for m in memories}


def test_what_an_old_repository_wrote_last_does_not_go_to_the_new_one(
    world: World,
) -> None:
    """No remote and no commit on its last two; the next record that tells
    is the new repository's own."""
    shas = world.replaced(old=None)
    old = [world.memory(None, head=shas[-1]), world.memory(None), world.memory(None)]
    world.replace()
    new = world.memory(_NEW)
    world.migrate()
    [theirs] = {world.home(m) for m in old}
    assert theirs != world.home(new) == world.opened(world.root)[0]


def test_a_worktree_made_again_keeps_its_records(world: World) -> None:
    """The repository was renamed and its worktree removed and added again at
    the same path: the worktree is newer than its records, not the
    repository."""
    main = world.tmp / "work" / "main"
    make_repo(main, commits=2, remote=_NEW)
    world.dated(main)
    memories = [world.memory(_OLD), world.memory(None, head="a" * 40)]
    git(main, "worktree", "add", "-q", "-b", "topic", str(world.root))
    made = _THEN.timestamp()
    born = str(int(made * 1_000_000_000))

    def capture(*args: Any, **kwargs: Any) -> location.Capture:
        """The repository's birth, which no test can set, as if it were older
        than the records."""
        cap = real(*args, **kwargs)
        assert cap.common_object_key is not None
        key = (*cap.common_object_key[:2], born)
        return dataclasses.replace(cap, common_object_key=key)

    real = location.capture
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(location, "capture", capture)
        [root] = world.migrate().roots
        assert root.state == mm.LIVE
        assert {world.home(m) for m in memories} == {root.project}


def test_the_remote_a_repository_was_started_from_joins_nobody(world: World) -> None:
    """Cloned from a starter that was given its own remote after its first
    memory: another clone of the starter is not this project."""
    shas = world.replaced()
    secret = world.memory(_OLD, head=shas[-1])
    git(world.root, "remote", "set-url", "origin", _NEW)
    world.migrate()
    remotes = world.store.membership_rows("project_remotes")
    assert {str(row["remote_key"]) for row in remotes} == {"example.invalid/other/new"}
    another = world.tmp / "work" / "client-2"
    git(world.tmp, "clone", "-q", str(world.root), str(another))
    git(another, "remote", "set-url", "origin", _OLD)
    assert world.opened(another)[0] != world.home(secret)


def test_two_repositories_that_stood_there_before_are_kept_apart(world: World) -> None:
    """Three clients in turn at one path, the last one's records there too or
    not; a later run puts each one's where the first put them."""
    third = "https://example.invalid/third/three.git"
    world.replaced(old=third, new=_OLD)
    one = [world.memory(None), world.memory(third)]
    world.replace()
    world.moved, world.renew = world.tmp / "work" / "archive-2", _NEW
    two = [world.memory(_OLD), world.memory(None)]
    world.replace()
    report = world.migrate()
    assert [(r.state, r.memories) for r in report.roots] == [(mm.REPLACED, 2)] * 2
    [first], [second] = {world.home(m) for m in one}, {world.home(m) for m in two}
    assert first != second
    # The line a new repository gets at its first sight names the last one.
    here, line = world.opened(world.root)
    assert here not in (first, second)
    assert f"bettermemory project join {second}" in line
    projects = world.store.membership_rows("projects")
    more = [world.memory(third, day=2), world.memory(_OLD, day=5), world.memory(_NEW)]
    report = world.migrate()
    assert [world.home(m) for m in more] == [first, second, here]
    assert world.store.membership_rows("projects") == projects


def test_an_abbreviation_of_a_few_digits_is_no_evidence(world: World) -> None:
    """Any large repository holds some object of four digits."""
    world.replaced()
    memory = world.memory(_OLD)
    fresh = world.replace()
    cited = world.memory(_OLD, cited=(fresh[0][:4],))
    git(world.root, "commit", "-q", "--allow-empty", "-m", "later")
    world.dated(world.root)
    [root] = world.migrate().roots
    assert root.state == mm.REPLACED
    assert world.home(memory) == world.home(cited) != world.opened(world.root)[0]


def test_another_remote_of_the_repository_is_its_own(world: World) -> None:
    world.replaced(old=_NEW)
    git(world.root, "remote", "add", "upstream", _OLD)
    world.memory(_OLD)
    [root] = world.migrate().roots
    assert root.state == mm.LIVE


def test_a_repository_without_a_remote_is_told_by_its_commits(world: World) -> None:
    shas = world.replaced(old=None, new=None)
    old = world.memory(None, head=shas[-1])
    fresh = world.replace()
    new = world.memory(None, head=fresh[-1])
    world.migrate()
    assert world.home(old) != world.home(new) == world.opened(world.root)[0]


def test_records_that_name_nothing_stay_as_8x_had_them(world: World) -> None:
    """No remote and no commit: nothing says which repository wrote them, and
    8.x showed them to the one there."""
    world.replaced(old=None, new=None)
    memory = world.memory(None)
    world.replace()
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    assert world.home(memory) == world.opened(world.root)[0]


def test_a_shallow_clone_does_not_disown_a_commit_it_lacks(world: World) -> None:
    source = world.tmp / "source"
    shas = make_repo(source, commits=3)
    world.root.parent.mkdir(parents=True)
    git(world.tmp, "clone", "-q", "--depth", "1", source.as_uri(), str(world.root))
    git(world.root, "remote", "remove", "origin")
    memory = world.memory(None, head=shas[0])
    [root] = world.migrate().roots
    assert root.state == mm.LIVE
    assert world.home(memory) == world.opened(world.root)[0]


def test_a_dry_run_reports_the_same_roots_and_writes_nothing(world: World) -> None:
    shas = world.replaced()
    world.memory(_OLD, head=shas[-1])
    world.replace()
    world.memory(_NEW)
    dry = migrate(world.store, world.identity, now=lambda: _NOW, dry_run=True)
    assert not world.store.membership_rows("homes")
    real = world.migrate()
    assert dry.roots == real.roots and dry.homes_by_rule == real.homes_by_rule


def _rec(day: int, *, strong: str = "", weak: str = "") -> _Record:
    when = f"2026-01-{day:02}T00:00:00Z"
    return _Record(
        id=f"r{day}",
        kind="memory",
        table="memories",
        origin=None,
        first=when,
        last=when,
        strong={strong} if strong else set(),
        weak={weak} if weak else set(),
    )


def _told(
    recs: list[_Record],
    keys: list[str | None],
    remotes: set[str],
    held: set[str],
    *,
    whole: bool = True,
    made: str | None = "2026-01-20",
    placed: str | None = None,
) -> tuple[list[str], list[str]]:
    here, apart = _told_apart(
        recs, keys, remotes, held, whole=whole, made=made, placed=placed or made
    )
    return [r.id for r in here], [r.id for r in apart]


def test_a_record_that_names_nothing_goes_by_when_it_was_written() -> None:
    recs = [_rec(1), _rec(2, strong="a" * 40), _rec(3), _rec(4)]
    keys = [None, None, "k", None]
    told = ["r1", "r2", "r3", "r4"]
    assert _told(recs, keys, {"n"}, set()) == ([], told)
    assert _told(recs, [*keys[:3], "n"], {"n"}, set()) == (told[3:], told[:3])
    # One written since the repository was made tells nothing of the others.
    late = [*recs[:3], _rec(9), _rec(25)]
    assert _told(late, [None, None, "k", None, "n"], {"n"}, set()) == (
        ["r25"],
        ["r1", "r2", "r3", "r9"],
    )
    assert _told(recs, [None, "n", "k", None], {"n"}, set()) == (told[:2], told[2:])
    assert _told(recs, keys, {"n"}, set(), made="2026-01-04") == (told[3:], told[:3])
    # With the repository there from the second day, only what a first day's
    # neighbour names is left to tell the first by.
    assert _told(recs, keys, {"n"}, set(), made="2026-01-02") == (
        ["r1", "r2", "r3", "r4"],
        [],
    )


def test_only_a_whole_verified_head_disowns_a_record() -> None:
    """A cited commit can be another repository's, an abbreviation names no
    object it is sure of, a shallow clone lacks commits it had, and a commit
    since the repository was made was its own."""
    full = "a" * 40
    for rec, kept in (
        (_rec(1, weak=full), {}),
        (_rec(1, strong="abcdef1"), {}),
        (_rec(1, strong=full), {"whole": False}),
        (_rec(1, strong=full), {"made": "2026-01-01"}),
    ):
        assert _told([rec], [None], set(), set(), **kept) == (["r1"], [])
    rec = _rec(1, strong=full)
    assert _told([rec], [None], set(), set()) == ([], ["r1"])
    assert _told([rec], [None], set(), set(), made=None) == ([], ["r1"])
    assert _told([rec], ["k"], set(), {full}) == (["r1"], [])


def test_another_remote_is_a_rename_only_where_the_repository_was_there() -> None:
    old, new = "h.x/a/old", {"h.x/a/new"}
    lost = _rec(5, strong="a" * 40)
    assert _told([_rec(5)], [old], new, set(), made="2026-01-05") == (["r5"], [])
    assert _told([_rec(5)], [old], new, set(), made="2026-01-06") == ([], ["r5"])
    assert _told([_rec(5)], [old], new, set(), made=None) == ([], ["r5"])
    assert _told([lost], [old], new, set(), made="2026-01-01") == (["r5"], [])
    # The records of one remote stay together, at whatever host it is named.
    both: list[str | None] = ["w.x/a/old", old]
    told = _told([_rec(5), _rec(7)], both, new, set(), made="2026-01-06")
    assert told == ([], ["r5", "r7"])
    # A worktree younger than its repository: only a commit it lacks tells.
    for rec, placed, here in (
        (_rec(5), "2026-01-06", True),
        (lost, "2026-01-05", True),
        (lost, "2026-01-06", False),
    ):
        told = _told([rec], [old], new, set(), made="2026-01-01", placed=placed)
        assert told == ((["r5"], []) if here else ([], ["r5"]))


def test_one_name_at_two_hosts_is_one_repository() -> None:
    assert _same_name("github.com/acme/app", "github-work/acme/app")
    assert not _same_name("github.com/acme/app", "github.com/me/app")
    assert not _same_name("a.example/app", "b.example/app")
    assert _same_name("a.example/app", "a.example/app")
    assert not _same_name("local:/x/acme/app", "github.com/acme/app")
    assert _same_name("local:/x/app", "local:/x/app")


def test_the_records_told_apart_go_by_the_repository_they_name() -> None:
    sha, other = "a" * 40, "b" * 40
    recs = [
        _rec(1),
        _rec(2, weak=sha),
        _rec(3),
        _rec(4),
        _rec(5, strong=sha),
        _rec(6, weak=other[:4]),
        _rec(7),
        _rec(8),
    ]
    keys = [None, "h/a/one", None, "h/a/two", "h/a/was", "h/a/two", "g/a/two", None]
    groups = _by_repository(recs, keys)
    assert [[r.id for r in g] for g in groups] == [
        ["r3", "r4", "r6", "r7", "r8"],
        ["r1", "r2", "r5"],
    ]
    assert _by_repository(recs, [None] * 8) == [recs]


def test_when_a_repository_was_made_is_its_earliest_trace() -> None:
    def ns(day: int) -> int:
        at = datetime(2026, 1, day, 3, 4, 5, 600_000, tzinfo=timezone.utc)
        return int(at.timestamp() * 1e9)

    def stamp(at: int) -> tuple[object, ...]:
        return ("description", 1, at, 2, 3)

    assert (
        _made_at([str(ns(3)), None], [stamp(ns(2)), stamp(ns(4))])
        == "2026-01-02T03:04:05"
    )
    assert _made_at([str(ns(5)), str(ns(1))], [stamp(ns(2))]) == "2026-01-01T03:04:05"
    # Some tools write files with no real date.
    assert _made_at([], [stamp(0), stamp(1_000_000_000)]) is None
    assert _made_at([str(10**30)], []) is None
