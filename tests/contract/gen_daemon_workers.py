"""Fixtures: the daemon's worker pools (``daemon_workers.jsonl``, ungated).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_workers.rs``. This pins
`daemon`'s `_Workers` (its connection per worker, `_loop`, `run`,
`run_coroutine`, `stop`, `join`, `finish`, `_interrupt` and `close`),
`_finish_pools`, `_close_pools`, `_wait_for_workers`, `_wire_app`'s
lifespan with `close_workers` and `finish_workers`, and the constants
`HOOK_WORKERS` through `INTERRUPT_EVERY_SECONDS`.

The first line is the header: the constants (floats as their repr), the
defaults of `_Workers` and of its `close`, the two pools' busy timeouts
and the stated differences. Every pool runs over a stand-in store whose
`reopen(busy_timeout=...)` answers the next of a script (``reopen``:
``"ok"``, a new connection ``c<n>``; ``"fail"``, sqlite3.OperationalError;
``"ok"`` once the script is spent). A pool's ``events`` are what its
stand-ins saw, in order: ``open c<n> <busy repr>``, ``open failed``,
``body <i> <conn>``, ``end <i>``, ``interrupt <conn>`` (only its first
time: how many rounds an interrupt takes follows the machine's speed)
and ``close <conn>``. No row holds a time: the timed waits are recorded
by what they decided. Rows by ``k``:

- ``jobs``: one worker (``count`` 1, ``name``, ``busy``) runs ``jobs``
  one after another, then `close()`. A job is ``ok`` (answers ``ok
  <conn>``), ``raise`` (raises ValueError), ``leave_tx`` / ``leave_batch``
  (answers, its connection left inside a transaction or a batch),
  ``raise_tx`` (both), or ``coroutine`` (`run_coroutine`, answers ``co
  <conn>``). ``results`` holds each answer or ``{"raised": "body"}`` /
  ``{"raised": "open"}``; ``residues`` the `note_residue` calls;
  ``threads`` the workers' names; ``logs`` the warnings.
- ``many``: ``count`` workers given ``jobs`` jobs at once: every answer
  is ``ok``; at most ``count`` connections opened, each closed once.
- ``cancel``: one worker held by job 0 while job 1 is queued and its
  caller cancelled, then job 2 queued and job 0 let go: job 1 never runs.
- ``stopped``: `run` refused after `stop` (``refused``, the
  RuntimeError's text), with and without a job before; `stop` twice.
- ``race``: `stop` landing between `run`'s start check and its put (D1).
- ``stuck``: a job that ends once its connection has been interrupted
  ``rounds`` times, closed with `close(0.0)` (``pools`` 1) or, over
  ``pools`` pools of one worker each plus a pool whose worker has ended
  and one never started, `_close_pools` with its deadline past at once. ``books`` the
  events of each pool, ``logs`` the warnings.
- ``idle``: `_interrupt` of a worker with no job running: no interrupt.
- ``wait``: `_wait_for_workers` over a finish raising KeyboardInterrupt
  ``raises`` times: ``calls``, ``logs``.
- ``lifespan``: `_wire_app`'s lifespan over two pools that each ran a
  job, the served lifespan returning or raising ``raised``; then
  `close_workers` and `finish_workers` again, and `run` after.
"""

from __future__ import annotations

import asyncio
import concurrent.futures
import contextvars
import inspect
import logging
import sqlite3
import threading
import time
from collections.abc import AsyncIterator, Iterator
from contextlib import asynccontextmanager, contextmanager
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from starlette.applications import Starlette

from bettermemory import daemon, store

from ._common import jsonl

_PATH = Path("/srv/bm/store.db")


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


class _Book:
    """A pool's stand-in store: the factory and the record of events."""

    def __init__(self, reopen: list[str] | None = None) -> None:
        self.lock = threading.Lock()
        self.events: list[str] = []
        self.script = list(reopen or [])
        self.opened = 0
        self.closed = 0
        self.path = _PATH

    def add(self, event: str) -> None:
        with self.lock:
            if event.startswith("interrupt ") and event in self.events:
                return
            self.events.append(event)

    def reopen(self, *, busy_timeout: float) -> _Held:
        answer = self.script.pop(0) if self.script else "ok"
        if answer == "fail":
            self.add("open failed")
            raise sqlite3.OperationalError("unable to open database file")
        with self.lock:
            self.opened += 1
            name = f"c{self.opened}"
        self.add(f"open {name} {busy_timeout!r}")
        return _Held(self, name)


