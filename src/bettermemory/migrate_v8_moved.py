"""The repositories an upgrade from 8.x cannot follow to where they are now.

8.x found a memory by the folder it was written in, or by the address of its
repository, the main remote's. Version 9 knows a repository by the commits its
memories were checked at (`membership_migrate`) or by that same address, so
one that was moved is found again as soon as a session opens in it. A fork
names the address too, beside its own: the session there is told of the
memories and gets none of them. With neither, once the folder is gone, a removed
worktree's among them, nothing in the store says where it went. Its memories
are kept, as a project of their own with no folder, and no search from the
repository's new place finds them until its user has the two merged. That is
``bettermemory project merge``, which takes the old project into the new place's
own. ``bettermemory project join`` goes the other way round: it takes one
checkout into the old project, away from its linked worktrees and from
whatever it was joined with before.

Only the person who moved it knows, so both readers here only name the
folders: `from_records` before the store has given the records their projects,
for the migration's report, and `from_store` after, for a later run's report
and for `doctor`.
"""

from __future__ import annotations

import contextlib
import json
import os
import stat
from collections.abc import Collection, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from . import location
from ._location_probe import path_gone
from ._paths import norm
from .membership_records import SYNC_NAMES, _FULL_SHA

#: How much of a ``.git`` file is read, a path and seven bytes.
_GITDIR_LIMIT = 8192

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


def no_repository(folder: str) -> bool:
    """Whether the disk answers that `folder` is no repository's top level.
    A folder that cannot be read may be one. A linked worktree whose
    repository was moved away is none: its ``.git`` file names a directory
    that is gone, and git reads nothing there."""
    git = os.path.join(folder, ".git")
    try:
        os.stat(folder)
        if stat.S_ISREG(os.stat(git).st_mode):
            with open(git, "rb") as handle:
                text = os.fsdecode(handle.read(_GITDIR_LIMIT))
            named = text.removeprefix("gitdir:").strip()
            if text.startswith("gitdir:") and named:
                os.stat(os.path.join(folder, named))
    except (OSError, ValueError) as exc:
        return path_gone(exc)
    return False


def _full(commit: str | None) -> bool:
    """Whether `commit` is one the store keeps as a witness of a project."""
    return commit is not None and bool(_FULL_SHA.fullmatch(commit.strip().lower()))


def _address_of(folder: str) -> frozenset[str]:
    """The main address the repository at `folder` has now, as the first
    session reads it, whatever its records say."""
    found = location.capture(
        folder, write_token=False, manifest=False, record_tree=False
    )
    return frozenset(found.remote_keys) - frozenset(found.other_keys)


def addresses(store: Store) -> frozenset[str]:
    """The main addresses of the repositories a session has opened, those
    still where they were last seen."""
    out: frozenset[str] = frozenset()
    for (folder,) in store.conn.execute(
        "SELECT (SELECT v.path FROM checkout_views v WHERE v.checkout = c.id "
        "ORDER BY v.seen_order DESC LIMIT 1) FROM checkouts c WHERE NOT c.legacy"
    ):
        if folder is not None:
            out |= _address_of(str(folder))
    return out


def _carried(store: Store) -> frozenset[str]:
    """The remotes of the projects a session has opened a checkout of."""
    return frozenset(
        str(r[0])
        for r in store.conn.execute(
            "SELECT remote_key FROM project_remotes WHERE project IN "
            "(SELECT project FROM checkouts WHERE NOT legacy)"
        )
    )


