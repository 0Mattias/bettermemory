"""Fixtures: the daemon's listener, state file, ordered stop and uvicorn
settings (``daemon_serve.jsonl``, ungated, and ``daemon_serve_posix.jsonl``,
POSIX only).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_serve.rs``. This pins
`daemon`'s `bind`, `_listen_socket`, `_write_daemon_state`,
`_stop_serving` and `_uvicorn_config`.

The first line of each file is a header. Rows of ``daemon_serve.jsonl``
by ``k``:

- ``bind``: the real `bind(host, port)` over loopback sockets, with
  `_listen_socket` spied on. ``port`` is a number, or ``"free"`` (a port
  an ephemeral listener had and gave back), ``"held"`` (a port a listener
  of `bind` holds) or ``"held_plain"`` (one a plain listening socket
  holds). ``calls`` lists each `_listen_socket` call as ``[port, answer]``,
  the port spelled as the row spells it (``0`` the ephemeral request) and
  the answer ``"ok"`` or the class raised. ``r`` is the class raised, or
  what the socket answers: ``host`` its address, ``port`` ``"requested"``
  where it is the port asked for and ``"ephemeral"`` else, ``blocking``,
  ``family``, ``type``, ``idle`` the class `accept()` raises with no
  client waiting, ``accepts`` whether a client's connection is accepted.
  No port number is written.
- ``uvicorn``: `_uvicorn_config(app, host, port)` with ``sys.platform``
  answering ``platform`` and ``FORWARDED_ALLOW_IPS`` set to
  ``forwarded_env`` (unset where null): the settings the port reproduces.

``daemon_serve_posix.jsonl`` holds what POSIX sockets answer and the rows
whose paths are POSIX spellings:

- ``reuse``: ``SO_REUSEADDR`` on the listener `bind` makes;
- ``time_wait``: a port left in TIME_WAIT by a connection this side
  closed first, bound again at once;
- ``state``: the real `_write_daemon_state(state_dir, store, token, port,
  host)` into a scratch state folder, with ``os.getpid``, the clock
  (``started``: `datetime` fields, UTC) and `_version` answering the row's
  values: ``files`` the folder's files and their text, ``logs`` the lines
  logged;
- ``stop``: the real `_stop_serving` over scripted effects. ``faults`` maps
  a step to the class it raises (``finish_workers`` to a list, one per
  call, ``null`` a call that returns), ``settled`` the holder's flag:
  ``calls`` the steps in the order run, ``logs`` the lines logged (their
  message, no traceback), ``end`` ``"returned"`` or the class raised.
  `remove_state` is called with the store's path and ``pid`` this
  process's.
"""

from __future__ import annotations

import logging
import os
import select
import socket
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import daemon, store_index
from bettermemory._daemon_client import HOST as DAEMON_HOST
from bettermemory._daemon_client import PROOF_STATE_KEY

from ._common import jsonl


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


# ---------------------------------------------------------------------------
# bind
# ---------------------------------------------------------------------------

HOST = "127.0.0.1"

#: (host, port)
BINDS: list[tuple[str, Any]] = [
    (HOST, 0),
    (HOST, "free"),
    (HOST, "held"),
    (HOST, "held_plain"),
    ("localhost", 0),
    ("localhost", "held"),
    ("::1", 0),
    ("::1", "free"),
    ("127.0.0.1\x00", 0),
    ("127.0.0.1\x00", "free"),
    (HOST, 65536),
    (HOST, -1),
    (HOST, 1 << 40),
    # `socket.bind`'s checks in order: the host's NUL, the port as a C
    # `int`, the address, then the port's range.
    ("::1", 65536),
    ("127.0.0.1\x00", 1 << 40),
    ("::1", 1 << 40),
    ("localhost", 65536),
]


def _free_port() -> int:
    probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    probe.bind((HOST, 0))
    port = int(probe.getsockname()[1])
    probe.close()
    return port