class _Conn:
    def __init__(self, held: _Held) -> None:
        self.held = held
        self.in_transaction = False
        self.interrupts = 0
        self.changed = threading.Condition()

    def interrupt(self) -> None:
        self.held.book.add(f"interrupt {self.held.name}")
        with self.changed:
            self.interrupts += 1
            self.changed.notify_all()


class _Held:
    def __init__(self, book: _Book, name: str) -> None:
        self.book = book
        self.name = name
        self.path = book.path
        self.in_batch = False
        self.conn = _Conn(self)

    def close(self) -> None:
        with self.book.lock:
            self.book.closed += 1
        self.book.add(f"close {self.name}")


def _body(kind: str, i: int) -> Any:
    def body(held: _Held) -> Any:
        held.book.add(f"body {i} {held.name}")
        if kind in ("leave_tx", "raise_tx"):
            held.conn.in_transaction = True
        if kind == "leave_batch":
            held.in_batch = True
        if kind in ("raise", "raise_tx"):
            raise ValueError("boom")
        if kind == "coroutine":

            async def co() -> str:
                return f"co {held.name}"

            return co()
        return f"ok {held.name}"

    return body


def _pool(book: _Book, count: int = 1, name: str = "hook", busy: float = 2.5) -> Any:
    return daemon._Workers(book, count=count, name=name, busy_timeout=busy)  # type: ignore[arg-type]


async def _answer(awaitable: Any) -> Any:
    try:
        return await awaitable
    except ValueError:
        return {"raised": "body"}
    except sqlite3.OperationalError:
        return {"raised": "open"}


def _names(pool: Any) -> list[str]:
    return [t.name for t in pool._threads]


@contextmanager
def _residues() -> Iterator[list[list[str]]]:
    seen: list[list[str]] = []
    with mock.patch.object(daemon, "note_residue", lambda c, t: seen.append([c, t])):
        yield seen


#: (name, busy, reopen script, jobs)
JOBS: list[tuple[str, float, list[str], list[str]]] = [
    ("hook", 2.5, [], ["ok", "ok", "ok"]),
    ("hook", 2.5, [], ["ok", "leave_tx", "ok", "ok"]),
    ("hook", 2.5, [], ["leave_batch", "ok"]),
    ("hook", 2.5, ["fail", "ok"], ["ok", "ok"]),
    ("hook", 2.5, ["ok", "fail", "ok"], ["leave_tx", "ok", "ok"]),
    ("hook", 2.5, ["fail", "fail"], ["ok", "ok", "ok"]),
    ("hook", 2.5, [], ["raise", "ok"]),
    ("hook", 2.5, [], ["raise_tx", "ok"]),
    ("hook", 2.5, [], ["coroutine", "ok"]),
    ("hook", 2.5, [], []),
    ("hook", 2.5, [], ["leave_tx"]),
    ("tool", 5.0, [], ["ok", "coroutine", "raise", "leave_batch", "ok"]),
    ("hook", 0.0, [], ["leave_tx", "leave_tx", "leave_batch", "ok"]),
]


def _jobs_row(
    name: str, busy: float, reopen: list[str], jobs: list[str]
) -> dict[str, Any]:
    book = _Book(reopen)
    pool = _pool(book, name=name, busy=busy)

    async def scene() -> list[Any]:
        out = []
        for i, kind in enumerate(jobs):
            body = _body(kind, i)
            run = pool.run_coroutine if kind == "coroutine" else pool.run
            out.append(await _answer(run(body)))
        return out

    with _logs() as logs, _residues() as residues:
        results = asyncio.run(scene())
        threads = _names(pool)
        pool.close()
    return {
        "k": "jobs",
        "name": name,
        "busy": repr(busy),
        "reopen": reopen,
        "jobs": jobs,
        "results": results,
        "events": book.events,
        "residues": residues,
        "threads": threads,
        "logs": logs,
    }


def _many_row(count: int, jobs: int) -> dict[str, Any]:
    book = _Book()
    pool = _pool(book, count=count, name="tool")

    async def scene() -> list[Any]:
        def body(held: _Held) -> str:
            return "ok"

        return list(await asyncio.gather(*(pool.run(body) for _ in range(jobs))))

    with _logs() as logs:
        results = asyncio.run(scene())
        threads = _names(pool)
        pool.close()
    return {
        "k": "many",
        "count": count,
        "jobs": jobs,
        "results": results,
        "opened_at_most_count": book.opened <= count,
        "each_closed": book.opened == book.closed,
        "alive": [t.is_alive() for t in pool._threads],
        "threads": threads,
        "logs": logs,
    }