def from_records(
    records: Iterable[Written], known: Collection[str] = ()
) -> list[Unfollowed]:
    """The folders no longer there whose records name no commit, and no
    address that a repository still at its own folder has, or one of the
    store's (`known`); the most memories first. The first session places the
    records by more than this reads, so `from_store` has the last word."""
    memories: dict[str, int] = {}
    led_away: set[str] = set()
    remotes: dict[str, set[str]] = {}
    for record in records:
        root = None if record.origin is None else record.origin.worktree_root
        if record.origin is None or not root:
            continue
        folder = norm(root)
        if _full(record.verified_head):
            led_away.add(folder)
        if remote := location.remote_key(record.origin.repo, folder):
            remotes.setdefault(folder, set()).add(remote)
        memories[folder] = memories.get(folder, 0) + record.counts
    gone = {folder for folder in memories if no_repository(folder)}
    there = set(known)
    if any(remotes.get(folder) for folder in gone):
        for folder in memories.keys() - gone:
            there |= _address_of(folder)
    return _sorted(
        Unfollowed(folder, count)
        for folder, count in memories.items()
        if count
        and folder in gone
        and folder not in led_away
        and not remotes.get(folder, set()) & there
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


def has_homes(store: Store) -> bool:
    """Whether the store has the tables an owner's open adds."""
    return bool(
        store.conn.execute(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'homes'"
        ).fetchone()
    )


def _lost_commits(store: Store, open_here: Collection[str]) -> set[str]:
    """The projects known by a commit alone whose memories name a remote
    `open_here`."""
    from .origin_model import Origin

    out: set[str] = set()
    for project, text in store.conn.execute(
        "SELECT DISTINCT h.project, m.origin_json FROM homes h JOIN memories m ON "
        "m.id = h.record_id WHERE m.origin_json IS NOT NULL AND h.project IN "
        "(SELECT project FROM project_witnesses) AND h.project NOT IN "
        "(SELECT project FROM checkouts WHERE NOT legacy) AND h.project NOT IN "
        "(SELECT project FROM project_files UNION SELECT project FROM "
        "declared_remotes)"
    ):
        with contextlib.suppress(ValueError):
            origin = Origin.model_validate_json(text)
            if location.remote_key(origin.repo, origin.worktree_root) in open_here:
                out.add(str(project))
    return out


def from_store(store: Store, *, empty: bool = False) -> list[Unfollowed]:
    """The projects the upgrade left with active memories and no folder: every
    checkout of one is a folder 8.x wrote in and no session has opened since,
    and it has no commit or project file of its own that a session would know
    another checkout by. One whose address another repository takes over is
    that one's as soon as a session opens there. With `empty`, the ones no
    active memory is left in too."""
    conn = store.conn
    if not has_homes(store):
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
        for table in ("project_witnesses", "declared_remotes")
        for project in _values(store, table, "project")
    }
    known |= {
        str(r[0])
        for r in conn.execute("SELECT project, file_id FROM project_files")
        # Another device's name for it says of no folder here where it went.
        if not str(r[1]).startswith(SYNC_NAMES)
    }
    # Nor does a commit of a repository that is open here by its remote, and
    # does not hold it: the branch it was on is gone.
    known -= _lost_commits(store, _carried(store))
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
    folders: dict[str, list[str]] = {}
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
            folders.setdefault(now, []).append(str(path))
    memories: dict[str, int] = {}
    for project, count in conn.execute(
        "SELECT h.project, COUNT(*) FROM homes h JOIN memories m ON m.id = "
        "h.record_id GROUP BY h.project"
    ):
        now = standing(str(project))
        memories[now] = memories.get(now, 0) + int(count)
    return _sorted(
        Unfollowed(gone[-1], memories.get(project, 0), project)
        for project, at in folders.items()
        if project not in known
        and (empty or memories.get(project))
        # Where a repository is back, the next session in it says so.
        and (gone := [f for f in at if f in taken or no_repository(f)])
    )


def unplaced(store: Store) -> list[Unfollowed]:
    """The same of the imported records that have no project yet, which the
    first session gives them, as the migration's own report names them: by
    their origins. One from a folder the store knows goes where that one's
    do."""
    from .origin_model import Origin

    if not has_homes(store):
        return []
    known = seen_at(store)
    records: list[Written] = []
    for table, head, counts in (
        ("memories", "verified_head", True),
        ("tombstones", "verified_head", False),
        ("episodes", "NULL", False),
    ):
        for record, origin, commit in store.conn.execute(
            f"SELECT id, origin_json, {head} FROM {table} WHERE origin_json IS NOT "
            "NULL AND id NOT IN (SELECT record_id FROM homes)"
        ):
            with contextlib.suppress(ValueError):
                written = Origin.model_validate_json(origin)
                records.append(Written(str(record), written, commit, counts))
    return [
        item
        for item in from_records(records, addresses(store))
        if item.folder not in known
    ]


def _sorted(items: Iterable[Unfollowed]) -> list[Unfollowed]:
    return sorted(items, key=lambda item: (-item.memories, item.folder))


def seen_at(store: Store) -> frozenset[str]:
    """The folders the store has a checkout of, live or not: a record written
    in one of them goes to that checkout's project."""
    return frozenset(norm(path) for path in _values(store, "checkout_views", "path"))


def way_back(items: Sequence[Unfollowed]) -> str:
    """What to do about `items`, as one sentence. A merge leaves the
    repository in its own project, so any number of them go into one."""
    if len(items) == 1 and items[0].project is not None:
        which = f"project {items[0].project}"
    elif all(item.project is not None for item in items):
        which = "the project named beside the folder"
    else:
        which = (
            "the project last seen at the old folder, which `bettermemory "
            "project list` names,"
        )
    return (
        "a repository at the same address as theirs that bettermemory has not "
        "seen yet has them as soon as a session opens there. If theirs, or the "
        "one this was a worktree of, is one it knows already, is still "
        f"somewhere under another address, or has none, merge {which} "
        "into its own, with `bettermemory project merge` and that project's id, "
        "run there; if it is gone for good, "
        "`bettermemory memory move ID --project global` keeps a memory you still "
        "need"
    )


__all__ = [
    "Unfollowed",
    "Written",
    "addresses",
    "has_homes",
    "from_records",
    "from_store",
    "no_repository",
    "seen_at",
    "unplaced",
    "way_back",
]
