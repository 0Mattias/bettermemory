"""Fixtures: the store's advisory locks and the process probe
(``daemon_lock.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_lock.rs``. This pins it to
`_daemon_client`'s `try_lock`, `acquire_lock`, `release_lock`,
`daemon_locks` and `pid_alive`.

Each case runs in a fresh scratch directory, resolved first; every path
under it is written with ``<scratch>`` (``@`` in an input) and every
digest of a store path as ``<digest16>``. The first line is a header (the
count and the poll pause); then one line per case, by ``k``:

- ``try``: the named case ``case`` (see `TRIES`) of `try_lock` on
  ``path``: ``r`` ``"held"``, ``"none"`` or the class and errno name
  raised; ``size`` the file's size afterwards (null: no file). A case with
  ``umask`` runs under that umask and records ``mode``, the lock file's
  octal mode, and ``dirs``, the modes of the folders it made.
- ``acquire``: `acquire_lock(path, wait=wait)` with `time.monotonic`
  answering ``clock`` in turn and `try_lock` holding from attempt
  ``free_at`` (null: never): ``r``, ``attempts``, ``sleeps`` (each of
  `_POLL_SECONDS`) and ``ticks``, the clock readings taken.
- ``locks``: `daemon_locks(<scratch>/s, stores, command=command)` with
  ``hold`` (the spawn or daemon lock of one store) held first by another
  open of this process and ``state`` what is at the state folder first
  (``"none"``, ``"dir755"``, ``"file"``, ``"under_file"``; under
  ``<scratch>/a/s``, ``"dangling_link"`` and ``"link_to_file"``, ``a``
  being that link; ``"fifo_lock"``, a FIFO at the first store's daemon
  lock path): ``reason`` word for word, and for the OSError branch
  ``error``, the class and the errno name (null: none) of the exception
  `daemon_locks` caught; ``files`` the state folder's names in the
  block, ``inside`` and ``after`` for each store whether its spawn and
  daemon lock files are held (null: no file; the class where `try_lock`
  raises) in the block and after it, ``dir_mode`` the state folder's
  mode. The OSError reasons quote ``os.strerror``'s words for EEXIST and
  ENOTDIR, which macOS and glibc spell alike, with the same numbers.
- ``pid``: `pid_alive(x)`: ``x`` an int's decimal text, a bool,
  ``"self"`` (this process) or ``"child"`` (a child already reaped);
  ``r`` the answer or the class raised; ``role`` for pid 1, ``"root"``
  where this process runs as root (the signal is allowed) and ``"user"``
  elsewhere (EPERM, read as alive).

The file is POSIX only (`generate.POSIX_ONLY`): the locks are `flock`'s,
`pid_alive` is `os.kill`'s and the folders' modes are POSIX modes. The
Windows branches are pinned in ``daemon_lock_not_posix.rs``.
"""

from __future__ import annotations

import errno
import os
import re
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import _daemon_client as dc

from ._common import jsonl

_DIGEST = re.compile(r"daemon-[0-9a-f]{16}")


@contextmanager
def _scratch() -> Iterator[str]:
    with tempfile.TemporaryDirectory() as raw:
        root = os.path.realpath(raw)
        dc.canonical_store_path.cache_clear()
        try:
            yield root
        finally:
            dc.canonical_store_path.cache_clear()
            for here, dirs, _ in os.walk(root):
                for d in dirs:
                    os.chmod(os.path.join(here, d), 0o700)


@contextmanager
def _umask(mask: int) -> Iterator[None]:
    saved = os.umask(mask)
    try:
        yield
    finally:
        os.umask(saved)


def _back(root: str, text: str) -> str:
    return _DIGEST.sub("daemon-<digest16>", text.replace(root, "<scratch>"))


def _raised(error: OSError) -> dict[str, Any]:
    code = error.errno
    return {
        "raised": type(error).__name__,
        "errno": errno.errorcode[code] if code else None,
    }


def _flock(handle: Any) -> None:
    """Hold ``handle``'s lock as another holder would. POSIX's module,
    imported here: this file is imported on Windows too, where its
    generator is not run."""
    if sys.platform != "win32":
        import fcntl

        fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)