def _cancel_row() -> dict[str, Any]:
    book = _Book()
    pool = _pool(book)
    gate = threading.Event()
    started = threading.Event()

    def held_up(held: _Held) -> str:
        held.book.add(f"body 0 {held.name}")
        started.set()
        gate.wait(30)
        return f"ok {held.name}"

    async def scene() -> list[Any]:
        first = asyncio.ensure_future(pool.run(held_up))
        while not started.is_set():
            await asyncio.sleep(0.001)
        second = asyncio.ensure_future(pool.run(_body("ok", 1)))
        while pool._jobs.qsize() < 1:
            await asyncio.sleep(0)
        second.cancel()
        queued = [job for job in list(pool._jobs.queue) if job is not None]
        while not all(job[2].cancelled() for job in queued):
            await asyncio.sleep(0.001)
        third = asyncio.ensure_future(pool.run(_body("ok", 2)))
        await asyncio.sleep(0)
        gate.set()
        out = [await first]
        try:
            out.append(await second)
        except asyncio.CancelledError:
            out.append("cancelled")
        out.append(await third)
        return out

    with _logs() as logs:
        results = asyncio.run(scene())
        pool.close()
    return {"k": "cancel", "results": results, "events": book.events, "logs": logs}


def _stopped_row(before: bool) -> dict[str, Any]:
    book = _Book()
    pool = _pool(book)

    async def scene() -> list[Any]:
        out = []
        if before:
            out.append(await pool.run(_body("ok", 0)))
        pool.stop()
        pool.stop()
        try:
            await pool.run(_body("ok", 1))
        except RuntimeError as exc:
            out.append({"refused": str(exc)})
        return out

    with _logs() as logs:
        results = asyncio.run(scene())
        pool.join(time.monotonic() + 30)
        pool.finish()
    return {
        "k": "stopped",
        "before": before,
        "results": results,
        "events": book.events,
        "alive": [t.is_alive() for t in pool._threads],
        "logs": logs,
    }


def _race_row() -> dict[str, Any]:
    book = _Book()
    pool = _pool(book)
    real = daemon._Workers._start

    def start_then_stop(self: Any) -> None:
        real(self)
        self.stop()

    async def scene() -> bool:
        try:
            await asyncio.wait_for(pool.run(_body("ok", 0)), 0.3)
        except TimeoutError:
            return True
        return False

    with mock.patch.object(daemon._Workers, "_start", start_then_stop):
        hung = asyncio.run(scene())
    pool.close()
    return {
        "k": "race",
        "id": "D1",
        "reference": {"hung": hung, "events": book.events},
        "difference": {
            "refused": "the daemon's hook workers are stopped",
            "events": [],
        },
    }


def _stuck_body(rounds: int, i: int) -> Any:
    def body(held: _Held) -> str:
        held.book.add(f"body {i} {held.name}")
        with held.conn.changed:
            while held.conn.interrupts < rounds:
                held.conn.changed.wait(30)
        held.book.add(f"end {i}")
        raise ValueError("interrupted")

    return body


def _stuck_row(pools: int, rounds: int) -> dict[str, Any]:
    books = [_Book() for _ in range(pools)]
    stuck = [_pool(book, name=f"p{n}") for n, book in enumerate(books)]
    extra = [_Book(), _Book()] if pools > 1 else []
    idle = [_pool(book, name=f"x{n}") for n, book in enumerate(extra)]
    answers: list[Any] = []

    def submit(pool: Any, body: Any) -> concurrent.futures.Future[Any]:
        # `run` without its event loop: the start, then the put.
        pool._start()
        future: concurrent.futures.Future[Any] = concurrent.futures.Future()
        pool._jobs.put((body, contextvars.copy_context(), future))
        return future

    with _logs() as logs:
        futures = []
        for pool in stuck:
            futures.append(submit(pool, _stuck_body(rounds, 0)))
        for book in books:
            while not any(e.startswith("body 0") for e in book.events):
                threading.Event().wait(0.001)
        if idle:
            done = submit(idle[0], _body("ok", 0))
            done.result(30)
            # Its worker ended before the close, so the count is the
            # stuck pools' alone.
            idle[0].stop()
            idle[0].join(time.monotonic() + 30)
        if pools == 1:
            stuck[0].close(0.0)
        else:
            ticks = iter(range(0, 10**9, 1000))
            fake = SimpleNamespace(monotonic=lambda: float(next(ticks)))
            with mock.patch.object(daemon, "time", fake):
                daemon._close_pools([*stuck, *idle])
        for future in futures:
            try:
                answers.append(future.result(30))
            except ValueError:
                answers.append({"raised": "body"})
    return {
        "k": "stuck",
        "pools": pools,
        "rounds": rounds,
        "results": answers,
        "books": [b.events for b in [*books, *extra]],
        "alive": [t.is_alive() for p in [*stuck, *idle] for t in p._threads],
        "logs": logs,
    }


