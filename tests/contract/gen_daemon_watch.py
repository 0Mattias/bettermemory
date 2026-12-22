"""Fixtures: the daemon's store watch (``daemon_watch.jsonl``, ungated,
and ``daemon_watch_posix.jsonl``, POSIX only).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_watch.rs``. This pins
`daemon`'s `_StoreWatch` (its path, `start`, `moved`, `_run` and
`stop`), `STORE_WATCH_SECONDS`, `OPTIMIZE_EVERY_SECONDS` and `_SIBLINGS`.

The first line of each file is a header. In ``daemon_watch.jsonl`` the
watch runs over a scripted `os.stat`, clock, thread and stop event, so
no row depends on the machine. A stat script ``stat`` maps a suffix of
the watch's path (``""``, ``"-wal"``, ``"-shm"``) to the answers its
stats give in turn: ``[dev, ino]``, or an exception ``{"class", "text"}``
(``text`` is ``str(exc)`` of the exception built, its errno numbers
written out so no row follows the host's table); a suffix whose answers
are spent raises FileNotFoundError. ``stats`` lists the suffixes stat'ed,
in order; ``logs`` the warnings logged, formatted. Rows by ``k``:

- ``path``: `_StoreWatch(path)` with ``os.getcwd`` answering ``cwd``:
  ``r`` its ``_path``;
- ``start``: `start()` with ``sys.platform`` answering ``platform``,
  ``times`` starts in a row: ``r`` each answer (or ``{"raised": class}``),
  ``identity``, ``files`` (``[suffix, [dev, ino]]`` in the dict's order),
  ``started_at`` (the scripted clock's answer, ``"T<n>"``, its n counting
  the clock's calls), ``thread`` (each thread made: its name, whether a
  daemon thread, whether started);
- ``moved``: `start()` and then ``ticks`` calls of `moved()`, each answer
  in ``r`` (``started`` the start's answer);
- ``run``: `start()` and then `_run()` with the stop event's waits
  answering ``waits`` in turn (then True): ``intervals`` the timeouts the
  waits were given, ``removed`` how many times the callback ran, ``end``
  ``"returned"`` or the class raised;
- ``stop``: `stop()` with and without a start: ``set`` whether the event
  was set, ``joined`` the join timeouts;
- ``event``: a real `threading.Event`'s `wait(timeout)` (``timeout`` its
  repr), set first where ``preset``: ``r`` the answer or the class
  raised. A timeout past `threading.TIMEOUT_MAX` raises OverflowError;
  the port waits until the event is set (``reference``, ``difference``:
  stated difference D1, listed in the header's ``stated_differences``).

``daemon_watch_posix.jsonl`` runs the real `os.stat` over a scratch
folder (``<scratch>``), with the thread scripted: ``before`` the steps
that make the files, then the watch on ``path`` (relative to ``cwd``,
the scratch folder, where given), then ``after`` the steps run before
`moved()`. A step is ``[op, name...]`` relative to the scratch folder:
``write`` a new file, ``overwrite`` one in place, ``copy`` one file's
bytes into another (`shutil.copyfile`), ``mkdir``, ``rename``,
``unlink``, ``symlink target name``, ``link`` (a hard link) ``src dst``.
``r`` is the start's answer, ``files`` the suffixes recorded,
``same`` whether the identity is ``os.stat`` of ``target`` taken before
the steps after, ``moved`` the answer, ``logs`` the warnings. The log
texts quote ``os.strerror`` of ENOENT and ENOTDIR, which glibc and macOS
spell alike with the same numbers.
"""

from __future__ import annotations

import errno
import inspect
import logging
import os
import shutil
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import daemon

from ._common import jsonl

_CLASSES: dict[str, type[BaseException]] = {
    "FileNotFoundError": FileNotFoundError,
    "NotADirectoryError": NotADirectoryError,
    "PermissionError": PermissionError,
    "TimeoutError": TimeoutError,
    "InterruptedError": InterruptedError,
    "OSError": OSError,
    "ValueError": ValueError,
}


