"""Callers that write at the same moment, on one store.

Each caller is a server of its own over the same file, as two harness
sessions are: on threads of one process, and in processes of their own. A
write is decided on the memories as they stand when it commits, so what
several callers send at once is stored once, a slot keeps one holder, and
of two edits of one memory one lands and the other is told.
"""

from __future__ import annotations

import asyncio
import json
import os
import subprocess
import sys
import threading
from collections import Counter
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from bettermemory.builder import build_server
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool
from ._review_rows import Harness, set_tau
from .test_membership_security import stand_in_checkout

CALLERS = 6
BODY = "The nightly export of the ledger runs at 04:30 on the reporting host."
SCORES = {"unsafe": 0.0, "secret": 0.0, "standing": 0.0}

#: One caller in a process of its own: opens the store, says it is ready,
#: waits for the start file and makes the call it was given.
_CALLER = """
import asyncio, json, sys, time
from pathlib import Path
from tests.test_write_concurrency import call_once, server_on
root, start, tool, args = sys.argv[1:5]
server = server_on(Path(root))
print("ready", flush=True)
while not Path(start).exists():
    time.sleep(0.001)
print(json.dumps(call_once(server, tool, json.loads(args))), flush=True)
"""


def server_on(root: Path) -> Any:
    """A server of its own over the store at `root`, recorder on."""
    store = Store(root)
    state = SessionState()
    return build_server(
        config=Config(storage=StorageConfig(directory=str(root))),
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id, enabled=True),
    )


def call_once(server: Any, tool: str, args: dict[str, Any]) -> dict[str, Any]:
    reply: dict[str, Any] = asyncio.run(call_tool(server, tool, args))
    return reply


def _on_threads(
    root: Path, tool: str, calls: list[dict[str, Any]]
) -> list[dict[str, Any]]:
    """The replies to `calls`, each made by a server on a thread of its own,
    all let go together."""
    barrier = threading.Barrier(len(calls))
    replies: list[dict[str, Any]] = [{} for _ in calls]
    raised: list[BaseException] = []

    def run(index: int) -> None:
        try:
            server = server_on(root)
            barrier.wait(timeout=60)
            replies[index] = call_once(server, tool, calls[index])
        except BaseException as exc:  # noqa: BLE001 - raised again by the test
            raised.append(exc)

    threads = [threading.Thread(target=run, args=(i,)) for i in range(len(calls))]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(timeout=120)
    if raised:
        raise raised[0]
    return replies


def _in_processes(
    root: Path, tool: str, calls: list[dict[str, Any]]
) -> list[dict[str, Any]]:
    """The replies to `calls`, each made in a process of its own."""
    start = root.parent / "start"
    repo = str(Path(__file__).resolve().parent.parent)
    path = os.pathsep.join([repo, *sys.path])
    callers = [
        subprocess.Popen(
            [sys.executable, "-c", _CALLER, str(root), str(start), tool, json.dumps(c)],
            stdout=subprocess.PIPE,
            text=True,
            env={**os.environ, "PYTHONPATH": path},
        )
        for c in calls
    ]
    try:
        for caller in callers:
            assert caller.stdout is not None
            assert caller.stdout.readline().strip() == "ready"
        start.touch()
        outs = [caller.communicate(timeout=120)[0] for caller in callers]
    finally:
        for caller in callers:
            if caller.poll() is None:
                caller.kill()
                caller.wait()
    assert [caller.returncode for caller in callers] == [0] * len(callers)
    return [json.loads(out) for out in outs]


Together = Callable[[Path, str, list[dict[str, Any]]], list[dict[str, Any]]]
AT_ONCE = pytest.mark.parametrize(
    "together", [_on_threads, _in_processes], ids=["threads", "processes"]
)


@pytest.fixture
def h(
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Harness:
    # The callers read the checkout they stand in: a stand-in for the
    # captured origin would not reach another process.
    stand_in_checkout(tmp_path_factory.mktemp("cwd"), monkeypatch)
    set_tau(monkeypatch)
    return Harness(tmp_path / "store", monkeypatch)


def _save(content: str, **kwargs: Any) -> dict[str, Any]:
    return {"content": content, "scopes": ["tools"], "review": SCORES, **kwargs}


@AT_ONCE
def test_what_callers_send_at_once_is_stored_once(
    h: Harness, together: Together
) -> None:
    replies = together(h.root, "memory_write", [_save(BODY)] * CALLERS)
    assert Counter(r["status"] for r in replies) == {
        "committed": 1,
        "duplicate": CALLERS - 1,
    }, replies
    stored = h.store.load_all()
    assert [m.body.strip() for m in stored] == [BODY]
    written = [r["id"] for r in replies if r["status"] == "committed"]
    assert {r["matches"][0]["id"] for r in replies if "matches" in r} == set(written)


@AT_ONCE
def test_a_slot_written_at_once_keeps_one_holder(
    h: Harness, together: Together
) -> None:
    calls = [
        _save(f"The ledger rewrite is at step {n} of the plan.", scopes=["key:ledger"])
        for n in range(1, CALLERS + 1)
    ]
    replies = together(h.root, "memory_write", calls)
    assert [r["status"] for r in replies] == ["committed"] * CALLERS, replies
    assert len({r["id"] for r in replies}) == 1
    (holder,) = h.store.load_all()
    assert holder.body.strip() in {c["content"] for c in calls}


@AT_ONCE
def test_of_edits_of_one_memory_at_once_one_lands(
    h: Harness, together: Together
) -> None:
    record = h.seed("The build cache lives on the shared volume.")
    bodies = [f"The build cache lives on volume {n}." for n in range(1, CALLERS + 1)]
    calls = [{"id": record, "content": body, "standing": 0.0} for body in bodies]
    replies = together(h.root, "memory_update", calls)
    landed = [r for r in replies if r["status"] == "committed"]
    told = [r for r in replies if r["status"] == "stale"]
    # An edit that began after another landed read what that one left.
    assert landed and len(landed) + len(told) == CALLERS, replies
    (memory,) = h.store.load_all()
    assert memory.body.strip() in bodies
    updates = [e for e in h.events("update") if e.get("status") != "stale"]
    assert len(updates) == len(landed)
