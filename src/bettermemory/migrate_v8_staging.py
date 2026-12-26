"""Where `migrate v8` builds a new store: beside the place it will have.

The import into a store that is not there yet is two commits, the store's
creation and the import itself, and a stop between or inside them must leave
nothing at the store's name: every opener takes a file there for the store.
So the store is made and filled in a folder of its own beside the 8.x files,
``memory.sqlite.importing/``, and moved to its name in one rename once the
import has committed, been checkpointed and synced. A run stopped before the
rename leaves the folder, which holds nothing the 8.x files do not, and the
next run throws it away and starts over; one stopped after it leaves a whole
store.

The store in the folder is an ordinary one, ``memory.sqlite`` like any other,
so it is made, keyed and logged by the same code. Its key ring is bound to
the folder's file while it is built and to the store's own name after the
rename; an open that comes between the two binds it itself, the file it was
bound to being gone (`log.KeyRing.bind_store`).

One run at a time: the folder's restore lock is held for the whole run, and
the store's own for the rename, which never replaces a store. What it may
replace is a half-made one (`store_unfinished.half_made`), which holds no
row.
"""

from __future__ import annotations

import contextlib
import os
import sqlite3
import sys
import time
from pathlib import Path
from types import TracebackType

from . import restore_lock
from ._fsutil import fsync_dir, fsync_file, replace_atomic, unlink_retrying
from .log import KeyRing
from .store import STORE_FILENAME, Store
from .store_keys import prepare_store_dir
from .store_schema import resolve_keys_dir
from .store_unfinished import half_made

#: The folder's name after the store file's. It begins with the store file's
#: name, which the migration's inventory never lists as an 8.x file.
STAGING_SUFFIX = ".importing"
_SIDECARS = ("-wal", "-shm", "-journal")
#: How long a run waits for another that is ending before it says so.
_LOCK_WAIT_SECONDS = 0.5
_POLL_SECONDS = 0.01


class MigrationRunningError(ValueError):
    """Another `migrate v8` is building the same store."""


def staging_dir(store_file: Path) -> Path:
    """The folder a migration builds the store file `store_file` in."""
    return store_file.with_name(store_file.name + STAGING_SUFFIX)


def _with_sidecars(path: Path) -> list[Path]:
    return [path, *(path.with_name(path.name + suffix) for suffix in _SIDECARS)]


def _remove(path: Path) -> None:
    """Remove a store file and SQLite's files beside it."""
    for file in _with_sidecars(path):
        with contextlib.suppress(FileNotFoundError):
            unlink_retrying(file)