def _mkfifo(path: str | Path) -> None:
    """Make a FIFO at ``path``; POSIX's call, behind the platform check
    for the same reason as `_flock`."""
    if sys.platform != "win32":
        os.mkfifo(path)


def _mode(path: str) -> str:
    return f"{os.stat(path).st_mode & 0o777:o}"


# try_lock: (case, path, umask or None). Each case's steps are in `_try`.
TRIES: list[tuple[str, str, int | None]] = [
    ("free", "@/s/x.lock", 0o022),
    ("free", "@/s/x.lock", 0o077),
    ("free", "@/s/x.lock", 0o000),
    ("free", "@/s/x.lock", None),
    ("missing_parent", "@/s/a/b/x.lock", 0o022),
    ("missing_parent", "@/s/a/b/x.lock", 0o027),
    ("kept_content", "@/s/x.lock", 0o022),
    ("held_by_other_open", "@/s/x.lock", None),
    ("held_by_try", "@/s/x.lock", None),
    ("released_then_taken", "@/s/x.lock", None),
    ("closed_holder_then_taken", "@/s/x.lock", None),
    ("parent_is_file", "@/f/x.lock", None),
    ("ancestor_is_file", "@/f/a/x.lock", None),
    ("path_is_dir", "@/s/d", None),
    ("bare_dot_parent", "@/s/./x.lock", None),
    ("fifo", "@/s/y", None),
]


def _try(case: str, path: str) -> str | dict[str, Any]:
    """Run case ``case`` on ``path``; the answer of its last `try_lock`."""
    target = Path(path)
    holders: list[Any] = []
    try:
        if case in ("held_by_other_open", "closed_holder_then_taken"):
            target.parent.mkdir(parents=True)
            handle = open(target, "a+b")  # noqa: SIM115
            _flock(handle)
            holders.append(handle)
            if case == "closed_holder_then_taken":
                holders.pop().close()
        elif case == "kept_content":
            target.parent.mkdir(parents=True)
            target.write_bytes(b"abc")
            os.chmod(target, 0o600)
        elif case in ("parent_is_file", "ancestor_is_file"):
            Path(path.split("/f/")[0], "f").write_bytes(b"")
        elif case == "path_is_dir":
            target.mkdir(parents=True)
        elif case == "fifo":
            target.parent.mkdir(parents=True)
            _mkfifo(target)
        elif case == "held_by_try":
            holders.append(dc.try_lock(target))
            assert holders[0] is not None
        elif case == "released_then_taken":
            first = dc.try_lock(target)
            assert first is not None
            dc.release_lock(first)
        try:
            got = dc.try_lock(target)
        except OSError as error:
            return _raised(error)
        if got is None:
            return "none"
        holders.append(got)
        return "held"
    finally:
        for handle in holders:
            handle.close()


def _try_row(case: str, path: str, mask: int | None) -> dict[str, Any]:
    with _scratch() as root:
        filled = path.replace("@", root)
        row: dict[str, Any] = {
            "k": "try",
            "case": case,
            "path": path.replace("@", "<scratch>"),
        }
        if mask is None:
            row["r"] = _try(case, filled)
        else:
            with _umask(mask):
                row["r"] = _try(case, filled)
            row["umask"] = f"{mask:03o}"
            row["mode"] = _mode(filled)
            dirs = {}
            rel = Path(filled).parent
            while str(rel) != root:
                dirs[str(rel)[len(root) + 1 :]] = _mode(str(rel))
                rel = rel.parent
            row["dirs"] = dirs
        row["size"] = os.path.getsize(filled) if os.path.isfile(filled) else None
        return row


# acquire_lock: (wait, clock readings, the attempt that holds or None).
ACQUIRES: list[tuple[float, list[float], int | None]] = [
    (0.0, [0.0, 0.0], None),
    (0.0, [0.0], 1),
    (-1.0, [5.0, 5.0], None),
    (0.5, [0.0, 0.25, 0.5], None),
    (0.5, [0.0, 0.25, 0.4375, 0.5], None),
    (0.5, [0.0, 0.25, 0.4375, 0.75], None),
    (0.5, [0.0, 0.25, 0.4375], 3),
    (2.0, [1.0, 1.0, 2.5, 2.9921875, 3.0], None),
    (2.0, [1.0, 1.0, 2.5], 3),
    (2.0, [10.0, 12.0], 2),
]