def _accepts(sock: socket.socket) -> bool:
    client = socket.create_connection(sock.getsockname()[:2], timeout=5)
    try:
        ready, _, _ = select.select([sock], [], [], 5)
        if not ready:
            return False
        conn, _ = sock.accept()
        conn.close()
        return True
    finally:
        client.close()


def _bind_row(host: str, spec: Any) -> dict[str, Any]:
    holder: socket.socket | None = None
    if spec == "free":
        port = _free_port()
    elif spec == "held":
        holder = daemon.bind(HOST, 0)
        port = int(holder.getsockname()[1])
    elif spec == "held_plain":
        holder = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        holder.bind((HOST, 0))
        holder.listen()
        port = int(holder.getsockname()[1])
    else:
        port = spec
    calls: list[list[Any]] = []
    real = daemon._listen_socket

    def spy(h: str, p: int) -> socket.socket:
        named = spec if p == port and p != 0 else p
        try:
            made = real(h, p)
        except BaseException as exc:
            calls.append([named, type(exc).__name__])
            raise
        calls.append([named, "ok"])
        return made

    row: dict[str, Any] = {"k": "bind", "host": host, "port": spec}
    try:
        with mock.patch.object(daemon, "_listen_socket", spy):
            try:
                sock = daemon.bind(host, port)
            except BaseException as exc:
                row["calls"] = calls
                row["r"] = {"raised": type(exc).__name__}
                return row
        try:
            try:
                sock.accept()
                idle = "accepted"
            except OSError as exc:
                idle = type(exc).__name__
            got = int(sock.getsockname()[1])
            row["calls"] = calls
            row["r"] = {
                "host": sock.getsockname()[0],
                "port": "requested" if got == port and port != 0 else "ephemeral",
                "blocking": sock.getblocking(),
                "family": sock.family.name,
                "type": sock.type.name,
                "idle": idle,
                "accepts": _accepts(sock),
            }
        finally:
            sock.close()
    finally:
        if holder is not None:
            holder.close()
    return row


# ---------------------------------------------------------------------------
# _write_daemon_state
# ---------------------------------------------------------------------------

#: (pid, port, token, version, store, started, host)
STATES: list[tuple[int, int, str, str, str, tuple[int, ...], str]] = [
    (
        4242,
        7397,
        "ab" * 32,
        "9.0.0",
        "/nonexistent-bm-fixture/store.db",
        (2026, 12, 22, 10, 30, 5, 123456),
        HOST,
    ),
    (
        1,
        1,
        "00" * 32,
        "9.0.0rc14",
        "/nonexistent-bm-fixture/store.db",
        (2026, 1, 2, 3, 4, 5, 0),
        HOST,
    ),
    (
        99999,
        65535,
        "f0" * 32,
        "9.1.0.dev3+g1234abc",
        "/nonexistent-bm-fixture/café/mémoire.db",
        (2099, 12, 31, 23, 59, 59, 999999),
        "localhost",
    ),
    (
        7,
        40000,
        "",
        "",
        "/nonexistent-bm-fixture/a b/store.db",
        (1999, 6, 1, 0, 0, 0, 1),
        HOST,
    ),
    (
        12,
        7398,
        "0123456789abcdef" * 4,
        "9.0.0",
        "/nonexistent-bm-fixture/\u65e5\u672c/\U0001f600.db",
        (2026, 7, 4, 12, 0, 0, 500000),
        HOST,
    ),
]


def _state_row(
    pid: int,
    port: int,
    token: str,
    version: str,
    store: str,
    started: tuple[int, ...],
    host: str,
) -> dict[str, Any]:
    year, month, day, hour, minute, second, micro = started
    when = datetime(year, month, day, hour, minute, second, micro, tzinfo=timezone.utc)

    class _Clock:
        @staticmethod
        def now(tz: Any = None) -> datetime:
            assert tz is timezone.utc
            return when

    fake = SimpleNamespace(path=Path(store))
    with tempfile.TemporaryDirectory() as scratch:
        state_dir = Path(scratch) / "state"
        with (
            _logs() as logs,
            mock.patch("os.getpid", return_value=pid),
            mock.patch.object(daemon, "datetime", _Clock),
            mock.patch.object(daemon, "_version", return_value=version),
        ):
            daemon._write_daemon_state(state_dir, fake, token, port, host)  # type: ignore[arg-type]
        files = {
            p.name: p.read_bytes().decode("utf-8") for p in sorted(state_dir.iterdir())
        }
    return {
        "k": "state",
        "pid": pid,
        "port": port,
        "token": token,
        "version": version,
        "store": store,
        "started": list(started),
        "host": host,
        "files": files,
        "logs": logs,
    }