def _idle_row() -> dict[str, Any]:
    book = _Book()
    pool = _pool(book)
    with _logs() as logs:
        asyncio.run(pool.run(_body("ok", 0)))
        for thread in pool._threads:
            pool._interrupt(thread)
        pool.close()
    return {"k": "idle", "events": book.events, "logs": logs}


def _wait_row(raises: int) -> dict[str, Any]:
    calls = []

    def finish() -> None:
        calls.append(1)
        if len(calls) <= raises:
            raise KeyboardInterrupt

    with _logs() as logs:
        daemon._wait_for_workers(finish)
    return {"k": "wait", "raises": raises, "calls": len(calls), "logs": logs}


def _lifespan_row(raised: bool) -> dict[str, Any]:
    books = [_Book(), _Book()]
    hooks = _pool(books[0])
    tools = _pool(books[1], name="tool")

    @asynccontextmanager
    async def served(app: Any) -> AsyncIterator[Any]:
        if raised:
            raise ValueError("served")
        yield None

    fake_mcp = SimpleNamespace(
        streamable_http_app=lambda **kw: Starlette(lifespan=served)
    )
    app = daemon._wire_app(fake_mcp, "t" * 8, 7397, hooks, tools)  # type: ignore[arg-type]

    async def scene() -> str:
        await hooks.run(_body("ok", 0))
        await tools.run(_body("ok", 0))
        try:
            async with app.router.lifespan_context(app):
                pass
        except ValueError:
            return "ValueError"
        return "returned"

    with _logs() as logs:
        end = asyncio.run(scene())
        after_close = [list(b.events) for b in books]
        app.state.close_workers()
        app.state.finish_workers()

        async def later() -> str:
            try:
                await hooks.run(_body("ok", 1))
            except RuntimeError as exc:
                return str(exc)
            return "ran"

        refused = asyncio.run(later())
    return {
        "k": "lifespan",
        "raised": raised,
        "end": end,
        "after_close": after_close,
        "books": [b.events for b in books],
        "alive": [t.is_alive() for p in (hooks, tools) for t in p._threads],
        "refused": refused,
        "logs": logs,
    }


def _rows() -> list[dict[str, Any]]:
    rows = [_jobs_row(*case) for case in JOBS]
    rows += [_many_row(4, 64), _many_row(1, 8), _many_row(3, 2)]
    rows.append(_cancel_row())
    rows += [_stopped_row(False), _stopped_row(True)]
    rows.append(_race_row())
    rows += [_stuck_row(1, 1), _stuck_row(1, 3), _stuck_row(2, 1), _stuck_row(2, 2)]
    rows.append(_idle_row())
    rows += [_wait_row(n) for n in (0, 1, 3)]
    rows += [_lifespan_row(False), _lifespan_row(True)]
    return rows


def _header(rows: list[dict[str, Any]]) -> dict[str, Any]:
    init = inspect.signature(daemon._Workers.__init__).parameters
    close = inspect.signature(daemon._Workers.close).parameters
    return {
        "count": len(rows),
        "hook_workers": daemon.HOOK_WORKERS,
        "tool_workers": daemon.TOOL_WORKERS,
        "graceful_shutdown_seconds": daemon.GRACEFUL_SHUTDOWN_SECONDS,
        "workers_close_seconds": repr(daemon.WORKERS_CLOSE_SECONDS),
        "interrupt_every_seconds": repr(daemon.INTERRUPT_EVERY_SECONDS),
        "hook_busy_timeout_seconds": repr(store.HOOK_BUSY_TIMEOUT_SECONDS),
        "tool_busy_timeout_seconds": repr(store.TOOL_BUSY_TIMEOUT_SECONDS),
        "default_count": init["count"].default,
        "default_name": init["name"].default,
        "default_busy_timeout": repr(init["busy_timeout"].default),
        "close_timeout": repr(close["timeout"].default),
        "stated_differences": ["D1"],
    }


def generate() -> dict[str, bytes]:
    rows = _rows()
    return {"daemon_workers.jsonl": jsonl([_header(rows), *rows])}
