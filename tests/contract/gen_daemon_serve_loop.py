"""Fixtures: the daemon's serve loop around its store (``daemon_serve_loop.jsonl``,
ungated).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_loop.rs``. This pins
`daemon`'s `serve` (the store's lock taken, ``DAEMON_HELD_STATUS``
without serving, the lock given back last), `_watch_lifespan`'s order
and `_serve_locked`'s closures (``shutdown``, ``save``, ``orphaned``,
``settle``, ``store_gone``, ``optimize``, ``optimized``) over scripted
effects.

The first line is a header. Rows by ``k``:

- ``held``: the real `serve` with `lock_file_for` answering a fixed path,
  `acquire_lock` answering ``lock`` (``true`` a handle, ``false`` None)
  and `_serve_locked` ending as ``ends`` (``"returned"`` with 0, or the
  class it raises). ``calls`` lists the effects in order (``acquire`` with
  its wait, ``serve_locked``, ``release``), ``logs`` the lines logged,
  ``end`` the status returned or the class raised.
- ``loop``: the real `_serve_locked` over a scripted server, watch,
  store and `save_orphan`. The server's run enters the app's lifespan
  (`_watch_lifespan`'s, around a stand-in for `_wire_app`'s), waits for
  the optimizer's first run, plays ``script`` (``"gone"``: the watch's
  callback from another thread, then a wait for the server to be asked
  to exit; ``"down"``: the shutdown callback `build_app` was given) and
  leaves the lifespan. ``saves`` is what each `save_orphan` call does
  (an orphan's path, ``null`` for None, or ``"raise"`` for a
  RuntimeError), ``moved`` what each `watch.moved()` answers,
  ``optimize`` whether the scheduled `optimize_apart` raises. ``events``
  is every effect in order, ``logs`` the lines logged (message only),
  ``end`` ``0`` or the class raised.
"""

from __future__ import annotations

import asyncio
import logging
import secrets
import signal
import threading
import time
from collections.abc import AsyncIterator, Iterator
from contextlib import asynccontextmanager, contextmanager
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import daemon, store_index
from bettermemory._daemon_client import DAEMON_HELD_STATUS, LOCK_WAIT_SECONDS

from ._common import jsonl

STORE = "/nonexistent-bm-fixture/store.db"
STATE = "/nonexistent-bm-fixture/state"
LOCK = "/nonexistent-bm-fixture/state/store.lock"
ORPHAN_A = "/nonexistent-bm-fixture/store.orphaned-20261012T053900Z.sqlite"
ORPHAN_B = "/nonexistent-bm-fixture/store.orphaned-20261012T053900Z-2.sqlite"
STARTED = datetime(2026, 10, 12, 5, 39, tzinfo=timezone.utc)
FILES = [("", (1, 2)), ("-wal", (1, 3))]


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


_CLASSES: dict[str, type[BaseException]] = {
    "RuntimeError": RuntimeError,
    "KeyboardInterrupt": KeyboardInterrupt,
    "SystemExit": SystemExit,
}


# ---------------------------------------------------------------------------
# serve: the lock
# ---------------------------------------------------------------------------


def _held_row(lock: bool, ends: str) -> dict[str, Any]:
    calls: list[Any] = []

    def acquire(path: Path, *, wait: float) -> Any:
        assert str(path) == LOCK
        calls.append(["acquire", wait])
        return "handle" if lock else None

    def release(handle: Any) -> None:
        assert handle == "handle"
        calls.append(["release"])

    def serve_locked(**kwargs: Any) -> int:
        calls.append(["serve_locked"])
        if ends != "returned":
            raise _CLASSES[ends]("serving failed")
        return 0

    store = SimpleNamespace(path=Path(STORE))
    end: Any
    with (
        _logs() as logs,
        mock.patch.object(daemon, "lock_file_for", lambda d, p: Path(LOCK)),
        mock.patch.object(daemon, "acquire_lock", acquire),
        mock.patch.object(daemon, "release_lock", release),
        mock.patch.object(daemon, "_serve_locked", serve_locked),
    ):
        try:
            end = daemon.serve(
                config=SimpleNamespace(),  # type: ignore[arg-type]
                store=store,  # type: ignore[arg-type]
                state_dir=Path(STATE),
            )
        except BaseException as exc:
            end = type(exc).__name__
    return {
        "k": "held",
        "lock": lock,
        "ends": ends,
        "calls": calls,
        "logs": logs,
        "end": end,
    }


# ---------------------------------------------------------------------------
# _serve_locked: the closures over a scripted server
# ---------------------------------------------------------------------------