# ---------------------------------------------------------------------------
# _stop_serving
# ---------------------------------------------------------------------------

_CLASSES: dict[str, type[BaseException]] = {
    "RuntimeError": RuntimeError,
    "OSError": OSError,
    "KeyboardInterrupt": KeyboardInterrupt,
    "SystemExit": SystemExit,
}

#: The steps that are called once, in the reference's order.
STEPS = [
    "close_workers",
    "watch_stop",
    "settle",
    "optimize",
    "close_store",
    "remove_state",
    "close_socket",
]

STORE = "/nonexistent-bm-fixture/store.db"


def _stop_row(faults: dict[str, Any], settled: bool) -> dict[str, Any]:
    calls: list[str] = []
    finishes = list(faults.get("finish_workers", []))

    def step(name: str) -> Any:
        def run(*args: Any, **kwargs: Any) -> None:
            calls.append(name)
            fault = faults.get(name)
            if fault is not None:
                raise _CLASSES[fault](f"{name} failed")

        return run

    def finish() -> None:
        calls.append("finish_workers")
        fault = finishes.pop(0) if finishes else None
        if fault is not None:
            raise _CLASSES[fault]("finish_workers failed")

    def remove(state_dir: Path, store_path: Any, *, pid: int | None = None) -> None:
        assert str(state_dir) == "/nonexistent-bm-fixture/state"
        assert str(store_path) == STORE
        assert pid == os.getpid()
        step("remove_state")()

    app = SimpleNamespace(
        state=SimpleNamespace(
            close_workers=step("close_workers"), finish_workers=finish
        )
    )
    watch = SimpleNamespace(stop=step("watch_stop"))
    store = SimpleNamespace(path=Path(STORE), close=step("close_store"))
    sock = SimpleNamespace(close=step("close_socket"))
    holder: dict[str, Any] = {"settled": True} if settled else {}

    def optimize(store_: Any, *, why: str) -> bool:
        assert store_ is store and why == "shutdown"
        step("optimize")()
        return True

    end = "returned"
    with (
        _logs() as logs,
        mock.patch.object(store_index, "optimize", optimize),
        mock.patch.object(daemon, "remove_state", remove),
    ):
        try:
            daemon._stop_serving(
                app,  # type: ignore[arg-type]
                watch,  # type: ignore[arg-type]
                holder,
                step("settle"),
                store,  # type: ignore[arg-type]
                Path("/nonexistent-bm-fixture/state"),
                sock,  # type: ignore[arg-type]
            )
        except BaseException as exc:
            end = type(exc).__name__
    return {
        "k": "stop",
        "faults": faults,
        "settled": settled,
        "calls": calls,
        "logs": logs,
        "end": end,
    }


def _stop_rows() -> list[dict[str, Any]]:
    rows = [_stop_row({}, False), _stop_row({}, True)]
    for name in STEPS:
        for cls in ("RuntimeError", "KeyboardInterrupt", "SystemExit"):
            rows.append(_stop_row({name: cls}, False))
    for settled in (False, True):
        rows.append(_stop_row({"settle": "RuntimeError"}, settled))
    for finishes in (
        ["KeyboardInterrupt"],
        ["KeyboardInterrupt", "KeyboardInterrupt", None],
        ["RuntimeError"],
        ["SystemExit"],
        ["KeyboardInterrupt", "RuntimeError"],
        ["KeyboardInterrupt", "SystemExit"],
        ["OSError"],
    ):
        rows.append(_stop_row({"finish_workers": finishes}, False))
    for i, first in enumerate(STEPS):
        for second in STEPS[i + 1 :]:
            for a in ("RuntimeError", "SystemExit"):
                for b in ("RuntimeError", "SystemExit"):
                    rows.append(_stop_row({first: a, second: b}, False))
    for name in STEPS:
        rows.append(
            _stop_row({name: "RuntimeError", "finish_workers": ["SystemExit"]}, False)
        )
    return rows


