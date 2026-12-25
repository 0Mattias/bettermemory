"""The private copies of a store a command makes, and those a stopped one left.

A read-only command reads a closed store from a copy in the system's
temporary directory (`store_schema.connect_read_only`), a backup's check
copies the bundle's store and keys there (`backup`), and a migration's
rehearsal builds a store there (`migrate_v8`). Each removes its directory
when it is done. A command that is ended (its terminal closed, ``timeout``,
a kill, a power cut) removes nothing, and what it leaves is a whole readable
store that no forget reaches.

So each directory's name carries the pid of the command it belongs to
(`prefix`), and `sweep` removes those of commands that no longer run. It is
asked at each read-only open that copies, at the owner's open and after each
forget. A restore's half-made copy lies beside the store itself
(`backup._apply_restore`), and `sweep_restores` removes it.
"""

from __future__ import annotations

import logging
import os
import re
import shutil
import tempfile
import time
from pathlib import Path

log = logging.getLogger("bettermemory.scratch")

#: What stands behind the pid is `tempfile`'s own random part. A name without
#: one is an earlier build's.
_NAME = re.compile(
    r"bettermemory-(?:read|backup|dry-run)-(?:(?P<pid>[0-9]+)-)?[a-z0-9_]{8}"
)

#: How old a directory without a pid in its name is before it is taken for
#: left behind, in seconds. No such command runs for a day.
_LEFT_AFTER_SECONDS = 86_400.0


def prefix(kind: str) -> str:
    """The start of the name of this process's scratch directory of `kind`."""
    return f"bettermemory-{kind}-{os.getpid()}-"


def sweep() -> None:
    """Remove the scratch directories that ended commands of this user left
    in the temporary directory. Never raises."""
    try:
        with os.scandir(tempfile.gettempdir()) as entries:
            left = [Path(entry.path) for entry in entries if _is_left(entry)]
    except OSError:
        return
    for directory in left:
        _remove(directory)


def _is_left(entry: os.DirEntry[str]) -> bool:
    from ._daemon_client import pid_alive

    name = _NAME.fullmatch(entry.name)
    if name is None:
        return False
    try:
        if not entry.is_dir(follow_symlinks=False):
            return False
        found = entry.stat(follow_symlinks=False)
    except OSError:
        return False
    if hasattr(os, "getuid") and found.st_uid != os.getuid():
        return False
    pid = name["pid"]
    if pid is None:
        return time.time() - found.st_mtime > _LEFT_AFTER_SECONDS
    return len(pid) < 10 and not pid_alive(int(pid))


def _remove(directory: Path) -> None:
    shutil.rmtree(directory, ignore_errors=True)
    if not directory.exists():
        log.info("removed %s, a copy of a store a stopped command left", directory)


def restore_prefix(store_file: Path) -> str:
    """The start of the name of the copy a restore makes beside the store."""
    return f".{store_file.name}.restore-"


def sweep_restores(store_file: Path) -> None:
    """Remove the copies that stopped restores left beside `store_file`. For
    a caller that has the store open: a restore makes its copy only once
    it has found that nobody does. Never raises."""
    start = restore_prefix(store_file)
    try:
        for path in store_file.parent.iterdir():
            if path.name.startswith(start) and path.name.endswith(".tmp"):
                path.unlink(missing_ok=True)
                log.info("removed %s, which a stopped restore left", path)
    except OSError:
        return


__all__ = ["prefix", "restore_prefix", "sweep", "sweep_restores"]
