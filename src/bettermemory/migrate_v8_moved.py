"""The repositories an upgrade from 8.x cannot follow to where they are now.

8.x found a memory by the folder it was written in, or by the remote its
repository named. Version 9 knows a repository by its remote and by the
commits its memories were checked at (`membership_migrate`), so one that was
moved or renamed is found again as soon as a session opens in it. A
repository with no remote gave 8.x neither: once its folder is gone, a removed
worktree's among them, nothing in the store says where it went. Its memories are kept, as a project of their
own with no folder, and no search from the repository's new place finds them
until ``bettermemory project join`` says the two are one.

Only the person who moved it knows, so both readers here only name the
folders: `from_records` before the store has given the records their projects,
for the migration's report, and `from_store` after, for a later run's report
and for `doctor`.
"""

from __future__ import annotations

import contextlib
import json
import os
from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from . import location
from ._location_probe import path_gone
from ._paths import norm
from .membership_records import _FULL_SHA

if TYPE_CHECKING:
    from .origin_model import Origin
    from .store import Store


@dataclass(frozen=True)
class Unfollowed:
    """A folder 8.x wrote `memories` memories in that is no repository now,
    and that nothing on record leads away from. `project` is the project the
    store keeps them in, None before it has given them one."""

    folder: str
    memories: int
    project: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "folder": self.folder,
            "memories": self.memories,
            "project": self.project,
        }

    def line(self) -> str:
        count = f"{self.memories} memor{'y' if self.memories == 1 else 'ies'}"
        kept = "" if self.project is None else f", kept as project {self.project}"
        return f"{self.folder}: {count}{kept}"


@dataclass(frozen=True)
class Written:
    """What a record says of the repository it was written in; `counts` for
    an active memory, which a search would look for."""

    id: str
    origin: Origin | None
    verified_head: str | None = None
    counts: bool = False


def _no_repository(folder: str) -> bool:
    """Whether the disk answers that `folder` is no repository's top level.
    A folder that cannot be read may be one."""
    for path in (folder, os.path.join(folder, ".git")):
        try:
            os.stat(path)
        except (OSError, ValueError) as exc:
            return path_gone(exc)
    return False


def _full(commit: str | None) -> bool:
    """Whether `commit` is one the store keeps as a witness of a project."""
    return commit is not None and bool(_FULL_SHA.fullmatch(commit.strip().lower()))


def from_records(records: Iterable[Written]) -> list[Unfollowed]:
    """The folders no longer there whose records name no remote and no
    commit, the most memories first."""
    memories: dict[str, int] = {}
    led_away: set[str] = set()
    for record in records:
        root = None if record.origin is None else record.origin.worktree_root
        if record.origin is None or not root:
            continue
        folder = norm(root)
        if _full(record.verified_head) or location.remote_key(
            record.origin.repo, folder
        ):
            led_away.add(folder)
        memories[folder] = memories.get(folder, 0) + record.counts
    return _sorted(
        Unfollowed(folder, count)
        for folder, count in memories.items()
        if count and folder not in led_away and _no_repository(folder)
    )


def _values(store: Store, table: str, column: str) -> set[str]:
    return {str(r[0]) for r in store.conn.execute(f"SELECT {column} FROM {table}")}


def _joined(store: Store) -> Iterator[tuple[str, str]]:
    """Every (checkout, project) a declaration or a commit ever joined."""
    for (text,) in store.conn.execute(
        "SELECT payload FROM log WHERE kind = 'resolution_joined'"
    ):
        with contextlib.suppress(ValueError, KeyError, TypeError):
            row = json.loads(text)
            yield str(row["checkout"]), str(row["project"])


def from_store(store: Store, *, empty: bool = False) -> list[Unfollowed]:
    """The projects the upgrade left with active memories and no folder: every
    checkout of one is a folder 8.x wrote in and no session has opened since,
    and it has no remote, commit or project file of its own that another
    checkout could be known by. With `empty`, the ones no active memory is
    left in too."""
    conn = store.conn
    tables = {
        str(r[0])
        for r in conn.execute("SELECT name FROM sqlite_master WHERE type = 'table'")
    }
    if "homes" not in tables:
        # Read without the tables an owner's open adds.
        return []
    merged: Mapping[str, str | None] = {
        str(r[0]): r[1] for r in conn.execute("SELECT id, merged_into FROM projects")
    }

    def standing(project: str) -> str:
        seen = {project}
        while (after := merged.get(project)) is not None and after not in seen:
            seen.add(after)
            project = after
        return project

    # Under the project each was noted for: what one was joined with brought
    # no way back with it.
    known = {
        project
        for table in (
            "project_witnesses",
            "project_remotes",
            "project_files",
            "declared_remotes",
        )
        for project in _values(store, table, "project")
    }
    # Nor does what a checkout left with a project that it has left since: it
    # leads to the checkout, which is another project's now.
    now_in = {
        str(r[0]): standing(str(r[1]))
        for r in conn.execute("SELECT id, project FROM checkouts")
    }
    known -= {
        project
        for checkout, project in _joined(store)
        if now_in.get(checkout) not in (None, standing(project))
    }
    folders: dict[str, str] = {}
    taken: set[str] = set()
    for project, legacy, path in conn.execute(
        "SELECT c.project, c.legacy, (SELECT v.path FROM checkout_views v WHERE "
        "v.checkout = c.id ORDER BY v.seen_order DESC LIMIT 1) FROM checkouts c"
    ):
        now = standing(str(project))
        if not legacy or path is None:
            known.add(now)
            taken.add(str(path))
        else:
            folders[now] = str(path)
    memories: dict[str, int] = {}
    for project, count in conn.execute(
        "SELECT h.project, COUNT(*) FROM homes h JOIN memories m ON m.id = "
        "h.record_id GROUP BY h.project"
    ):
        now = standing(str(project))
        memories[now] = memories.get(now, 0) + int(count)
    return _sorted(
        Unfollowed(folder, memories.get(project, 0), project)
        for project, folder in folders.items()
        if project not in known
        and (empty or memories.get(project))
        # Its repository is back, and the next session in it says so.
        and (folder in taken or _no_repository(folder))
    )


def _sorted(items: Iterable[Unfollowed]) -> list[Unfollowed]:
    return sorted(items, key=lambda item: (-item.memories, item.folder))


def seen_at(store: Store) -> frozenset[str]:
    """The folders the store has a checkout of, live or not: a record written
    in one of them goes to that checkout's project."""
    return frozenset(norm(path) for path in _values(store, "checkout_views", "path"))


def way_back(items: Sequence[Unfollowed]) -> str:
    """What to do about `items`, as one sentence. A checkout that joins a
    second project leaves the first, so a repository several of them were is
    told to take the others' memories instead."""
    if len(items) == 1 and items[0].project is not None:
        join = f"run `bettermemory project join {items[0].project}` there"
    else:
        join = (
            "run `bettermemory project list` there, then `bettermemory project "
            "join ID` with the project last seen at the old folder"
        )
    return (
        "if the repository, or the one this was a worktree of, is somewhere else "
        f"now, {join}; if it has joined such a project before, do not join another "
        "but move each memory with `bettermemory memory move`; if it is gone for "
        "good, there is nothing to do"
    )


__all__ = [
    "Unfollowed",
    "Written",
    "from_records",
    "from_store",
    "seen_at",
    "way_back",
]