def _acquire_row(
    wait: float, clock: list[float], free_at: int | None
) -> dict[str, Any]:
    readings = iter(clock)
    ticks = 0
    attempts = 0
    slept: list[float] = []

    def monotonic() -> float:
        nonlocal ticks
        ticks += 1
        return next(readings)

    def try_lock(path: Any) -> object | None:
        nonlocal attempts
        attempts += 1
        return object() if free_at is not None and attempts >= free_at else None

    with (
        mock.patch.object(time, "monotonic", monotonic),
        mock.patch.object(time, "sleep", slept.append),
        mock.patch.object(dc, "try_lock", try_lock),
    ):
        got = dc.acquire_lock(Path("unused.lock"), wait=wait)
    assert all(s == dc._POLL_SECONDS for s in slept)
    return {
        "k": "acquire",
        "wait": wait,
        "clock": clock,
        "free_at": free_at,
        "r": "none" if got is None else "held",
        "attempts": attempts,
        "sleeps": len(slept),
        "ticks": ticks,
    }


# daemon_locks: (stores, command, hold as (which, store index) or None,
# state).
LOCKS: list[tuple[list[str], str, tuple[str, int] | None, str]] = [
    (["@/m/a.sqlite"], "backup restore", None, "none"),
    (["@/m/a.sqlite", "@/m/b.sqlite"], "key rotate", None, "none"),
    (["@/m/a.sqlite", "@/m/a.sqlite"], "key rotate", None, "none"),
    (
        ["@/m/a.sqlite", "@/m/../m/a.sqlite", "@/m//a.sqlite"],
        "key rotate",
        None,
        "none",
    ),
    ([], "key rotate", None, "none"),
    ([], "key rotate", None, "dir755"),
    (["@/m/a.sqlite"], "backup restore", ("spawn", 0), "none"),
    (["@/m/a.sqlite"], "backup restore", ("lock", 0), "none"),
    (["@/m/a.sqlite", "@/m/b.sqlite"], "log accept-history", ("spawn", 1), "none"),
    (["@/m/a.sqlite", "@/m/b.sqlite"], "log accept-history", ("lock", 1), "none"),
    (["@/m/a.sqlite", "@/m/b.sqlite"], "key rotate", ("lock", 0), "dir755"),
    (["@/m/mém dir/文.sqlite"], "key rotate", ("lock", 0), "none"),
    (["@/m/a.sqlite"], "backup restore", None, "file"),
    (["@/m/a.sqlite"], "backup restore", None, "under_file"),
    (["@/m/a.sqlite"], "key rotate", None, "dangling_link"),
    (["@/m/a.sqlite"], "key rotate", None, "link_to_file"),
    (["@/m/a.sqlite"], "backup restore", None, "fifo_lock"),
    (["@/m//a.sqlite"], "backup restore", ("lock", 0), "none"),
]


def _probe(path: Path) -> bool | None | dict[str, Any]:
    """Whether another holder has the lock file at ``path`` (null: no
    file; the class where `try_lock` raises)."""
    if not path.exists():
        return None
    try:
        got = dc.try_lock(path)
    except OSError as error:
        return {"raised": type(error).__name__}
    if got is None:
        return True
    dc.release_lock(got)
    return False


@contextmanager
def _catching(caught: list[OSError]) -> Iterator[None]:
    """Record each OSError `daemon_locks`' folder step and `try_lock`
    raise, as they pass."""
    from bettermemory import _fsutil

    def recording(call: Any) -> Any:
        def wrapper(*args: Any, **kwargs: Any) -> Any:
            try:
                return call(*args, **kwargs)
            except OSError as error:
                caught.append(error)
                raise

        return wrapper

    with (
        mock.patch.object(
            _fsutil,
            "ensure_owner_only_dir",
            recording(_fsutil.ensure_owner_only_dir),
        ),
        mock.patch.object(dc, "try_lock", recording(dc.try_lock)),
    ):
        yield


