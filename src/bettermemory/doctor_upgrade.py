"""The `upgrade` check of `bettermemory doctor`: what an upgrade from
bettermemory 8 left to do, for a store beside the 8.x files it came from and
for one whose files are gone.

Two things no session says by itself. Memories can wait in the 8.x files: an
import an earlier release candidate was stopped in, whose empty store was
then written to, or a version 8 session that went on writing after the
import. And a repository can have moved before the upgrade with nothing on
record that leads to it (`migrate_v8_moved`): its memories are kept where no
search from its new place finds them.

The first is a warning, since running the migration settles it. The second is
told with the check's verdict and leaves it ok: a repository somebody deleted
looks the same, and leaves nothing to do.

A memory the import left out, and one in a file nobody can read, are told
the same way: the migration names each with its reason, and running it again
changes nothing until the file does.

The facts are read on the store check's own open (`read_upgrade`), so a
closed store is copied and opened once. Like `doctor_store` this module
imports nothing from `doctor` and builds its verdict from `doctor_model`.
"""

from __future__ import annotations

import json
import sqlite3
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import TYPE_CHECKING

from .doctor_model import (
    OK,
    WARN,
    Check,
    Finding,
    _Context,
    _from_findings,
    _not_checked,
)

if TYPE_CHECKING:
    from .migrate_v8_moved import Unfollowed
    from .store import Store

#: How many files and folders the check names; its details count them all.
_NAMED = 3
_ID_LENGTH = 26


@dataclass(frozen=True)
class Upgrade:
    """What the store and the 8.x files beside it say of the upgrade."""

    #: Whether those files have been imported.
    imported: bool = False
    #: The memory files a migration would bring in.
    waiting: list[str] = field(default_factory=list)
    #: The ones an import has read and left out, or that nobody can read.
    left_out: list[str] = field(default_factory=list)
    unfollowed: list[Unfollowed] = field(default_factory=list)
    #: Why nothing was read, when nothing was.
    failed: str | None = None


def _last_import(store: Store) -> float | None:
    """When the store last took records from the directory it is in."""
    here = str(store.path.parent.resolve())
    last: float | None = None
    for ts, text in store.conn.execute(
        "SELECT ts, payload FROM log WHERE kind = 'migrate_v8' ORDER BY seq"
    ):
        try:
            if json.loads(text)["source"] != here:
                continue
            at = datetime.fromisoformat(str(ts).replace("Z", "+00:00"))
        except (ValueError, KeyError, TypeError):
            continue
        last = (at if at.tzinfo else at.replace(tzinfo=timezone.utc)).timestamp()
    return last


def _missing(store: Store, since: float | None) -> tuple[list[str], list[str]]:
    """The 8.x memory files beside `store` that hold a memory it has never
    had, active, removed or forgotten: the ones that wait for a migration, and
    the ones it has left out. The id a file's name ends in answers for nearly
    all of them; the others are read. One that is no memory to 8.x itself is
    nobody's loss. A file no newer than the last import was there for it to
    take, and was refused."""
    from .log import forgotten_ids
    from .v8 import PARSE_SKIP_EXCEPTIONS, iter_active_memory_paths, parse_memory_file

    known = set(forgotten_ids(store.conn))
    for table in ("memories", "tombstones"):
        known |= {str(r[0]) for r in store.conn.execute(f"SELECT id FROM {table}")}
    waiting: list[str] = []
    left_out: list[str] = []
    for path in iter_active_memory_paths(store.path.parent):
        if path.stem[-_ID_LENGTH:].upper() in known:
            continue
        try:
            stat = path.stat()
            if parse_memory_file(path).id in known:
                continue
        except OSError:
            left_out.append(path.name)
        except PARSE_SKIP_EXCEPTIONS:
            continue
        else:
            # A file copied in keeps its old write time and gets a new
            # change time (on Windows, a new creation time).
            put = max(stat.st_mtime, stat.st_ctime)
            taken = since is not None and put <= since
            (left_out if taken else waiting).append(path.name)
    return sorted(waiting), sorted(left_out)


def read_upgrade(store: Store) -> Upgrade:
    """What `check_upgrade` tells, from the store check's own open."""
    from .migrate_v8_moved import from_store

    try:
        since = _last_import(store)
        waiting, left_out = _missing(store, since)
        return Upgrade(since is not None, waiting, left_out, from_store(store))
    except (OSError, ValueError, sqlite3.Error) as exc:
        return Upgrade(failed=str(exc))


def _some(names: list[str]) -> str:
    more = len(names) - _NAMED
    return ", ".join(names[:_NAMED]) + (f" and {more} more" if more > 0 else "")


def check_upgrade(ctx: _Context) -> Check:
    """What the upgrade from bettermemory 8 left to do. A store that is not
    there yet has none; one the store check could not open is not checked."""
    from .migrate_v8_moved import way_back
    from .store import STORE_FILENAME

    found = ctx.upgrade
    if found is None:
        if ctx.directory is not None and not (ctx.directory / STORE_FILENAME).exists():
            return Check("upgrade", OK, "no store yet")
        return _not_checked(
            "upgrade", "the store was not opened", "fix the store check first"
        )
    if found.failed is not None:
        return _not_checked(
            "upgrade",
            f"the bettermemory 8 files beside the store cannot be read: {found.failed}",
            "make the store's directory readable by this user",
        )
    findings: list[Finding] = []
    count = len(found.waiting)
    if count:
        why = (
            "a version 8 session wrote them after the import"
            if found.imported
            else "those files were never imported"
        )
        findings.append(
            Finding(
                WARN,
                f"{count} memor{'y' if count == 1 else 'ies'} in bettermemory 8 files "
                f"beside the store {'is' if count == 1 else 'are'} not in it ({why}): "
                f"{_some(found.waiting)}",
                "close every version 8 session and run `bettermemory migrate v8`: it "
                "brings in what is missing and changes nothing that is here",
            )
        )
    told = ["no memory waits in bettermemory 8 files"]
    if found.left_out:
        told.append(
            f"{len(found.left_out)} bettermemory 8 memory file(s) could not be read "
            "or stored, and `bettermemory migrate v8` says why: "
            + _some(found.left_out)
        )
    if found.unfollowed:
        told.append(
            "8.x wrote memories in a folder that is no longer that repository, with "
            "nothing to find it by: "
            + _some([item.line() for item in found.unfollowed])
            + f"; {way_back(found.unfollowed)}"
        )
    if findings and len(told) > 1:
        findings.append(Finding(OK, ". ".join(told[1:])))
    return _from_findings(
        "upgrade",
        findings,
        ok_summary=". ".join(told),
        details={
            "imported": found.imported,
            "waiting": found.waiting,
            "left_out": found.left_out,
            "unfollowed": [item.to_dict() for item in found.unfollowed],
        },
    )


__all__ = ["Upgrade", "check_upgrade", "read_upgrade"]
