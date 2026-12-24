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

Like `doctor_store` it imports nothing from `doctor` and builds its verdict
from `doctor_model`.
"""

from __future__ import annotations

import sqlite3
from typing import TYPE_CHECKING, Any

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
    from .store import Store

#: How many files and folders the check names; its details count them all.
_NAMED = 3
_ID_LENGTH = 26


def waiting(store: Store) -> list[str]:
    """The names of the 8.x memory files beside `store` that hold a memory it
    has never had, active, removed or forgotten. The id a file's name ends in
    answers for nearly all of them; the others are read. One 8.x itself
    cannot read is no memory anyone is missing."""
    from .log import forgotten_ids
    from .v8 import PARSE_SKIP_EXCEPTIONS, iter_active_memory_paths, parse_memory_file

    conn = store.conn
    known = set(forgotten_ids(conn))
    for table in ("memories", "tombstones"):
        known |= {str(row[0]) for row in conn.execute(f"SELECT id FROM {table}")}
    out: list[str] = []
    for path in iter_active_memory_paths(store.path.parent):
        if path.stem[-_ID_LENGTH:].upper() in known:
            continue
        try:
            if parse_memory_file(path).id not in known:
                out.append(path.name)
        except PARSE_SKIP_EXCEPTIONS:
            continue
    return sorted(out)


def _some(names: list[str]) -> str:
    more = len(names) - _NAMED
    return ", ".join(names[:_NAMED]) + (f" and {more} more" if more > 0 else "")


def check_upgrade(ctx: _Context) -> Check:
    """What the upgrade from bettermemory 8 left to do, from one read-only
    open. A store that is not there or does not open is the `store` check's
    to report."""
    from .backup import bundle_manifest_beside
    from .migrate_v8_moved import from_store, way_back
    from .store import STORE_FILENAME, Store
    from .store_unfinished import imported_directories

    if ctx.directory is None:
        return _not_checked(
            "upgrade", "the store's directory is not known", "fix the config first"
        )
    path = ctx.directory / STORE_FILENAME
    if not path.is_file():
        return Check("upgrade", OK, "no store yet")
    if bundle_manifest_beside(path) is not None:
        return _not_checked(
            "upgrade", "the store is a backup bundle's file", "copy it out first"
        )
    try:
        with Store.open(path, read_only=True) as store:
            imported = str(path.parent.resolve()) in imported_directories(store.conn)
            left = waiting(store)
            unfollowed = from_store(store)
    except (ValueError, sqlite3.Error, OSError):
        return _not_checked("upgrade", "the store does not open", "fix the store first")
    details: dict[str, Any] = {
        "imported": imported,
        "waiting": left,
        "unfollowed": [item.to_dict() for item in unfollowed],
    }
    findings: list[Finding] = []
    if left:
        why = (
            "a version 8 session wrote them after the import"
            if imported
            else "those files were never imported"
        )
        findings.append(
            Finding(
                WARN,
                f"{len(left)} memor{'y' if len(left) == 1 else 'ies'} in the "
                f"bettermemory 8 files beside {path} are not in it ({why}): "
                f"{_some(left)}",
                "close every version 8 session and run `bettermemory migrate v8`: it "
                "brings in what is missing and changes nothing that is here",
            )
        )
    told = (
        "no memory waits in bettermemory 8 files, and none is kept for a folder "
        "that is gone"
    )
    if unfollowed:
        told = (
            "memories 8.x wrote in a folder that is gone, with no remote or commit to "
            "find its repository by: "
            + _some([item.line() for item in unfollowed])
            + f"; {way_back(unfollowed)}"
        )
        if findings:
            findings.append(Finding(OK, told, None))
    return _from_findings("upgrade", findings, ok_summary=told, details=details)


__all__ = ["check_upgrade", "waiting"]