def _locks_row(
    stores: list[str], command: str, hold: tuple[str, int] | None, state: str
) -> dict[str, Any]:
    with _scratch() as root:
        os.makedirs(os.path.join(root, "m"))
        state_dir = {
            "under_file": Path(root, "f", "s"),
            "dangling_link": Path(root, "a", "s"),
            "link_to_file": Path(root, "a", "s"),
        }.get(state, Path(root, "s"))
        files = [Path(s.replace("@", root)) for s in stores]
        if state == "dir755":
            state_dir.mkdir(mode=0o755)
            os.chmod(state_dir, 0o755)
        elif state in ("file", "under_file"):
            Path(root, "s" if state == "file" else "f").write_bytes(b"")
        elif state == "dangling_link":
            os.symlink("nowhere", os.path.join(root, "a"))
        elif state == "link_to_file":
            Path(root, "f").write_bytes(b"")
            os.symlink("f", os.path.join(root, "a"))
        elif state == "fifo_lock":
            state_dir.mkdir(mode=0o700)
            _mkfifo(dc.lock_file_for(state_dir, files[0]))
        row: dict[str, Any] = {
            "k": "locks",
            "stores": [s.replace("@", "<scratch>") for s in stores],
            "command": command,
            "hold": list(hold) if hold else None,
            "state": state,
        }
        holder = None
        if hold is not None:
            state_dir.mkdir(mode=0o700, exist_ok=True)
            which, index = hold
            path = (dc.spawn_lock_file_for if which == "spawn" else dc.lock_file_for)(
                state_dir, files[index]
            )
            holder = open(path, "a+b")  # noqa: SIM115
            _flock(holder)
        pairs = [
            (dc.spawn_lock_file_for(state_dir, f), dc.lock_file_for(state_dir, f))
            for f in files
        ]
        caught: list[OSError] = []
        try:
            with _catching(caught):
                block = dc.daemon_locks(state_dir, files, command=command)
                reason = block.__enter__()
            try:
                row["reason"] = None if reason is None else _back(root, reason)
                if caught:
                    assert reason is not None
                    assert reason.startswith("the daemon locks under ")
                    row["error"] = _raised(caught[-1])
                listed = sorted(os.listdir(state_dir)) if state_dir.is_dir() else None
                row["files"] = (
                    None if listed is None else sorted(_back(root, n) for n in listed)
                )
                row["inside"] = [[_probe(p) for p in pair] for pair in pairs]
            finally:
                block.__exit__(None, None, None)
            row["after"] = [[_probe(p) for p in pair] for pair in pairs]
        finally:
            if holder is not None:
                holder.close()
        row["dir_mode"] = _mode(str(state_dir)) if state_dir.is_dir() else None
        return row


#: pid_alive's inputs: an int's decimal text, a bool, "self" or "child".
PIDS: list[str | bool] = [
    "self",
    "child",
    "0",
    "-1",
    "-18446744073709551616",
    "1",
    True,
    False,
    "2147483647",
    "2147483648",
    "4294967295",
    "4294967296",
    "18446744073709551616",
]


def _pid_row(x: str | bool) -> dict[str, Any]:
    if x == "self":
        pid: int = os.getpid()
    elif x == "child":
        child = subprocess.Popen(["true"])
        child.wait()
        pid = child.pid
    elif isinstance(x, bool):
        pid = x
    else:
        pid = int(x)
    row: dict[str, Any] = {"k": "pid", "x": x}
    try:
        row["r"] = dc.pid_alive(pid)
    except Exception as error:  # noqa: BLE001
        row["r"] = {"raised": type(error).__name__}
    if pid == 1 and sys.platform != "win32":
        row["role"] = "root" if os.getuid() == 0 else "user"
    return row


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    rows.extend(_try_row(case, path, mask) for case, path, mask in TRIES)
    rows.extend(_acquire_row(w, c, f) for w, c, f in ACQUIRES)
    rows.extend(_locks_row(s, c, h, st) for s, c, h, st in LOCKS)
    rows.extend(_pid_row(x) for x in PIDS)
    header = {"count": len(rows), "poll": repr(dc._POLL_SECONDS)}
    return {"daemon_lock.jsonl": jsonl([header, *rows])}