# ---------------------------------------------------------------------------
# _uvicorn_config
# ---------------------------------------------------------------------------

#: The settings of `uvicorn.Config` the port reproduces.
SETTINGS = [
    "host",
    "port",
    "loop",
    "http",
    "ws",
    "lifespan",
    "log_level",
    "access_log",
    "interface",
    "proxy_headers",
    "forwarded_allow_ips",
    "server_header",
    "date_header",
    "root_path",
    "limit_concurrency",
    "limit_max_requests",
    "backlog",
    "timeout_keep_alive",
    "timeout_notify",
    "timeout_graceful_shutdown",
    "h11_max_incomplete_event_size",
    "headers",
    "workers",
]


def _uvicorn_row(
    platform: str, host: str, port: int, forwarded: str | None
) -> dict[str, Any]:
    from starlette.applications import Starlette
    from h11._connection import DEFAULT_MAX_INCOMPLETE_EVENT_SIZE

    env = {k: v for k, v in os.environ.items() if k != "FORWARDED_ALLOW_IPS"}
    if forwarded is not None:
        env["FORWARDED_ALLOW_IPS"] = forwarded
    with (
        mock.patch.object(sys, "platform", platform),
        mock.patch.dict(os.environ, env, clear=True),
    ):
        config = daemon._uvicorn_config(Starlette(), host, port)
    return {
        "k": "uvicorn",
        "platform": platform,
        "forwarded_env": forwarded,
        "r": {name: getattr(config, name) for name in SETTINGS},
        "h11_default_max_incomplete_event_size": DEFAULT_MAX_INCOMPLETE_EVENT_SIZE,
    }


def _header(rows: list[dict[str, Any]]) -> dict[str, Any]:
    return {
        "count": len(rows),
        "host": DAEMON_HOST,
        "graceful_shutdown_seconds": daemon.GRACEFUL_SHUTDOWN_SECONDS,
    }


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    rows.extend(_bind_row(h, p) for h, p in BINDS)
    rows.extend(
        _uvicorn_row(platform, HOST, port, forwarded)
        for platform in ("linux", "darwin", "win32")
        for port, forwarded in ((7397, None), (40001, "*"))
    )
    return {"daemon_serve.jsonl": jsonl([_header(rows), *rows])}


# ---------------------------------------------------------------------------
# POSIX sockets
# ---------------------------------------------------------------------------


def _reuse_row() -> dict[str, Any]:
    sock = daemon.bind(HOST, 0)
    try:
        flag = sock.getsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR) != 0
    finally:
        sock.close()
    return {"k": "reuse", "r": flag}


def _time_wait_row() -> dict[str, Any]:
    first = daemon.bind(HOST, 0)
    port = int(first.getsockname()[1])
    client = socket.create_connection((HOST, port), timeout=5)
    select.select([first], [], [], 5)
    conn, _ = first.accept()
    # This side closes first, so its end of the connection waits in
    # TIME_WAIT on the port.
    conn.close()
    client.recv(1)
    client.close()
    first.close()
    second = daemon.bind(HOST, port)
    try:
        got = int(second.getsockname()[1])
    finally:
        second.close()
    return {"k": "time_wait", "r": "requested" if got == port else "ephemeral"}


def generate_posix() -> dict[str, bytes]:
    if sys.platform == "win32":
        raise RuntimeError("daemon_serve_posix is made on POSIX only")
    rows = [_reuse_row(), _time_wait_row()]
    rows.extend(_state_row(*s) for s in STATES)
    rows.extend(_stop_rows())
    header = {"count": len(rows), "proof_state_key": PROOF_STATE_KEY}
    return {"daemon_serve_posix.jsonl": jsonl([header, *rows])}