class _Logs(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.texts: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.texts.append(f"{record.levelname} {record.getMessage()}")


@contextmanager
def _logs() -> Iterator[list[str]]:
    handler = _Logs()
    daemon.log.addHandler(handler)
    level = daemon.log.level
    daemon.log.setLevel(logging.DEBUG)
    try:
        yield handler.texts
    finally:
        daemon.log.removeHandler(handler)
        daemon.log.setLevel(level)


class _Thread:
    made: list[_Thread] = []

    def __init__(self, *, target: Any, name: str, daemon: bool) -> None:
        self.target = target
        self.name = name
        self.daemon = daemon
        self.started = False
        self.joins: list[Any] = []
        _Thread.made.append(self)

    def start(self) -> None:
        self.started = True

    def join(self, timeout: Any = None) -> None:
        self.joins.append(timeout)


class _Clock:
    def __init__(self) -> None:
        self.calls = 0

    def now(self, tz: Any = None) -> str:
        assert tz is daemon.timezone.utc
        self.calls += 1
        return f"T{self.calls}"


class _Event:
    def __init__(self, waits: list[bool]) -> None:
        self.waits = list(waits)
        self.intervals: list[str] = []
        self.was_set = False

    def wait(self, timeout: float) -> bool:
        self.intervals.append(repr(timeout))
        return self.waits.pop(0) if self.waits else True

    def set(self) -> None:
        self.was_set = True


def _exception(spec: dict[str, Any], path: str) -> BaseException:
    args = [path if a == "@" else a for a in spec["args"]]
    return _CLASSES[spec["class"]](*args)


def _script(
    watch_path: str, script: dict[str, list[Any]], stats: list[str]
) -> tuple[Any, dict[str, list[Any]]]:
    queues = {k: list(v) for k, v in script.items()}
    shown: dict[str, list[Any]] = {}
    for suffix, answers in script.items():
        shown[suffix] = []
        for a in answers:
            if isinstance(a, dict):
                exc = _exception(a, watch_path + suffix)
                shown[suffix].append({"class": type(exc).__name__, "text": str(exc)})
            else:
                shown[suffix].append(a)

    def fake_stat(path: Any, *args: Any, **kwargs: Any) -> Any:
        text = os.fspath(path)
        assert text.startswith(watch_path), text
        suffix = text[len(watch_path) :]
        stats.append(suffix)
        queue = queues.get(suffix, [])
        if not queue:
            raise FileNotFoundError(errno.ENOENT, "No such file or directory", text)
        answer = queue.pop(0)
        if isinstance(answer, dict):
            raise _exception(answer, text)
        return mock.Mock(st_dev=answer[0], st_ino=answer[1])

    return fake_stat, shown


_WATCH = "/srv/bm/store.db"


@contextmanager
def _scripted(
    script: dict[str, list[Any]], platform: str = "linux"
) -> Iterator[dict[str, Any]]:
    _Thread.made = []
    stats: list[str] = []
    fake_stat, shown = _script(_WATCH, script, stats)
    clock = _Clock()
    removed: list[int] = []
    watch = daemon._StoreWatch(Path(_WATCH), lambda: removed.append(1), interval=30.0)
    with (
        _logs() as logs,
        mock.patch.object(daemon.os, "stat", fake_stat),
        mock.patch.object(daemon.sys, "platform", platform),
        mock.patch.object(daemon, "datetime", clock),
        mock.patch.object(daemon.threading, "Thread", _Thread),
    ):
        yield {
            "watch": watch,
            "stats": stats,
            "shown": shown,
            "logs": logs,
            "removed": removed,
            "clock": clock,
        }


def _call(f: Any) -> Any:
    try:
        return f()
    except Exception as exc:  # noqa: BLE001
        return {"raised": type(exc).__name__}


def _state(ctx: dict[str, Any]) -> dict[str, Any]:
    watch = ctx["watch"]
    return {
        "identity": list(watch.identity) if watch.identity is not None else None,
        "files": [[k, list(v)] for k, v in watch.files.items()],
        "started_at": watch.started_at,
        "thread": [[t.name, t.daemon, t.started] for t in _Thread.made],
        "stats": ctx["stats"],
        "logs": ctx["logs"],
    }


def _err(cls: str, *args: Any) -> dict[str, Any]:
    return {"class": cls, "args": list(args)}


EACCES = _err("PermissionError", errno.EACCES, "Permission denied", "@")
EIO = _err("OSError", errno.EIO, "Input/output error", "@")
ELOOP = _err("OSError", 40, "Too many levels of symbolic links", "@")
ENOENT = _err("FileNotFoundError", errno.ENOENT, "No such file or directory", "@")
ENOTDIR = _err("NotADirectoryError", errno.ENOTDIR, "Not a directory", "@")
ETIMEDOUT = _err("TimeoutError", 110, "Operation timed out", "@")
EINTR = _err("InterruptedError", errno.EINTR, "Interrupted system call")
BARE = _err("OSError")
WORDS = _err("OSError", "no errno, only words")
VALUE = _err("ValueError", "embedded null byte")

#: (script, platform, times)
STARTS: list[tuple[dict[str, list[Any]], str, int]] = [
    ({"": [[1, 10]]}, "linux", 1),
    ({"": [[1, 10]], "-wal": [[1, 11]]}, "linux", 1),
    ({"": [[1, 10]], "-shm": [[1, 12]]}, "linux", 1),
    ({"": [[1, 10]], "-wal": [[1, 11]], "-shm": [[1, 12]]}, "darwin", 1),
    ({"": [[1, 10]], "-wal": [[2, 10]], "-shm": [[1, 10]]}, "linux", 1),
    ({"": [[0, 0]]}, "linux", 1),
    ({"": [[2**64 - 1, 2**64 - 1]]}, "linux", 1),
    ({"": [[1, 10]]}, "win32", 1),
    ({"": [ENOENT]}, "linux", 1),
    ({}, "linux", 1),
    ({"": [ENOTDIR]}, "linux", 1),
    ({"": [EACCES]}, "linux", 1),
    ({"": [EIO]}, "linux", 1),
    ({"": [ELOOP]}, "linux", 1),
    ({"": [BARE]}, "linux", 1),
    ({"": [WORDS]}, "linux", 1),
    ({"": [EINTR]}, "linux", 1),
    ({"": [VALUE]}, "linux", 1),
    ({"": [[1, 10]], "-wal": [EACCES], "-shm": [[1, 12]]}, "linux", 1),
    ({"": [[1, 10]], "-wal": [EIO], "-shm": [ENOTDIR]}, "linux", 1),
    ({"": [[1, 10]], "-wal": [VALUE]}, "linux", 1),
    ({"": [[1, 10]], "-wal": [[1, 11]], "-shm": [VALUE]}, "linux", 1),
    ({"": [[1, 10], [1, 20]], "-wal": [[1, 11]]}, "linux", 2),
    ({"": [[1, 10], ENOENT], "-wal": [[1, 11]]}, "linux", 2),
    ({"": [ENOENT, [1, 10]]}, "linux", 2),
]


def _start_row(
    script: dict[str, list[Any]], platform: str, times: int
) -> dict[str, Any]:
    with _scripted(script, platform) as ctx:
        r = [_call(ctx["watch"].start) for _ in range(times)]
        return {
            "k": "start",
            "platform": platform,
            "times": times,
            "stat": ctx["shown"],
            "r": r,
            **_state(ctx),
        }


#: (script, ticks)
MOVES: list[tuple[dict[str, list[Any]], int]] = [
    ({"": [[1, 10], [1, 10], [1, 10]]}, 2),
    ({"": [[1, 10], [1, 11]]}, 1),
    ({"": [[1, 10], [2, 10]]}, 1),
    ({"": [[1, 10], [10, 1]]}, 1),
    ({"": [[1, 10]]}, 1),
    ({"": [[1, 10], ENOTDIR]}, 1),
    ({"": [[1, 10], ENOENT, [1, 10]]}, 2),
    ({"": [[1, 10], EACCES, [1, 10], [1, 11]]}, 3),
    ({"": [[1, 10], EIO, ELOOP, ETIMEDOUT]}, 3),
    ({"": [[1, 10], BARE, WORDS, EINTR]}, 3),
    ({"": [[1, 10], VALUE, [1, 10]]}, 2),
    ({"": [ENOENT, [1, 10]]}, 2),
    ({"": [[1, 10], [1, 10]], "-wal": [[1, 11]]}, 1),
    ({"": [[1, 10], [1, 10]], "-wal": [[1, 11], [1, 99]]}, 1),
    ({"": [[1, 10]]}, 0),
]


def _moved_row(script: dict[str, list[Any]], ticks: int, start: bool) -> dict[str, Any]:
    with _scripted(script) as ctx:
        started = _call(ctx["watch"].start) if start else None
        r = [_call(ctx["watch"].moved) for _ in range(ticks)]
        return {
            "k": "moved",
            "start": start,
            "stat": ctx["shown"],
            "started": started,
            "ticks": ticks,
            "r": r,
            **_state(ctx),
        }


#: (script, waits, interval)
RUNS: list[tuple[dict[str, list[Any]], list[bool], float]] = [
    ({"": [[1, 10], [1, 10], [1, 10]]}, [False, False, True], 30.0),
    ({"": [[1, 10], [1, 10], [1, 11], [1, 10]]}, [False, False, False, False], 30.0),
    ({"": [[1, 10]]}, [False], 0.05),
    ({"": [[1, 10], EACCES, [9, 9]]}, [False, False, False], 0.0),
    ({"": [[1, 10], VALUE]}, [False, False], -1.0),
    ({"": [[1, 10]]}, [True], 1e300),
    ({"": [[1, 10], ENOTDIR]}, [False], 2.5),
]


def _run_row(
    script: dict[str, list[Any]], waits: list[bool], interval: float
) -> dict[str, Any]:
    with _scripted(script) as ctx:
        watch = ctx["watch"]
        watch._interval = interval
        started = _call(watch.start)
        event = _Event(waits)
        watch._stop = event
        end = _call(watch._run)
        return {
            "k": "run",
            "stat": ctx["shown"],
            "waits": waits,
            "interval": repr(interval),
            "started": started,
            "intervals": event.intervals,
            "removed": len(ctx["removed"]),
            "end": "returned" if end is None else end["raised"],
            **_state(ctx),
        }


def _stop_rows() -> list[dict[str, Any]]:
    rows = []
    for start in (False, True):
        with _scripted({"": [[1, 10]]}) as ctx:
            watch = ctx["watch"]
            if start:
                watch.start()
            event = _Event([])
            watch._stop = event
            watch.stop()
            watch.stop(2.5)
            rows.append(
                {
                    "k": "stop",
                    "start": start,
                    "set": event.was_set,
                    "joined": [[repr(j) for j in t.joins] for t in _Thread.made],
                }
            )
    return rows


#: (path, cwd)
PATHS: list[tuple[str, str]] = [
    ("/srv/bm/store.db", "/w"),
    ("store.db", "/w"),
    ("store.db", "/"),
    ("./a/../store.db", "/w/x"),
    ("../../../store.db", "/w/x"),
    ("/srv//bm/./store.db/", "/w"),
    ("//srv/store.db", "/w"),
    ("///srv/store.db", "/w"),
    ("", "/w"),
    (".", "/w"),
    ("a/b/", "//w"),
    ("café.db", "/w/é"),
]


def _path_row(path: str, cwd: str) -> dict[str, Any]:
    with mock.patch("os.getcwd", return_value=cwd):
        watch = daemon._StoreWatch(Path(path), lambda: None, interval=1.0)
    return {"k": "path", "path": path, "cwd": cwd, "r": str(watch._path)}


#: (timeout, preset)
EVENTS: list[tuple[float, bool]] = [
    (0.0, False),
    (-1.0, False),
    (float("nan"), False),
    (0.01, False),
    (0.0, True),
    (-1.0, True),
    (1e300, True),
    (1e300, False),
    (float("inf"), False),
]


def _event_row(timeout: float, preset: bool) -> dict[str, Any]:
    import threading

    event = threading.Event()
    if preset:
        event.set()
    row: dict[str, Any] = {"k": "event", "timeout": repr(timeout), "preset": preset}
    try:
        row["r"] = event.wait(timeout)
    except OverflowError as exc:
        row["r"] = {"raised": type(exc).__name__}
        row["reference"] = "OverflowError past threading.TIMEOUT_MAX"
        row["difference"] = "D1"
    return row


def generate_scripted() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    rows.extend(_path_row(p, c) for p, c in PATHS)
    rows.extend(_start_row(s, p, t) for s, p, t in STARTS)
    rows.extend(_moved_row(s, t, True) for s, t in MOVES)
    rows.append(_moved_row({"": [[1, 10]]}, 2, False))
    rows.extend(_run_row(s, w, i) for s, w, i in RUNS)
    rows.extend(_stop_rows())
    rows.extend(_event_row(t, p) for t, p in EVENTS)
    return rows


# ---------------------------------------------------------------------------
# Over the real file system
# ---------------------------------------------------------------------------

#: (name, before, path, cwd?, target, after)
SCENES: list[tuple[str, list[list[str]], str, bool, str, list[list[str]]]] = [
    ("plain", [["write", "s.db"]], "s.db", False, "s.db", []),
    ("wal", [["write", "s.db"], ["write", "s.db-wal"]], "s.db", False, "s.db", []),
    (
        "both",
        [["write", "s.db"], ["write", "s.db-wal"], ["write", "s.db-shm"]],
        "s.db",
        False,
        "s.db",
        [],
    ),
    ("shm_dir", [["write", "s.db"], ["mkdir", "s.db-shm"]], "s.db", False, "s.db", []),
    ("relative", [["write", "s.db"]], "s.db", True, "s.db", []),
    (
        "relative_dots",
        [["mkdir", "d"], ["write", "s.db"]],
        "d/../s.db",
        True,
        "s.db",
        [],
    ),
    ("overwrite", [["write", "s.db"]], "s.db", False, "s.db", [["overwrite", "s.db"]]),
    (
        "copy_over",
        [["write", "s.db"], ["write", "o.db"]],
        "s.db",
        False,
        "s.db",
        [["copy", "o.db", "s.db"]],
    ),
    (
        "rename_over",
        [["write", "s.db"], ["write", "t.db"]],
        "s.db",
        False,
        "s.db",
        [["rename", "t.db", "s.db"]],
    ),
    ("unlink", [["write", "s.db"]], "s.db", False, "s.db", [["unlink", "s.db"]]),
    (
        "unlink_recreate",
        [["write", "s.db"], ["write", "t.db"]],
        "s.db",
        False,
        "s.db",
        [["unlink", "s.db"], ["rename", "t.db", "s.db"]],
    ),
    (
        "dir_over",
        [["write", "s.db"]],
        "s.db",
        False,
        "s.db",
        [["mkdir", "t"], ["unlink", "s.db"], ["rename", "t", "s.db"]],
    ),
    (
        "parent_moved",
        [["mkdir", "d"], ["write", "d/s.db"]],
        "d/s.db",
        False,
        "d/s.db",
        [["rename", "d", "e"]],
    ),
    (
        "parent_file",
        [["mkdir", "d"], ["write", "d/s.db"]],
        "d/s.db",
        False,
        "d/s.db",
        [["rename", "d", "e"], ["write", "d"]],
    ),
    (
        "hard_swap",
        [["write", "s.db"]],
        "s.db",
        False,
        "s.db",
        [["link", "s.db", "h.db"], ["unlink", "s.db"], ["rename", "h.db", "s.db"]],
    ),
    (
        "wal_replaced",
        [["write", "s.db"], ["write", "s.db-wal"], ["write", "t"]],
        "s.db",
        False,
        "s.db",
        [["rename", "t", "s.db-wal"]],
    ),
    (
        "link",
        [["write", "r.db"], ["symlink", "r.db", "s.db"]],
        "s.db",
        False,
        "r.db",
        [],
    ),
    (
        "link_retarget",
        [["write", "r.db"], ["write", "o.db"], ["symlink", "r.db", "s.db"]],
        "s.db",
        False,
        "r.db",
        [["unlink", "s.db"], ["symlink", "o.db", "s.db"]],
    ),
    (
        "link_same_target",
        [["write", "r.db"], ["symlink", "r.db", "s.db"]],
        "s.db",
        False,
        "r.db",
        [["unlink", "s.db"], ["symlink", "r.db", "s.db"]],
    ),
    (
        "link_target_replaced",
        [["write", "r.db"], ["write", "t.db"], ["symlink", "r.db", "s.db"]],
        "s.db",
        False,
        "r.db",
        [["rename", "t.db", "r.db"]],
    ),
    (
        "link_dangles",
        [["write", "r.db"], ["symlink", "r.db", "s.db"]],
        "s.db",
        False,
        "r.db",
        [["unlink", "r.db"]],
    ),
    (
        "link_dir",
        [["mkdir", "real"], ["write", "real/s.db"], ["symlink", "real", "d"]],
        "d/s.db",
        False,
        "real/s.db",
        [["unlink", "d"], ["mkdir", "d"], ["write", "d/s.db"]],
    ),
    ("missing", [], "s.db", False, "", []),
    ("under_file", [["write", "f"]], "f/s.db", False, "", []),
    ("dangling", [["symlink", "nowhere", "s.db"]], "s.db", False, "", []),
]


def _step(root: str, step: list[str]) -> None:
    op, *names = step
    at = [os.path.join(root, n) for n in names]
    if op == "write":
        with open(at[0], "xb") as f:
            f.write(b"SQLite format 3\x00" + at[0][-6:].encode())
    elif op == "overwrite":
        with open(at[0], "r+b") as f:
            f.write(b"rewritten in place")
            f.truncate()
    elif op == "copy":
        shutil.copyfile(at[0], at[1])
    elif op == "mkdir":
        os.mkdir(at[0])
    elif op == "rename":
        os.rename(at[0], at[1])
    elif op == "unlink":
        os.unlink(at[0])
    elif op == "symlink":
        os.symlink(names[0], at[1])
    elif op == "link":
        os.link(at[0], at[1])
    else:
        raise AssertionError(op)


def _scene_row(
    name: str,
    before: list[list[str]],
    path: str,
    relative: bool,
    target: str,
    after: list[list[str]],
) -> dict[str, Any]:
    _Thread.made = []
    with tempfile.TemporaryDirectory() as raw:
        root = os.path.realpath(raw)
        for step in before:
            _step(root, step)
        where = path if relative else os.path.join(root, path)
        here = os.getcwd()
        os.chdir(root)
        try:
            watch = daemon._StoreWatch(Path(where), lambda: None, interval=30.0)
        finally:
            os.chdir(here)
        with _logs() as logs, mock.patch.object(daemon.threading, "Thread", _Thread):
            r = watch.start()
            same = None
            if target:
                st = os.stat(os.path.join(root, target))
                same = watch.identity == (st.st_dev, st.st_ino)
            for step in after:
                _step(root, step)
            moved = watch.moved()
        return {
            "k": "scene",
            "name": name,
            "before": before,
            "path": path,
            "relative": relative,
            "target": target,
            "after": after,
            "watched": str(watch._path).replace(root, "<scratch>"),
            "r": r,
            "files": list(watch.files),
            "started": watch.started_at is not None,
            "same": same,
            "moved": moved,
            "logs": [t.replace(root, "<scratch>") for t in logs],
        }


def _header(rows: list[dict[str, Any]]) -> dict[str, Any]:
    stop = inspect.signature(daemon._StoreWatch.stop).parameters["timeout"].default
    return {
        "count": len(rows),
        "store_watch_seconds": repr(daemon.STORE_WATCH_SECONDS),
        "optimize_every_seconds": repr(daemon.OPTIMIZE_EVERY_SECONDS),
        "siblings": list(daemon._SIBLINGS),
        "stop_timeout": repr(stop),
    }


def generate() -> dict[str, bytes]:
    rows = generate_scripted()
    header = {**_header(rows), "stated_differences": ["D1"]}
    return {"daemon_watch.jsonl": jsonl([header, *rows])}


def generate_posix() -> dict[str, bytes]:
    if sys.platform == "win32":
        raise RuntimeError("daemon_watch_posix is made on POSIX only")
    rows = [_scene_row(*scene) for scene in SCENES]
    return {"daemon_watch_posix.jsonl": jsonl([_header(rows), *rows])}
