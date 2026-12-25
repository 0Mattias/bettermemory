"""Callers that write at the same moment, on one store.

Each caller is a server of its own over the same file, as two harness
sessions are: on threads of one process, and in processes of their own. A
write is decided on the memories as they stand when it commits, so what
several callers send at once is stored once, a slot keeps one holder, and
of two edits of one memory one lands and the other is told. What each says
of its own is stored, in about one decision each: only a change that bears
on a write has it decided again, and nothing can come between its last
decision and its commit.
"""

from __future__ import annotations

import asyncio
import json
import os
import sqlite3
import subprocess
import sys
import threading
from collections import Counter
from collections.abc import Callable
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory.builder import build_server
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.handlers import standing_review, write_settle
from bettermemory.handlers import write as write_handler
from bettermemory.session import SessionState
from bettermemory.store import StandingAnswer, Store

from ._mcp import call_tool
from ._review_rows import FACTS, Harness, set_tau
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
    barrier, opening = threading.Barrier(len(calls)), threading.Lock()
    replies: list[dict[str, Any]] = [{} for _ in calls]
    raised: list[BaseException] = []

    def run(index: int) -> None:
        try:
            with opening:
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


# ---- callers with something of their own to say ----------------------------------


def _counted(monkeypatch: pytest.MonkeyPatch, module: Any, name: str) -> list[int]:
    """One entry for each call of `module`'s function `name` from here on."""
    real, calls = getattr(module, name), []

    def counting(*args: Any, **kwargs: Any) -> Any:
        calls.append(1)
        return real(*args, **kwargs)

    monkeypatch.setattr(module, name, counting)
    return calls


@AT_ONCE
def test_different_facts_sent_at_once_are_all_stored(
    h: Harness, together: Together
) -> None:
    facts = FACTS[:12]
    replies = together(h.root, "memory_write", [_save(fact) for fact in facts])
    assert [r["status"] for r in replies] == ["committed"] * len(facts), replies
    stored = {m.id: m.body.strip() for m in h.store.load_all()}
    assert [stored[r["id"]] for r in replies] == list(facts)
    assert len(stored) == len(facts)