class Staging:
    """The new store of one migration, from its folder to its name.

    ``with Staging(store_file, keys_dir) as staging`` takes the folder;
    `fresh` gives an empty store in it, any number of times; `promote`, once
    that store is closed, gives the last one its name. Leaving the block
    without `promote`, an exception or not, takes the folder and the store's
    key ring away."""

    def __init__(self, store_file: Path, keys_dir: Path | str | None) -> None:
        self.target = store_file
        self.keys_dir = Path(keys_dir) if keys_dir is not None else resolve_keys_dir()
        self.directory = staging_dir(store_file)
        self.file = self.directory / STORE_FILENAME
        self._lock: restore_lock.RestoreLock | None = None

    def __enter__(self) -> Staging:
        prepare_store_dir(self.target, self.keys_dir)
        if os.path.lexists(self.target) and not self.target.is_file():
            raise ValueError(
                f"{self.target} is there and is not a file, or is a link to one "
                "that is gone; move it aside and run the migration again"
            )
        if self.directory.is_symlink():
            raise ValueError(
                f"{self.directory} is a symbolic link; the migration makes its "
                "own folder there and follows no link to one: remove the link"
            )
        self._lock = self._hold()
        try:
            if self._taken():
                # The run that held the folder finished before we had it.
                raise MigrationRunningError(
                    f"another `bettermemory migrate v8` has just finished with "
                    f"{self.target}; run it again to see what it brought in"
                )
            self._discard()
        except BaseException:
            self._leave()
            raise
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> None:
        try:
            self._discard()
        finally:
            self._leave()

    def _hold(self) -> restore_lock.RestoreLock:
        """The folder, made when missing, and its lock. A run that ends takes
        its folder away, so a lock can be one on a folder that is gone: it
        counts only while the folder there is still the one it was taken on."""
        deadline = time.monotonic() + _LOCK_WAIT_SECONDS
        while True:
            lock = None
            try:
                self.directory.mkdir(mode=0o700, exist_ok=True)
                found = os.stat(self.directory)
                lock = restore_lock.acquire(self.file, wait=_LOCK_WAIT_SECONDS)
                if lock is not None and os.path.samestat(
                    found, os.stat(self.directory)
                ):
                    return lock
            except (FileNotFoundError, FileExistsError):
                # A run that ended took the folder away between two of these
                # steps, or inside the first, which finds the folder there and
                # then no folder. With the store's directory gone, or
                # something else at the folder's name, there is no waiting.
                if not self.target.parent.is_dir() or (
                    os.path.lexists(self.directory) and not self.directory.is_dir()
                ):
                    raise
            if lock is not None:
                lock.release(clear=False)
            elif time.monotonic() > deadline:
                raise MigrationRunningError(
                    f"another `bettermemory migrate v8` is importing into "
                    f"{self.target}; wait until it has finished"
                )
            time.sleep(_POLL_SECONDS)

    def fresh(self) -> Store:
        """A new, empty store in the folder, whatever was there taken away."""
        self._discard()
        return Store.create(self.file, keys_dir=self.keys_dir, named=self.target)

    def promote(self, store_id: str) -> None:
        """Give the finished store in the folder, now closed, its name.

        Its file is whole by itself first: the last close checkpointed the
        log and took it away, and one that is still there means a connection
        is open. Under the store's own restore lock, so no opener makes a
        store there meanwhile."""
        for suffix in _SIDECARS:
            rest = self.file.with_name(self.file.name + suffix)
            if rest.exists() and rest.stat().st_size:
                raise sqlite3.OperationalError(
                    f"{self.file} is still open in another process; close it and "
                    "run the migration again"
                )
        with self.file.open("r+b") as handle:
            fsync_file(handle.fileno())
        lock = restore_lock.acquire(self.target, wait=restore_lock.OPEN_WAIT_SECONDS)
        if lock is None or lock.previous is not None:
            running = lock is None
            if lock is not None:
                lock.release(clear=False)
            raise restore_lock.RestoreLockedError(
                self.target,
                restore_lock.lock_path(self.target),
                restore_lock.read_marker(self.target),
                running=running,
            )
        try:
            if self._taken():
                raise FileExistsError(
                    f"a store appeared at {self.target} during the migration; it "
                    "is left as it is: run the migration again to import into it"
                )
            in_use = restore_lock.probe(self.target)
            if in_use is not None:
                raise sqlite3.OperationalError(
                    f"a process has {self.target} open; close every session using "
                    "bettermemory and run the migration again"
                )
            # A half-made store, or the log of a store that is gone: SQLite
            # would replay the one into the other.
            _remove(self.target)
            replace_atomic(self.file, self.target)
            fsync_dir(self.target.parent)
        finally:
            lock.release(clear=True)
        with contextlib.suppress(OSError):
            KeyRing(self.keys_dir, store_id).rebind_store(self.target)

    def _taken(self) -> bool:
        """Whether something other than a half-made store has the name."""
        return os.path.lexists(self.target) and not half_made(self.target)

    def _discard(self) -> None:
        """Take the folder's store away, with the key ring made for it."""
        if self.file.is_file():
            self._forget_keys()
        _remove(self.file)

    def _forget_keys(self) -> None:
        """Remove the key ring of the folder's store: only one bound to the
        folder's file, so no other store's key is ever touched."""
        from .store_keys import _store_id_at

        with contextlib.suppress(OSError, ValueError):
            store_id = _store_id_at(self.file)
            if store_id is None:
                return
            ring = KeyRing(self.keys_dir, store_id)
            if ring.read_binding() != self.file.resolve():
                return
            for path in self.keys_dir.glob(f"{store_id}.*"):
                with contextlib.suppress(OSError):
                    unlink_retrying(path)

    def _leave(self) -> None:
        """Take the empty folder away and give its lock back. The folder goes
        first, under the lock, so no other run has begun in it; Windows
        removes no folder with an open file in it, the lock's own, and there
        that same file keeps another run's folder where it is."""
        lock, self._lock = self._lock, None
        if lock is None:
            return
        with contextlib.suppress(OSError):
            if sys.platform != "win32":
                lock.path.unlink(missing_ok=True)
                self.directory.rmdir()
        lock.release(clear=True)
        if sys.platform == "win32":
            with contextlib.suppress(OSError):
                self.directory.rmdir()


def clear_left(store_file: Path, keys_dir: Path | str | None) -> None:
    """Take away the folder a run stopped after the rename left beside the
    store it finished. One another run holds stays, and so does anything that
    cannot be removed: it costs the store nothing."""
    staging = Staging(store_file, keys_dir)
    if staging.directory.is_symlink() or not staging.directory.is_dir():
        return
    with contextlib.suppress(OSError, ValueError):
        staging._lock = staging._hold()
        try:
            staging._discard()
        finally:
            staging._leave()
