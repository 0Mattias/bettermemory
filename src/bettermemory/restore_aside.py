"""What a restore that did not finish moved aside, and `backup unlock`.

A restore renames the store file aside, then the bundle's copy into its
place (`backup._swap_in`), and names the file it moves the store to in the
record it keeps while it runs (`restore_lock.RestoreLock.mark`). These read
that record once such a restore has stopped: which files it left aside
(``files_aside``), whether it stopped with no store in place
(``stopped_at``), the way back from there (``put_store_back``), which a
restore run again takes too, and the command that settles it (``unlock``).
"""

from __future__ import annotations

import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from . import restore_lock
from ._fsutil import fsync_dir, replace_atomic

#: A store file and what SQLite keeps beside it (`backup._SIBLING_SUFFIXES`).
_SIBLING_SUFFIXES = ("", "-wal", "-shm")


def _sibling(path: Path, suffix: str) -> Path:
    return path.with_name(path.name + suffix)


def files_aside(store_file: Path, marker: Mapping[str, Any] | None) -> list[Path]:
    """The store files a restore's record says were moved aside and that are
    still there: its own (``aside``) last, those of earlier restores it took
    over (``earlier_aside``) before it, so the first is the store as it was
    before any of them. A record names each by its file name, and only a
    name a restore gives beside this store counts: the record is a file
    anyone who can write the store can write."""
    record = marker or {}
    earlier = record.get("earlier_aside")
    names = [*(earlier if isinstance(earlier, list) else []), record.get("aside")]
    prefix = f"{store_file.name}.pre-restore-"
    found = []
    for name in names:
        if not isinstance(name, str) or not name.startswith(prefix):
            continue
        path = store_file.with_name(Path(name).name)
        if path.name == name and path.is_file() and path not in found:
            found.append(path)
    return found


def stopped_at(store_file: Path, marker: Mapping[str, Any] | None) -> Path | None:
    """The file the store is in now when a restore stopped after it moved
    the store aside and before anything took its place, else None."""
    if marker is None or os.path.lexists(store_file):
        return None
    aside = marker.get("aside")
    return next(
        (path for path in files_aside(store_file, marker) if path.name == aside), None
    )


def put_store_back(
    store_file: Path, marker: Mapping[str, Any] | None
) -> list[dict[str, str]]:
    """Rename back what a restore moved aside before it stopped with no
    store file in place (`stopped_at`), and return the moves; ``[]`` when
    there is nothing to put back. The caller holds the restore lock.

    The ``-wal`` and ``-shm`` go first and the store file last, so that a
    stop here leaves no store file still, and the next run goes on from
    there: a store file in place is never touched, since a ``-wal`` put
    beside a restored one would be replayed into it."""
    aside = stopped_at(store_file, marker)
    if aside is None:
        return []
    moves = []
    for suffix in reversed(_SIBLING_SUFFIXES):
        source = _sibling(aside, suffix)
        if source.exists():
            target = _sibling(store_file, suffix)
            replace_atomic(source, target)
            moves.append({"from": str(source), "to": str(target)})
    fsync_dir(store_file.parent)
    return moves


#: `unlock`'s status beside `restore_lock.unlock`'s own, exit 1.
UNLOCK_REFUSED = "refused"


def unlock(store_file: Path, *, apply: bool) -> dict[str, Any]:
    """`backup unlock`: `restore_lock.unlock`, which lets writing opens go
    on with the store as it stands, for a restore that may have stopped with
    no store in place. Its report gains ``put_back`` (the moves that make the
    moved-aside file the store again, planned or done), ``aside`` (the store
    files that restore, or one before it, moved aside and that stay) and
    ``detail``.

    A restore renames the store aside and then renames the copy in. Stopped
    between the two it leaves no store file, and once its record was gone the
    next session made a new, empty store, with every memory in a file nothing
    named any more. So the file goes back before the record is removed. A
    record that names none (written by a build before this check) beside a
    ``pre-restore`` file is refused, naming the file: which store it holds is
    the user's to say. Where the store is a link, all of this is read of the
    file the record lies beside (`restore_lock.recorded_file`): the link is
    still there when what it leads to was moved aside."""
    store_file = restore_lock.recorded_file(store_file)
    lock = restore_lock.lock_path(store_file)
    report: dict[str, Any] = {"put_back": [], "aside": [], "detail": None}
    if os.path.lexists(store_file) or restore_lock.read_marker(store_file) is None:
        marker = restore_lock.read_marker(store_file)
        report["aside"] = [str(path) for path in files_aside(store_file, marker)]
        return {**restore_lock.unlock(store_file, apply=apply), **report}
    held = restore_lock.acquire(store_file, wait=restore_lock.OPEN_WAIT_SECONDS)
    if held is None:
        return {**restore_lock.unlock(store_file, apply=False), **report}
    marker = held.previous
    report.update(
        status=restore_lock.PLANNED, lock=str(lock), marker=marker, holder=None
    )
    clear = False
    try:
        stopped = stopped_at(store_file, marker)
        if stopped is None and marker is not None and "aside" not in marker:
            unnamed = sorted(
                path
                for path in store_file.parent.glob(f"{store_file.name}.pre-restore-*")
                if not path.name.endswith(("-wal", "-shm"))
            )
            if unnamed:
                report["status"] = UNLOCK_REFUSED
                report["detail"] = (
                    f"there is no store at {store_file}, and the restore's record "
                    "does not say where it was moved: the next session would start "
                    f"an empty one. Moved aside here: {', '.join(map(str, unnamed))}. "
                    "Run the restore again, or rename the one that is your store "
                    f"to {store_file.name} (its -wal and -shm with it) and run this "
                    "again"
                )
                return report
        if apply:
            report["put_back"] = put_store_back(store_file, marker)
            report["status"] = restore_lock.CLEARED
            clear = True
        elif stopped is not None:
            report["put_back"] = [{"from": str(stopped), "to": str(store_file)}]
        report["aside"] = [
            str(path) for path in files_aside(store_file, marker) if path != stopped
        ]
        return report
    finally:
        held.release(clear=clear)