def test_writes_of_one_process_are_decided_about_once_each(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    decisions = _counted(monkeypatch, write_handler, "_decide_write")
    replies = _on_threads(h.root, "memory_write", [_save(fact) for fact in FACTS])
    assert Counter(r["status"] for r in replies) == {"committed": len(FACTS)}
    assert len(decisions) <= len(FACTS) * 3 // 2


@AT_ONCE
def test_edits_of_different_memories_at_once_all_land(
    h: Harness, together: Together
) -> None:
    ids = [h.seed(fact) for fact in FACTS[:CALLERS]]
    calls = [
        {"id": i, "content": f"Host {n} keeps the nightly dump.", "standing": 0.0}
        for n, i in enumerate(ids)
    ]
    replies = together(h.root, "memory_update", calls)
    assert [r["status"] for r in replies] == ["committed"] * CALLERS, replies
    bodies = {m.id: m.body.strip() for m in h.store.load_all()}
    assert bodies == {c["id"]: c["content"] for c in calls}


# ---- what arrives between a decision and its commit ---------------------------------


def _meanwhile(
    monkeypatch: pytest.MonkeyPatch, change: Callable[[], object], *, times: int = 1
) -> list[int]:
    """`change` made after a write is settled and before it commits, at each
    of its first `times` decisions; one entry for each decision."""
    settle, calls = write_settle.settle, []

    def settled(*args: Any, **kwargs: Any) -> Any:
        found = settle(*args, **kwargs)
        calls.append(1)
        if len(calls) <= times:
            change()
        return found

    monkeypatch.setattr(write_settle, "settle", settled)
    return calls


async def test_a_memory_about_something_else_overtakes_nothing(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    calls = _meanwhile(monkeypatch, lambda: h.seed_rule(FACTS[1]))
    res = await h.write(BODY)
    assert res["status"] == "committed" and len(calls) == 1


async def test_a_duplicate_that_arrives_in_between_is_seen(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    first: list[str] = []
    calls = _meanwhile(monkeypatch, lambda: first.append(h.seed(BODY)))
    res = await h.write(BODY)
    assert res["status"] == "duplicate" and len(calls) == 1
    assert [match["id"] for match in res["matches"]] == first
    assert len(h.store.load_all()) == 1


@pytest.mark.parametrize("change", ["rewritten", "forgotten"])
async def test_a_duplicate_of_a_memory_that_changed_in_between_is_stored(
    h: Harness, monkeypatch: pytest.MonkeyPatch, change: str
) -> None:
    held = h.seed(BODY)
    real = write_handler._refuse_gated_write

    def late(*args: Any, **kwargs: Any) -> dict[str, Any]:
        monkeypatch.setattr(write_handler, "_refuse_gated_write", real)
        if change == "forgotten":
            h.store.tombstone(held, reason="wrong")
        else:
            memory = h.store.load_one(held)
            h.store.update(memory.model_copy(update={"body": "The archive is cold."}))
        return real(*args, **kwargs)

    monkeypatch.setattr(write_handler, "_refuse_gated_write", late)
    reply = await h.write(BODY)
    if change == "forgotten":
        assert reply["status"] == "previously_removed"
        return
    assert reply["status"] == "committed" and reply["id"] != held
    assert h.store.load_one(held).corroborations == 0


async def test_a_related_memory_that_arrives_in_between_is_named(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    near = "The nightly export of the ledger runs on the finance host."
    calls = _meanwhile(monkeypatch, lambda: h.seed(near))
    res = await h.write(BODY)
    assert res["status"] == "committed" and len(calls) == 2
    assert len(res["related"]) == 1


async def test_a_slot_taken_in_between_keeps_its_holder(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    holder: list[str] = []

    def take() -> None:
        written = h.store.write(content=FACTS[1], scopes=["key:ledger"], home=h.home)
        holder.append(written.id)

    calls = _meanwhile(monkeypatch, take)
    res = await h.write(BODY, scopes=["key:ledger"])
    assert res["status"] == "committed" and len(calls) == 2
    assert [res["id"]] == holder == [m.id for m in h.store.load_all()]


async def test_a_rule_that_arrives_in_between_refuses(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    rule = "Never push the ledger branch by hand."
    calls = _meanwhile(monkeypatch, lambda: h.seed_rule(rule))
    res = await h.write("Always push the ledger branch by hand.")
    assert res["status"] == "refused_standing" and len(calls) == 2


async def test_another_value_that_arrives_in_between_is_filed(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    other = "The staging host atlas listens on port 5432."
    calls = _meanwhile(monkeypatch, lambda: h.seed(other))
    res = await h.write("The staging host atlas answers on port 6543.")
    assert res["status"] == "committed" and len(calls) == 2
    assert len(res["conflicts_filed"]) == 1


async def test_a_project_named_in_between_is_asked_about(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    scopes = ["projects:quartzline"]
    calls = _meanwhile(
        monkeypatch, lambda: h.store.write(content=FACTS[1], scopes=scopes)
    )
    res = await h.write("The quartzline build signs each package twice.")
    assert res["status"] == "scope_mismatch" and len(calls) == 1
    assert res["suggested_scopes"] == scopes


@pytest.mark.parametrize("change", ["edited", "removed", "answered", "replaced"])
async def test_any_change_to_a_stored_memory_has_the_write_decided_again(
    h: Harness, monkeypatch: pytest.MonkeyPatch, change: str
) -> None:
    record, store = h.seed(FACTS[1]), h.store

    def made() -> None:
        if change == "edited":
            store.update(
                store.load_one(record).model_copy(update={"body": FACTS[2] + "\n"})
            )
        elif change == "removed":
            store.tombstone(record, "wrong")
        elif change == "answered":
            store.put_standing(record, StandingAnswer(0.9, "asked", "test/test"))
        else:
            link = {"type": "supersedes", "target_id": record}
            store.write(content=FACTS[2], scopes=["tools"], links=[link], home=h.home)

    calls = _meanwhile(monkeypatch, made)
    res = await h.write(BODY)
    assert res["status"] == "committed" and len(calls) == 2


# ---- the last try -------------------------------------------------------------------


def _intruder(h: Harness, kept_out: list[str]) -> Callable[[], None]:
    """Another connection that stores a memory which bears on `BODY`, or says
    in `kept_out` that the store was held."""
    other = h.store.reopen(busy_timeout=0)

    def store_one() -> None:
        try:
            other.write(content=f"{BODY} {FACTS[len(kept_out)]}", scopes=["tools"])
        except sqlite3.OperationalError as exc:
            kept_out.append(str(exc))

    return store_one


async def test_nothing_comes_between_the_last_decision_and_its_commit(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    kept_out: list[str] = []
    calls = _meanwhile(monkeypatch, _intruder(h, kept_out), times=100)
    res = await h.write(BODY)
    assert res["status"] == "committed", res
    assert len(calls) == write_handler.DECISIONS and len(kept_out) == 1
    assert h.store.load_one(res["id"]).body.strip() == BODY
    assert [e["status"] for e in h.events("write")] == ["committed"]


async def test_nothing_comes_between_the_last_decision_of_an_edit_and_its_commit(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    record = h.seed(FACTS[1])
    kept_out: list[str] = []
    intrude, check, calls = _intruder(h, kept_out), standing_review.check_rules, []

    def checked(*args: Any, **kwargs: Any) -> Any:
        found = check(*args, **kwargs)
        calls.append(1)
        intrude()
        return found

    monkeypatch.setattr(standing_review, "check_rules", checked)
    args = {"id": record, "content": "Grafana reads the queue.", "standing": 0.0}
    res = await call_tool(h.server, "memory_update", args)
    assert res["status"] == "committed", res
    assert len(calls) == write_handler.DECISIONS and len(kept_out) == 1
    assert h.store.load_one(record).body.strip() == args["content"]


async def test_a_write_waits_again_while_others_go_on_writing(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    holder, real = h.store.reopen(), h.store.batch
    lost: list[str] = []

    def batch() -> Any:
        # Another writer wins the first draws, and stores something each time.
        if len(lost) < 3:
            lost.append(holder.write(content=FACTS[len(lost)], scopes=["tools"]).id)
            exc = sqlite3.OperationalError("database is locked")
            exc.sqlite_errorcode = sqlite3.SQLITE_BUSY
            raise exc
        return real()

    monkeypatch.setattr(h.store, "batch", batch)
    res = await h.write(BODY)
    assert res["status"] == "committed" and len(lost) == 3
    assert len(h.store.load_all()) == 4


async def test_a_write_does_not_wait_again_for_a_lock_one_holder_keeps(
    h: Harness, monkeypatch: pytest.MonkeyPatch
) -> None:
    holder = h.store.reopen()
    h.store.set_busy_timeout(0)
    decisions = _counted(monkeypatch, write_handler, "_decide_write")
    with holder.batch(), pytest.raises(ToolError, match="store_busy"):
        await h.write(BODY)
    assert len(decisions) == 1
    assert h.store.load_all() == []


@pytest.mark.parametrize(
    ("error", "kept"),
    [(ValueError("no"), True), (sqlite3.OperationalError("disk full"), False)],
)
def test_what_the_last_try_raises_reaches_the_caller(
    h: Harness, error: Exception, kept: bool
) -> None:
    deps: Any = SimpleNamespace(store=h.store, config=h.config)
    tries: list[int] = []

    def decide() -> dict[str, Any]:
        tries.append(1)
        if len(tries) < 3:
            raise write_settle.Overtaken
        assert h.store.in_batch
        h.recorder.record("write", status="refused_by_policy")
        raise error

    with pytest.raises(type(error), match=str(error)):
        write_settle.decided(deps, 3, decide)
    assert bool(h.events("write")) is kept and not h.store.in_batch


def test_a_turn_that_does_not_end_holds_up_nobody_for_long(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(write_settle, "TURN_WAIT_SECONDS", 0.05)
    turns, done = write_settle._Turns(), threading.Event()

    def hang() -> None:
        with turns.one():
            entered.set()
            done.wait(timeout=60)

    entered = threading.Event()
    hung = threading.Thread(target=hang)
    hung.start()
    assert entered.wait(timeout=60)
    with turns.one():
        done.set()
    hung.join(timeout=60)
    with turns.one():
        assert turns._lock.locked()
    assert not turns._lock.locked()