def _loop_row(
    script: list[str],
    saves: list[Any],
    moved: list[bool],
    optimize_raises: bool = False,
) -> dict[str, Any]:
    events: list[Any] = []
    planned = list(saves)
    saves = list(saves)
    moves = list(moved)
    given: dict[str, Any] = {}

    class Watch:
        def __init__(self, path: Path, on_removed: Any, *, interval: float) -> None:
            assert str(path) == STORE and interval == daemon.STORE_WATCH_SECONDS
            self.on_removed = on_removed
            self.started_at = STARTED
            self.files = FILES
            given["watch"] = self

        def start(self) -> None:
            events.append(["watch_start"])

        def moved(self) -> bool:
            answer = moves.pop(0) if moves else False
            events.append(["moved", answer])
            return answer

        def stop(self) -> None:
            events.append(["watch_stop"])

    def save_orphan(
        store_: Any, *, into: Any, successor_after: Any, own_files: Any
    ) -> Any:
        assert successor_after == STARTED and own_files == FILES
        outcome = saves.pop(0) if saves else None
        events.append(["save", None if into is None else str(into), outcome])
        if outcome == "raise":
            raise RuntimeError("the backup failed")
        return None if outcome is None else Path(outcome)

    def optimize_apart(store_: Any, why: str) -> bool:
        events.append(["optimize_apart", why])
        if optimize_raises:
            raise RuntimeError("disk I/O error")
        return True

    def optimize(store_: Any, *, why: str) -> bool:
        events.append(["optimize", why])
        return True

    def build_app(**kwargs: Any) -> Any:
        given["shutdown"] = kwargs["shutdown"]
        events.append(["build_app", kwargs["token"], kwargs["port"]])

        @asynccontextmanager
        async def lifespan(served: Any) -> AsyncIterator[None]:
            events.append(["lifespan_enter"])
            try:
                yield None
            finally:
                events.append(["close_workers"])

        return SimpleNamespace(
            router=SimpleNamespace(lifespan_context=lifespan),
            state=SimpleNamespace(
                close_workers=lambda: events.append(["close_workers"]),
                finish_workers=lambda: events.append(["finish_workers"]),
            ),
        )

    class Server:
        def __init__(self, config: Any) -> None:
            self._exit = False
            self.app = config.app

        @property
        def should_exit(self) -> bool:
            return self._exit

        @should_exit.setter
        def should_exit(self, value: bool) -> None:
            events.append(["should_exit"])
            self._exit = value

        def run(self, sockets: Any) -> None:
            asyncio.run(self._main())

        async def _main(self) -> None:
            async with self.app.router.lifespan_context(self.app):
                await _until(lambda: any(e[0] == "optimize_apart" for e in events))
                await asyncio.sleep(0.01)
                for step in script:
                    if step == "gone":
                        thread = threading.Thread(target=given["watch"].on_removed)
                        thread.start()
                        thread.join()
                        await _until(lambda: self._exit)
                    else:
                        given["shutdown"]()

    sock = SimpleNamespace(
        getsockname=lambda: ("127.0.0.1", 7397),
        close=lambda: events.append(["sock_close"]),
    )
    store = SimpleNamespace(
        path=Path(STORE), close=lambda: events.append(["close_store"])
    )
    config = SimpleNamespace(daemon=SimpleNamespace(port=7397))
    end: Any = 0
    with (
        _logs() as logs,
        mock.patch.object(
            daemon, "_migrate_at_start", lambda s, c: events.append(["migrate"])
        ),
        mock.patch.object(daemon, "bind", lambda h, p: _bound(events, h, p, sock)),
        mock.patch.object(secrets, "token_hex", lambda n: "t" * (2 * n)),
        mock.patch.object(daemon, "_StoreWatch", Watch),
        mock.patch.object(daemon, "save_orphan", save_orphan),
        mock.patch.object(daemon, "build_app", build_app),
        mock.patch.object(
            daemon, "_write_daemon_state", lambda *a: events.append(["write_state"])
        ),
        mock.patch.object(signal, "signal", lambda s, h: _sigterm(events, s)),
        mock.patch.object(store_index, "optimize_apart", optimize_apart),
        mock.patch.object(store_index, "optimize", optimize),
        mock.patch.object(
            daemon, "remove_state", lambda *a, **k: events.append(["remove_state"])
        ),
        mock.patch("uvicorn.Server", Server),
    ):
        try:
            end = daemon._serve_locked(
                config=config,  # type: ignore[arg-type]
                store=store,  # type: ignore[arg-type]
                state_dir=Path(STATE),
                port=None,
                host="127.0.0.1",
            )
        except BaseException as exc:
            end = type(exc).__name__
    return {
        "k": "loop",
        "script": script,
        "saves": planned,
        "moved": moved,
        "optimize": optimize_raises,
        "events": events,
        "logs": [line.split("\nTraceback")[0] for line in logs],
        "end": end,
    }


def _bound(events: list[Any], host: str, port: int, sock: Any) -> Any:
    events.append(["bind", host, port])
    return sock


def _sigterm(events: list[Any], signum: int) -> None:
    # asyncio.run installs its own SIGINT handler through the same call.
    if signum == signal.SIGTERM:
        events.append(["sigterm"])


async def _until(ready: Any) -> None:
    deadline = time.monotonic() + 10.0
    while not ready():
        if time.monotonic() > deadline:
            raise RuntimeError("the scripted server waited too long")
        await asyncio.sleep(0.001)


LOOPS: list[tuple[list[str], list[Any], list[bool], bool]] = [
    ([], [], [False], False),
    ([], [ORPHAN_A], [True], False),
    (["down"], [], [False], False),
    (["down"], [ORPHAN_A], [True], False),
    (["gone"], [ORPHAN_A, ORPHAN_A], [], False),
    (["gone"], ["raise", ORPHAN_B], [True], False),
    (["gone"], [None, ORPHAN_B], [True], False),
    (["gone"], [None], [False], False),
    (["gone"], ["raise"], [False], False),
    (["gone"], [ORPHAN_A, "raise"], [], False),
    (["down", "gone"], [ORPHAN_A, ORPHAN_A], [], False),
    (["gone"], [None, "raise"], [True], False),
    ([], [], [False], True),
    (["gone"], [ORPHAN_A, ORPHAN_A], [], True),
]


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    for lock in (True, False):
        for ends in ("returned", "RuntimeError", "KeyboardInterrupt", "SystemExit"):
            rows.append(_held_row(lock, ends))
    for script, saves, moved, raises in LOOPS:
        rows.append(_loop_row(script, saves, moved, raises))
    header = {
        "count": len(rows),
        "store": STORE,
        "lock": LOCK,
        "lock_wait_seconds": LOCK_WAIT_SECONDS,
        "held_status": DAEMON_HELD_STATUS,
    }
    return {"daemon_serve_loop.jsonl": jsonl([header, *rows])}
